//! Retained transfer settlement (D3=A): view, window/migration, and float
//! settlement against staged homing, raw echoes, and raw correlated attempt
//! facts.
//!
//! Split from [`crate::world_engine`]: same `impl WorldEngine` ownership,
//! only relocated for source size. No behavior change.
//!
//! Completion is core-owned over canonical mechanical attempt facts
//! ([`MemberAttemptEvidence`](crate::world_attempts::MemberAttemptEvidence)
//! disposition plus pre/post homing,
//! [`ViewAttemptEvidence`](crate::world_attempts::ViewAttemptEvidence)
//! disposition plus pre/post/baseline views) plus the staged observation. The
//! adapter reports write/re-read facts only and stages no verdict: every
//! confirmation, proven refusal, ambiguity latch, and external
//! supersession below is derived here. External transfer/view verdict
//! ingress is retired; internal [`AttemptOutcome`](crate::world_report::AttemptOutcome) latch vocabulary
//! (migration terminal) is retained.

use crate::world_transaction::WorldTransaction;

use crate::directional::OutputId;
use crate::world_attempts::{
    AttemptDisposition, MemberAttemptDisposition, MemberAttemptEvidence, PropertyAttempt,
    ViewAttemptEvidence,
};
use crate::world_report::{TransferTarget, WorkspaceRef};

mod float_settlement;
mod logical_lifecycle;
mod membership_settlement;
mod migration_settlement;
mod roster_retirement;
mod view_settlement;

#[cfg(test)]
mod primary_only_static_flight_tests;

impl WorldTransaction<'_> {
    /// Effective logical pre homing for one member attempt, capability-gated
    /// to a single evidence lane (never a logical-or-native precedence):
    /// host-owned reports ignore the logical fields and translate only the
    /// native readback through this engine's own bindings on the supplied
    /// source output (where the window sat before the write); tiler-owned
    /// reports use only the logical pre and ignore natives (rejected
    /// without the capability, so accepted tiler-owned rows never carry
    /// them). Unmapped or unreadable natives stay unknown: never a guess,
    /// never an adapter table.
    fn effective_member_pre(
        &self,
        attempt: &MemberAttemptEvidence,
        source_output: &OutputId,
        host_owned: bool,
    ) -> Option<(OutputId, String)> {
        match attempt.pre.as_ref()? {
            WorkspaceRef::Logical { output, workspace }
                if !host_owned && output == source_output =>
            {
                Some((output.clone(), workspace.0.clone()))
            }
            WorkspaceRef::Native { output, workspace } if host_owned && output == source_output => {
                self.native_logical(output, workspace.as_str())
                    .map(|logical| (output.clone(), logical))
            }
            _ => None,
        }
    }

    /// Effective logical post homing for one member attempt on an explicit
    /// output, capability-gated like [`WorldEngine::effective_member_pre`]:
    /// host-owned translates only the native post readback through this
    /// engine's own bindings on the given output; tiler-owned uses only
    /// the logical post. Unmapped or unreadable natives stay unknown.
    fn effective_member_post_on(
        &self,
        attempt: &MemberAttemptEvidence,
        output: &OutputId,
        host_owned: bool,
    ) -> Option<(OutputId, String)> {
        match attempt.post.as_ref()? {
            WorkspaceRef::Logical {
                output: ref_output,
                workspace,
            } if !host_owned && ref_output == output => {
                Some((ref_output.clone(), workspace.0.clone()))
            }
            WorkspaceRef::Native {
                output: ref_output,
                workspace,
            } if host_owned && ref_output == output => self
                .native_logical(ref_output, workspace.as_str())
                .map(|logical| (ref_output.clone(), logical)),
            _ => None,
        }
    }

    /// Effective logical post homing for arrival proof: the post translated
    /// on the retained target output (where arrival lands). Same
    /// capability gate as [`WorldEngine::effective_member_pre`].
    fn effective_member_post(
        &self,
        attempt: &MemberAttemptEvidence,
        host_owned: bool,
    ) -> Option<(OutputId, String)> {
        match attempt.post.as_ref()? {
            WorkspaceRef::Logical { output, workspace } if !host_owned => {
                Some((output.clone(), workspace.0.clone()))
            }
            WorkspaceRef::Native { output, workspace } if host_owned => self
                .native_logical(output, workspace.as_str())
                .map(|logical| (output.clone(), logical)),
            _ => None,
        }
    }

    /// Effective logical pre view for one view attempt, capability-gated
    /// like [`WorldEngine::effective_member_pre`]: host-owned translates
    /// only the native current readback through this engine's own bindings
    /// for the attempt's target output; tiler-owned uses only the logical
    /// pre. Unmapped or unreadable natives stay unknown.
    pub(crate) fn effective_view_pre(
        &self,
        attempt: &ViewAttemptEvidence,
        host_owned: bool,
    ) -> Option<String> {
        if !host_owned {
            return None;
        }
        let reference = attempt.pre.as_ref()?;
        if reference.output() != &attempt.target_output {
            return None;
        }
        self.native_logical(reference.output(), reference.native_workspace()?.as_str())
    }

    /// Effective logical post view for one view attempt: same capability
    /// gate and translation rule as [`WorldEngine::effective_view_pre`].
    fn effective_view_post(
        &self,
        attempt: &ViewAttemptEvidence,
        host_owned: bool,
    ) -> Option<String> {
        if !host_owned {
            return None;
        }
        let reference = attempt.post.as_ref()?;
        if reference.output() != &attempt.target_output {
            return None;
        }
        self.native_logical(reference.output(), reference.native_workspace()?.as_str())
    }

    /// Effective logical baseline view for one view attempt: same capability
    /// gate and translation rule as [`WorldEngine::effective_view_pre`].
    fn effective_view_baseline(
        &self,
        attempt: &ViewAttemptEvidence,
        host_owned: bool,
    ) -> Option<String> {
        if !host_owned {
            return None;
        }
        let reference = attempt.baseline.as_ref()?;
        if reference.output() != &attempt.target_output {
            return None;
        }
        self.native_logical(reference.output(), reference.native_workspace()?.as_str())
    }

    /// Proven refusal from one membership attempt over effective homing: an
    /// explicit refusal with an unchanged readable preimage that is not
    /// the target. Anything else (accepted mismatch, throw, unreadable proof,
    /// moved preimage) latches ambiguity, never refusal. The tiler-owned
    /// logical route is unchanged (natives ignored there; host-owned ignores
    /// logical fields).
    ///
    /// The refusal post translates on the supplied source output (the exact
    /// current call preimage for window transfers, retained source for migration),
    /// never the target: a refused
    /// cross-output write leaves the window on the source, so its unchanged
    /// native post still names the source desktop. Translating that post on
    /// the target would unmap (or mismap a repeated global id) and could
    /// never prove refusal. Arrival proof
    /// ([`WorldEngine::member_post_proves_target`]) still translates on the
    /// target; no new output field is added. Output movement itself is not
    /// proven by native ids alone (the same native string repeated across
    /// outputs maps per output and cannot discriminate a move): the latch
    /// below only proves the preimage is unchanged, and the callers
    /// reconcile it against staged homing before settling. A coincidental
    /// same-string mapping that survives the latch still holds without
    /// staged source homing rather than settling refusal.
    fn member_refused(
        &self,
        attempt: &MemberAttemptEvidence,
        source_output: &OutputId,
        target_output: &OutputId,
        target_workspace: &str,
        host_owned: bool,
    ) -> bool {
        attempt.disposition == MemberAttemptDisposition::Called(AttemptDisposition::Refused) && {
            let pre = self.effective_member_pre(attempt, source_output, host_owned);
            // Refusal-only source-side post: the unchanged readback still
            // names the source desktop.
            let post = self.effective_member_post_on(attempt, source_output, host_owned);
            pre.is_some()
                && pre == post
                && pre.as_ref().is_some_and(|(output, workspace)| {
                    output != target_output || workspace != target_workspace
                })
        }
    }

    /// Whether one superseded predecessor attempt proves the predecessor did
    /// not write, so it carries zero own-write disambiguation value and is
    /// pruned eagerly:
    /// an explicit no-call (`AlreadyAtTarget`, or a well-formed
    /// `RefusedBeforeCall`: null pre with a single native post on the
    /// host-owned route — the mechanical no-write fact needs no staged
    /// home proof), or an explicit refusal whose readable preimage is
    /// unchanged and not the target. Unknown/moved preimages and malformed
    /// no-call shapes never prune.
    pub(crate) fn predecessor_proven_non_executing(
        &self,
        pred_target: &TransferTarget,
        attempt: &PropertyAttempt,
        host_owned: bool,
    ) -> bool {
        let Some(attempt) = attempt.as_member() else {
            return false;
        };
        if attempt.disposition == MemberAttemptDisposition::AlreadyAtTarget {
            return true;
        }
        if attempt.disposition == MemberAttemptDisposition::RefusedBeforeCall {
            return host_owned
                && attempt.pre.is_none()
                && matches!(attempt.post, Some(WorkspaceRef::Native { .. }));
        }
        let Some(source_output) = attempt.pre.as_ref().map(|pre| match pre {
            WorkspaceRef::Logical { output, .. } | WorkspaceRef::Native { output, .. } => output,
        }) else {
            return false;
        };
        self.member_refused(
            attempt,
            source_output,
            &pred_target.target_output,
            &pred_target.target_workspace,
            host_owned,
        )
    }

    /// Eagerly drop predecessor rows that prove their call did not write
    /// before push on supersession and again at settlement, so a proven non-executing row
    /// never widens the A->B->A fence nor outlives the evidence that clears it.
    pub(crate) fn prune_non_executing_predecessors(
        &self,
        predecessors: &mut Vec<(TransferTarget, Option<PropertyAttempt>)>,
    ) {
        let host_owned = self.connection.host_owned_workspace_domains();
        predecessors.retain(|(pred_target, pred_attempt)| {
            !pred_attempt.as_ref().is_some_and(|attempt| {
                self.predecessor_proven_non_executing(pred_target, attempt, host_owned)
            })
        });
    }

    /// Proven refusal from one view attempt over effective views: same
    /// unchanged-readable-preimage rule as [`WorldEngine::member_refused`]. A
    /// follow miss is never a refused window: callers hold the parent
    /// ambiguous instead of settling refusal. A `Refused` row whose post
    /// read is unreadable (`post: None`) never proves refusal: on the wire
    /// it is indistinguishable from a called switch the native side refused
    /// with an unreadable readback, so only the readable unchanged pair
    /// qualifies.
    pub(crate) fn view_refused(
        &self,
        attempt: &ViewAttemptEvidence,
        target_workspace: &str,
        host_owned: bool,
    ) -> bool {
        attempt.disposition == AttemptDisposition::Refused && {
            let pre = self.effective_view_pre(attempt, host_owned);
            let post = self.effective_view_post(attempt, host_owned);
            pre.is_some() && pre == post && pre.as_deref() != Some(target_workspace)
        }
    }

    /// Whether one accepted view attempt proves its target was reached: the
    /// effective post (native-only under the capability, logical-only
    /// without it) names the target. The immediate post-write readback proves
    /// the write landed even when the current observation already moved on;
    /// that departure is newer external input, never a reason to re-actuate.
    pub(crate) fn view_post_proves_target(
        &self,
        attempt: &ViewAttemptEvidence,
        host_owned: bool,
    ) -> bool {
        attempt.disposition == AttemptDisposition::Accepted
            && self.effective_view_post(attempt, host_owned).as_deref()
                == Some(attempt.target_workspace.as_str())
    }

    /// Remember one option-1 source release for retry by native intake:
    /// when arrival-gated release defers (partial list or pending
    /// creation), the pair is retried until it releases exactly once, so
    /// settling the flight never orphans a dormant binding. Deduplicated.
    pub(crate) fn defer_source_release(
        &mut self,
        source_output: &OutputId,
        workspace: &str,
    ) -> Vec<String> {
        let entry = (source_output.0.clone(), workspace.to_owned());
        if !self
            .world
            .settlement
            .pending_source_releases
            .contains(&entry)
        {
            self.world.settlement.pending_source_releases.push(entry);
        }
        Vec::new()
    }

    /// Arrival-gated source release for one migration (option 1): the
    /// migrated workspace left `source_output`, so every native pair on
    /// that output still naming it is released, and every released
    /// desktop present in the complete native order adopts at once as a
    /// fresh empty logical row at its native-order position through the
    /// ordinary outside rule — whether selected or not. No
    /// reverse-migration provenance is retained and no eligible spare is
    /// reused: newcomers always mint fresh logical ids.
    ///
    /// Callers reach this only after every surviving member's staged
    /// homing names the target: positive per-member native arrival proof
    /// is required, never a roster-absence predicate — a missing,
    /// unreadable, or contradictory receipt for any member holds the
    /// flight instead. Refusal rollback is unreachable: a refused
    /// migration still has members homed at the source (outstanding),
    /// and a latched refusal returns before this point. No vacancy
    /// inference from window facts (a stale or gapped occupant fact never
    /// gates release) and no attempt-proof gate (settlement keeps its own
    /// proof gates; an unproven refill still holds below). Host-owned
    /// only. A complete native list gates any binding mutation: with a
    /// partial enumeration the core cannot tell a vacated desktop from
    /// an unreported one, so partial reports never release or adopt.
    /// Any pending creation on the output defers (late desktops belong to
    /// it, the ordinary adoption rule). A logical still on the source
    /// ring is never released. The retained core view follows only a
    /// selected adoption (the report's current names the fresh desktop);
    /// a non-current adoption leaves views to echo observation.
    /// Returns the adopted fresh ids in native-order sequence.
    pub(crate) fn release_migrated_source_backing(
        &mut self,
        source_output: &OutputId,
        workspace: &str,
    ) -> Vec<String> {
        // Slot proof advances both projections together; it never re-adopts a
        // vacated source pair through the legacy migration release path.
        if self.connection.shared_roster_slots() {
            return Vec::new();
        }
        if !self.connection.host_owned_workspace_domains() {
            return Vec::new();
        }
        // Operation-scoped: only pairs naming the migrated workspace that
        // no longer lives on this ring. A logical still on the ring is
        // never released, and with no pairs left there is no work to
        // retain.
        if self
            .world
            .workspace
            .mapping
            .get(&source_output.0)
            .is_some_and(|ring| ring.iter().any(|id| id == workspace))
        {
            return Vec::new();
        }
        let has_pairs = self
            .world
            .settlement
            .native_map
            .iter()
            .any(|((out, _), logical)| out == &source_output.0 && logical == workspace);
        if !has_pairs {
            return Vec::new();
        }
        // Deferral retains work: when the gates below cannot proceed, the
        // pair is remembered and retried by native intake until it
        // releases exactly once — settling the flight must never orphan
        // a dormant binding.
        if self.primary_only_static_output(&source_output.0)
            || self.scratch.primary_only_role_changed
            || !self.native_list_complete(&source_output.0)
        {
            return self.defer_source_release(source_output, workspace);
        }
        // Ordinary adoption rule: while a creation is outstanding on this
        // output, unmapped desktops belong to it, never to fresh adoption.
        if self
            .world
            .settlement
            .retained_creations
            .iter()
            .any(|pending| pending.target_output == *source_output)
        {
            return self.defer_source_release(source_output, workspace);
        }
        let order: Vec<String> = self
            .world
            .staged
            .observation
            .native
            .iter()
            .find(|entry| entry.output == *source_output)
            .map(|entry| entry.native_order.clone())
            .unwrap_or_default();
        let mut vacated: Vec<String> = Vec::new();
        self.world
            .settlement
            .native_map
            .retain(|(out, native), logical| {
                if out == &source_output.0 && logical == workspace {
                    vacated.push(native.clone());
                    false
                } else {
                    true
                }
            });
        if vacated.is_empty() {
            return Vec::new();
        }
        // The selected desktop must be present in the complete order: a
        // current outside a complete enumeration is contradictory adapter
        // evidence (hold, never mint rows for it). Listed-but-unmapped
        // desktops adopt at order position through the ordinary rule,
        // selected or not. Settled arrival-gated adoption clears any
        // locally retired marker first so the ordinary rule still mints a
        // fresh id (settled behavior preserved).
        let mut adopted: Vec<(String, String)> = Vec::new();
        for native in vacated {
            if !order.iter().any(|id| id == &native) {
                continue;
            }
            self.world
                .settlement
                .retired_natives
                .remove(&(source_output.0.clone(), native.clone()));
            if let Some(fresh) = self.adopt_single_native(&source_output.0, &native) {
                adopted.push((native, fresh));
            }
        }
        let current = self
            .world
            .staged
            .observation
            .native
            .iter()
            .find(|entry| entry.output == *source_output)
            .and_then(|entry| entry.current_native.clone())
            .unwrap_or_default();
        for (native, fresh) in &adopted {
            if *native == current {
                self.world
                    .workspace
                    .views
                    .insert(source_output.0.clone(), fresh.clone());
            }
        }
        adopted.into_iter().map(|(_, fresh)| fresh).collect()
    }

    /// Whether one raw member attempt proves arrival at its retained
    /// target: the effective post (native-only under the capability,
    /// translated on the target output; logical-only without it) names the
    /// target homing. A stale staged reading (delayed capture) never vetoes
    /// this proof; a different known staged homing stays newer external
    /// input and wins elsewhere.
    fn member_post_proves_target(&self, attempt: &MemberAttemptEvidence, host_owned: bool) -> bool {
        let post_proves = self
            .effective_member_post(attempt, host_owned)
            .as_ref()
            .is_some_and(|(output, workspace)| {
                output == &attempt.target_output && workspace == &attempt.target_workspace
            });
        match attempt.disposition {
            MemberAttemptDisposition::Called(AttemptDisposition::Accepted) => post_proves,
            MemberAttemptDisposition::AlreadyAtTarget => {
                // No-call consumption proves only with non-null equal raw
                // pre/post references AND the effective post translating to
                // the attempt target.
                attempt.pre.is_some() && attempt.pre == attempt.post && post_proves
            }
            MemberAttemptDisposition::Called(
                AttemptDisposition::Refused | AttemptDisposition::Threw,
            )
            | MemberAttemptDisposition::RefusedBeforeCall => false,
        }
    }

    /// Proven abandonment of one retained view flight: the correlated attempt
    /// proves the target was reached (see
    /// [`WorldEngine::view_post_proves_target`]) but the current echo names a
    /// different known workspace. The user moved after our proven write, even
    /// back to the previously seen view: adopt the echo instead of holding
    /// forever or re-actuating a settled write.
    fn view_proven_then_abandoned(
        &self,
        attempt: &ViewAttemptEvidence,
        target_workspace: &str,
        echo: Option<&str>,
        host_owned: bool,
    ) -> bool {
        self.view_post_proves_target(attempt, host_owned)
            && echo.is_some_and(|current| {
                current != target_workspace
                    && self
                        .world
                        .workspace
                        .mapping
                        .get(&attempt.target_output.0)
                        .is_some_and(|ring| ring.iter().any(|id| id == current))
            })
    }

    /// Third-location proof from one view attempt over effective views: a
    /// readable post that is neither the target nor the KNOWN
    /// observation-time baseline proves newer external input. Unknown or empty
    /// baselines never prove third locations: a post matching an unknown
    /// baseline reads as ambiguity, never supersession. An unchanged preimage
    /// (`pre == post`) is never external proof even when the baseline
    /// differs: the write left the view where it was, so the attempt latches
    /// ambiguity without re-actuation. Target observation wins elsewhere
    /// (callers check exact echo before consulting this): this predicate never
    /// overrides an exact target proof.
    fn view_third_location(
        &self,
        attempt: &ViewAttemptEvidence,
        target_workspace: &str,
        host_owned: bool,
    ) -> bool {
        let post = self.effective_view_post(attempt, host_owned);
        let baseline = self.effective_view_baseline(attempt, host_owned);
        let Some(post) = post.as_deref() else {
            return false;
        };
        let Some(baseline) = baseline.as_deref() else {
            return false;
        };
        if post.is_empty() || baseline.is_empty() {
            return false;
        }
        if post == target_workspace {
            return false;
        }
        if post == baseline {
            return false;
        }
        if self.effective_view_pre(attempt, host_owned).as_deref() == Some(post) {
            return false;
        }
        true
    }
}
