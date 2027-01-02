#![forbid(unsafe_code)]

//! Product select handoff lane (claim-slot protocol).
//!
//! Split from [`crate::runtime`]: the armed select-only claim slot shared
//! between the engine (which stores one admitted claim per applied world
//! command) and the main-thread tile controller (which claims it,
//! submits it nonblocking to the serialized off-main Dock-swipe selection
//! owner, and reports the polled completion). The proven outcome reports
//! back under the claim's stable operation identity so the core settles
//! its planner-owned view target instead of retaining it. The drain
//! returns the typed setter disposition plus genuine native reads on every
//! path - the core owns every verdict from the staged row plus the
//! observation.

use std::time::Duration;
#[cfg(any(target_os = "macos", test))]
use std::time::Instant;

use crate::runtime::{RuntimeHandle, Shared, invalidate_clock, lock_shared};
use crate::runtime_thread::EngineJob;
use crate::runtime_types::{ClaimedSelect, CreationWitness};
use tiler_core::world_report::FrameSetter;

// A guarded hotkey is no longer current intent after a password prompt or
// prolonged topology outage. Check at existing release/drain turns only.
const SELECT_GUARD_MAX_AGE: Duration = Duration::from_secs(2);

fn select_guard_expired(claim: &ClaimedSelect) -> bool {
    claim
        .select_guarded_since
        .is_some_and(|since| since.elapsed() >= SELECT_GUARD_MAX_AGE)
}

impl Shared {
    /// Release fresh parked selects to the claim-queue front (park
    /// order preserved), silently discarding expired ones. Returns `(released_any, wake_to_signal)`:
    /// the wake is `Some` only when a released claim is actionable
    /// right now; otherwise the next coherent projection that
    /// rebinds a released claim wakes through the ordinary refresh
    /// path. Shared by the host-edge handle API and the
    /// command-only release in coherent reply consumption.
    pub(crate) fn resume_parked_selects(&mut self) -> (bool, Option<crate::ffi::MainWakeSignal>) {
        let mut parked = self.select_actuator.take_parked();
        if parked.is_empty() {
            return (false, None);
        }
        let watermark = self.clock.get();
        let publication = self.native_publication;
        let mut released = false;
        let mut actionable = false;
        while let Some(parked) = parked.pop_back() {
            if select_guard_expired(&parked.claim) {
                self.select_actuator.discard_claim(parked.claim);
                continue;
            }
            if self.select_actuator.claim_is_discarded(&parked.claim) {
                continue;
            }
            released = true;
            actionable |=
                self.select_actuator
                    .claim_grant_actionable(&parked.claim, watermark, publication);
            self.select_pending.push_front(parked.claim);
        }
        if actionable {
            self.select_claim_pending = true;
            (released, self.main_wake.clone())
        } else {
            (released, None)
        }
    }

    pub(crate) fn actuator_reconciliation_pending(&self) -> bool {
        self.select_actuator.has_reconciliation_pending()
            || self.select_pending.iter().any(|claim| {
                self.select_actuator.claim_is_authorized(claim)
                    && !self.select_actuator.claim_grant_actionable(
                        claim,
                        self.clock.get(),
                        self.native_publication,
                    )
            })
    }
}

/// Remove every queued send claim from `guard`'s pending queue and
/// return their operation identities for barrier accounting. Selects
/// (queued or parked) and claimed/inflight sends are untouched.
fn take_queued_send_ops(guard: &mut Shared) -> Vec<Option<String>> {
    let mut operations = Vec::new();
    guard.select_pending.retain(|claim| {
        if matches!(
            claim.action,
            crate::runtime_types::InputSemanticAction::WorkspaceSend { .. }
        ) {
            operations.push(claim.operation_id.clone());
            false
        } else {
            true
        }
    });
    operations
}

impl RuntimeHandle {
    /// Claim the next drainable product claim for the main-thread lane.
    ///
    /// Sends keep FIFO order and barrier every standalone select: while
    /// any send is queued, inflight, or terminal-unincorporated, only the
    /// oldest queued send claims. Otherwise the scan walks the queue in
    /// order and claims the first *authorized* standalone select — the
    /// latest grant for its output projected from a coherence-proved
    /// reply. Superseded select claims (a newer grant stands for their
    /// output) and unbound claims drop silently with zero attempts;
    /// claims awaiting their first projection stay queued and the scan
    /// moves past them, so an independent output's authorized work
    /// drains without waiting on a sibling. The single issued slot
    /// (prepared/issued/terminal-unincorporated) blocks every new claim.
    /// Marks the slot busy so concurrent claims serialize. Taking a
    /// claim consumes the publish wake only when the queue empties.
    /// Pair every `Some` with [`RuntimeHandle::release_select_after_drain`].
    pub fn claim_select_for_drain(&self) -> Option<ClaimedSelect> {
        fn is_send(claim: &ClaimedSelect) -> bool {
            matches!(
                claim.action,
                crate::runtime_types::InputSemanticAction::WorkspaceSend { .. }
            )
        }
        let mut guard = lock_shared(&self.shared);
        if guard.select_busy {
            return None;
        }
        // One prepared/issued select slot at a time, and nothing claims
        // across an occupied slot — sends included (a send may claim
        // only behind no active select and no older send).
        if guard.select_actuator.slot_busy() {
            return None;
        }
        // Sends claim oldest-first wherever they queue, skipping
        // waiting selects (binding v4: any queued send barriers
        // standalone issuance, so no select may claim ahead of it).
        // A blocked send (active select slot or older send) stops all
        // claiming behind it.
        while let Some(index) = guard.select_pending.iter().position(is_send) {
            if guard.select_actuator.send_claim_blocked() {
                return None;
            }
            let claim = guard.select_pending.remove(index)?;
            if claim.operation_id.is_none() {
                // Unbound send remnant: leave the queued count
                // consistent and keep scanning.
                guard.select_actuator.send_discarded(&[None]);
                continue;
            }
            guard
                .select_actuator
                .send_claimed(claim.operation_id.clone());
            guard.select_busy = true;
            guard.select_claim_pending = !guard.select_pending.is_empty();
            return Some(claim);
        }
        // No queued send: an inflight/terminal/unknown/reserved send
        // still barriers new select claims until valid ack.
        if guard.select_actuator.send_blocks_selects() {
            return None;
        }
        let mut index = 0;
        // One pending slot: remember only whether the scan discarded
        // the claim naming the bound deferred intent.
        let pending_op = guard
            .selection_focus_pending
            .as_ref()
            .map(|pending| pending.operation_id.clone());
        let mut pending_discarded = false;
        let note_discarded = |discarded: &mut bool, op: Option<&str>| {
            *discarded |= op.is_some() && op == pending_op.as_deref();
        };
        while index < guard.select_pending.len() {
            let claim = &guard.select_pending[index];
            if claim.operation_id.is_none() || guard.select_actuator.claim_is_discarded(claim) {
                note_discarded(&mut pending_discarded, claim.operation_id.as_deref());
                guard.select_pending.remove(index);
                continue;
            }
            if select_guard_expired(claim) {
                let claim = guard.select_pending.remove(index)?;
                note_discarded(&mut pending_discarded, claim.operation_id.as_deref());
                guard.select_actuator.discard_claim(claim);
                continue;
            }
            if guard.select_actuator.claim_is_authorized(claim) {
                // Sealed or pin-stale grants skip (retained awaiting
                // the next coherent projection): claiming them would
                // spin drain -> mark-denied -> requeue forever.
                let actionable = guard.select_actuator.claim_grant_actionable(
                    claim,
                    guard.clock.get(),
                    guard.native_publication,
                );
                if !actionable {
                    index += 1;
                    continue;
                }
                let claim = guard.select_pending.remove(index)?;
                guard.select_busy = true;
                guard.select_claim_pending = !guard.select_pending.is_empty();
                drop(guard);
                if pending_discarded && let Some(op) = pending_op.as_deref() {
                    self.flush_discarded_selection_focus(op);
                }
                return Some(claim);
            }
            let superseded = claim
                .select_target_output
                .as_deref()
                .is_some_and(|output| guard.select_actuator.output_has_grant(output));
            if superseded {
                note_discarded(&mut pending_discarded, claim.operation_id.as_deref());
                guard.select_pending.remove(index);
                continue;
            }
            index += 1;
        }
        if guard.select_pending.is_empty() {
            guard.select_claim_pending = false;
        }
        drop(guard);
        if pending_discarded && let Some(op) = pending_op.as_deref() {
            self.flush_discarded_selection_focus(op);
        }
        None
    }

    /// The first-effect permit for one claimed standalone select, handed
    /// to the select owner before submit (never carried by send routes).
    /// `Some` only for the latest authorized grant on its output with
    /// the send barrier clear and the single slot free; the prepared
    /// slot is held from here until issue, abandon, or a genuine
    /// unissued refusal frees it.
    #[must_use]
    pub fn select_issue_permit(
        &self,
        claim: &ClaimedSelect,
    ) -> Option<crate::select_actuator::SelectIssuePermit> {
        let permit = lock_shared(&self.shared)
            .select_actuator
            .issue_permit_for(claim)?;
        // Activation binds the Weak fence so the no-arg `mark_issued()`
        // fences current pins/seal/send barrier from any owner thread.
        permit.bind_shared(std::sync::Arc::downgrade(&self.shared));
        Some(permit)
    }

    /// Retire an issued permit whose native side proved the exact
    /// current state (no-call `Ok` completion): frees the slot and
    /// drops the grant with no requeue and no refusal row — a fresh
    /// read settles the core, and a later divergence rebinds through a
    /// new claim/grant. Distinct from
    /// [`Self::abandon_select_completion`] (unissued fence refusal,
    /// retryable by requeuing the descriptor).
    pub fn retire_select_no_call(
        &self,
        permit: &crate::select_actuator::SelectIssuePermit,
    ) -> bool {
        lock_shared(&self.shared)
            .select_actuator
            .retire_permit_no_call(permit)
    }

    /// Whether actuator reconciliation is owed through a fresh
    /// publication: an issued select terminal staged, a staged
    /// creation row, or a send barrier (terminal or unknown proof)
    /// awaiting incorporation. The recovery-publication gate includes
    /// this so an unchanged topology still yields the owed read.
    #[must_use]
    pub fn has_actuator_reconciliation_pending(&self) -> bool {
        lock_shared(&self.shared).actuator_reconciliation_pending()
    }

    /// Whether an issued select or its unincorporated receipt currently
    /// holds the shared selector (prepared grants never hold it).
    #[must_use]
    pub fn select_pager_held(&self) -> bool {
        lock_shared(&self.shared)
            .select_actuator
            .select_pager_held()
    }

    /// Whether a completed select is still the latest authority for its
    /// output (the obsolete-focus gate): an issued permit's own
    /// `authorized()` stays true after issue, so only the actuator's
    /// current grant proves the completion is not superseded.
    #[must_use]
    pub fn select_completion_is_latest(
        &self,
        operation_id: &str,
        output: &tiler_core::directional::OutputId,
    ) -> bool {
        lock_shared(&self.shared)
            .select_actuator
            .is_latest(operation_id, output)
    }

    /// Abandon one prepared slot whose owner completed without issuing
    /// (superseded/canceled, or verified exact-current): frees the slot
    /// and revokes the grant with zero synthetic attempts. Returns
    /// whether the permit held the prepared slot.
    pub fn abandon_select_completion(
        &self,
        permit: &crate::select_actuator::SelectIssuePermit,
    ) -> bool {
        lock_shared(&self.shared)
            .select_actuator
            .abandon_permit(permit)
    }

    /// Requeue one claimed select at the queue front after a sealed
    /// (retryable) mark refusal abandoned its prepared slot, or after
    /// `select_issue_permit` returned `None` post-claim (barrier/republish
    /// race) while the descriptor is still the latest grant: the next
    /// coherent projection reinstalls/refreshes its grant and rebinds
    /// its baseline from that report alone, and the scan drains it again
    /// — at most one extra cycle, zero refusal evidence, no lost
    /// descriptor. Callers
    /// release the drain (`release_select_after_drain`) before requeue.
    /// Returns false (claim rejected under the lock, never queued) when
    /// superseded: its output's live grant names a different operation.
    /// Still-latest authorized claims (including temporarily
    /// sealed/stale-pinned, which are not revoked) and
    /// awaiting-projection claims requeue true.
    pub fn requeue_select_claim(&self, claim: ClaimedSelect) -> bool {
        let wake = {
            let mut guard = lock_shared(&self.shared);
            let superseded = claim.operation_id.is_some()
                && !guard.select_actuator.claim_is_authorized(&claim)
                && claim
                    .select_target_output
                    .as_deref()
                    .is_some_and(|output| guard.select_actuator.output_has_grant(output));
            if superseded || guard.select_actuator.claim_is_discarded(&claim) {
                return false;
            }
            guard.select_pending.push_front(claim);
            guard.select_claim_pending = true;
            guard.main_wake.clone()
        };
        if let Some(wake) = wake {
            wake.signal();
        }
        true
    }

    /// Free one prepared select slot for temporary deferral while
    /// leaving its still-latest grant sealed (unrevoked, entry kept)
    /// until the next coherent projection rebinds its pins. Pair with
    /// [`Self::requeue_select_claim`] on mark-false deferral (sealed,
    /// stale pins, or a queued send): the descriptor survives, the
    /// slot frees for the send, and nothing reissues until truth.
    /// Returns false when the grant is no longer latest (abandon path).
    pub fn release_select_slot_sealed(
        &self,
        permit: &crate::select_actuator::SelectIssuePermit,
    ) -> bool {
        lock_shared(&self.shared)
            .select_actuator
            .release_prepared_permit_sealed(permit)
    }

    /// Consume the published-claim wake hint once: true when the engine
    /// stored an actionable claim since the last take (or the last claim,
    /// drop, or settle that cleared it). The host-woken main loop checks
    /// this on every iteration to run the cadence body early; the drain
    /// site clears it by claiming. Coalesced across bursts; never blocks.
    /// Steady state (no publication) stays quiet, so idle polling never
    /// quickens.
    pub fn take_select_claim_pending(&self) -> bool {
        std::mem::replace(&mut lock_shared(&self.shared).select_claim_pending, false)
    }

    /// Release the select claim after the main-thread drain settles
    /// (success, gate refusal, drift, or no effect - every path releases
    /// exactly once; a sent press is never replayed). When entries are
    /// still queued, the publish wake re-arms plus the shared main wake
    /// signals (flag-set then signal), so the next drain runs on the
    /// completion event instead of waiting out the cadence: FIFO dequeue
    /// on causal completion. Pair with
    /// [`RuntimeHandle::report_select_attempt`]: the drain reports its
    /// proven native outcome under the claim's operation identity so the
    /// core settles the planner-owned view target (never replayed).
    pub fn release_select_after_drain(&self) {
        let wake = {
            let mut guard = lock_shared(&self.shared);
            guard.select_busy = false;
            if guard.select_pending.is_empty() {
                None
            } else {
                guard.select_claim_pending = true;
                guard.main_wake.clone()
            }
        };
        if let Some(wake) = wake {
            wake.signal();
        }
    }

    /// Proven outcome of one main-thread select drain, staged as a raw
    /// view-attempt row for the next world report (data lane,
    /// best-effort: a full lane drops the row counted in diagnostics,
    /// and the retained view target settles on the next select or
    /// observation instead). Call with the
    /// `operation_id` of the drained claim, the exact core-owned
    /// `target_output` the plan bound (`None` when no plan bound - the
    /// stage drops without a row and never guesses an output), the drain's
    /// typed setter disposition, genuine typed native Space reads around
    /// the actuation (`None` where unread - never guessed), the
    /// observation-time typed baseline (`None` where unread at dispatch -
    /// never guessed), and the adapter-bracketed membership read for an
    /// accepted exact detached post (`None` withholds proof). A
    /// Desktop/Detached read is never flattened to a bare SID: both arms
    /// keep their own authority. The core derives confirmation, refusal,
    /// ambiguity, and supersession from the row plus the staged
    /// observation - the adapter never sends verdicts.
    ///
    /// No-call completions never reach here: a guard-deferred select
    /// parks ([`Self::park_select_claim`]), a verified exact-current
    /// completion retires ([`Self::retire_select_no_call`]), and a
    /// superseded preparation abandons — none of them stage synthetic
    /// evidence. This lane now carries only genuine read-carrying
    /// feedback (send follow rows in production).
    #[allow(clippy::too_many_arguments)]
    pub fn report_select_attempt(
        &self,
        operation_id: &str,
        target_output: Option<&str>,
        setter: FrameSetter,
        pre: Option<crate::runtime_types::SelectPhysical>,
        post: Option<crate::runtime_types::SelectPhysical>,
        baseline: Option<crate::runtime_types::SelectPhysical>,
        post_member: Option<tiler_core::directional::WindowId>,
    ) {
        if operation_id.is_empty() {
            return;
        }
        // Legacy lane semantics unchanged (send/follow staging): an
        // unissued report for the prepared slot frees it; issued slots
        // stay owned by their terminal receipt.
        lock_shared(&self.shared)
            .select_actuator
            .note_unissued_select_report(operation_id);
        let job = EngineJob::ViewAttempt {
            operation_id: operation_id.to_owned(),
            target_output: target_output
                .map(|output| tiler_core::directional::OutputId(output.to_owned())),
            setter,
            pre,
            post,
            baseline,
            post_member,
        };
        // Bump before enqueue (see `invalidate_clock` in runtime).
        invalidate_clock(&self.shared);
        if !self.inbox.try_send_data(job) {
            lock_shared(&self.shared).diagnostics.data_dropped_full += 1;
        }
    }

    /// Proven outcome of one native creation leg, staged as a raw native
    /// creation attempt row for the next world report (same data-lane
    /// best-effort contract as [`RuntimeHandle::report_select_attempt`]).
    /// Call with the desire's operation identity (the core consumes only
    /// the first exact-correlated attempt per op) plus the create leg's
    /// typed setter and genuine native orders around it. `order_after`
    /// is the first readable full post-order, never a substituted preimage.
    /// `created_sid` names the verified
    /// appended desktop only (`None` on refusal/unknown, never guessed).
    /// `witness` is the adapter-private causal stamp of the completed read
    /// that proved the after-image (`supplied` only on the delayed tile
    /// lane, naming the publication that supplied its row); a changed
    /// `Accepted` receipt waits for the exact supplier or a publication
    /// begun after that read. The core owns binding and settlement over
    /// this plus the fresh `native[]` readback.
    #[allow(clippy::too_many_arguments)]
    pub fn report_creation_attempt(
        &self,
        operation_id: &str,
        logical: &str,
        output: &str,
        setter: FrameSetter,
        order_before: &[u64],
        order_after: &[u64],
        created_sid: Option<u64>,
        attempt_ms: u64,
        witness: CreationWitness,
    ) {
        use tiler_core::directional::OutputId;
        if operation_id.is_empty() || logical.is_empty() {
            return;
        }
        let job = EngineJob::NativeCreation {
            operation_id: operation_id.to_owned(),
            logical: logical.to_owned(),
            output: OutputId(output.to_owned()),
            setter,
            order_before: order_before.to_vec(),
            order_after: order_after.to_vec(),
            created_sid,
            attempt_ms,
            witness,
        };
        // Bump before enqueue (see `invalidate_clock` in runtime).
        invalidate_clock(&self.shared);
        // Arm the hint under the same Shared lock that admits the job, and
        // only on a successful send: Shared -> Inbox ordering (the inbox
        // never locks Shared) makes the queued job and the armed hint one
        // atomic step for every Shared-only reader, and the engine's
        // settle — which holds Shared before scanning the queue — cannot
        // clear the hint between the send and the arm.
        let sent = {
            let mut guard = lock_shared(&self.shared);
            let sent = self.inbox.try_send_data(job);
            if sent {
                guard.creation_receipt_pending = true;
            }
            sent
        };
        if !sent {
            lock_shared(&self.shared).diagnostics.data_dropped_full += 1;
        }
    }

    /// Proven outcome of one settled live send, staged as raw
    /// membership-attempt (plus, for follows, raw follow-view-attempt) rows
    /// for the next world report (same data-lane best-effort contract as
    /// [`RuntimeHandle::report_select_attempt`]). Called by the tile for
    /// settled effect completions and submit-time refusals. `setter` is the
    /// owner's raw native disposition captured at the actual write boundary
    /// — staged verbatim, never derived from any arrival outcome.
    /// `pre_member` is the genuine pre-write homing read around the dispatch
    /// (`None` unread - never guessed); `post_member` is the
    /// drain-verified arrival Space (`Some` only on a verified exact
    /// arrival, `None` otherwise - never guessed). Follows additionally
    /// stage the genuine view-current reads plus the observation-time
    /// baseline under `follow_view_operation` — the reply-published follow
    /// view flight identity carried by the claim (the existing view-attempt
    /// lane correlates it against that retained View transfer, dropping
    /// silently when the core minted no follow flight, as for stays);
    /// `None` stages no view and invents none. The core settles its retained window
    /// transfer (plus the follow view flight) from this plus the staged
    /// observation. Call with the `operation_id` of the drained claim (the
    /// engine ignores ids naming no retained transfer).
    #[allow(clippy::too_many_arguments)]
    pub fn report_send_outcome(
        &self,
        operation_id: &str,
        target_output: Option<&str>,
        setter: FrameSetter,
        pre_member: Option<u64>,
        post_member: Option<u64>,
        pre_view: Option<u64>,
        post_view: Option<u64>,
        baseline: Option<crate::runtime_types::SelectPhysical>,
        follow_view_operation: Option<&str>,
    ) {
        if operation_id.is_empty() {
            return;
        }
        // The send is terminal at this staging boundary: retain the
        // exact row durably in the actuator FIRST (the data-lane job
        // below is only a nudge and may drop on a full lane), and
        // barrier new standalone issue until the receipt owner acks
        // incorporation of the retained row.
        lock_shared(&self.shared).select_actuator.send_terminal(
            Some(operation_id),
            Some(crate::select_actuator::SendTerminalRow::Member {
                setter,
                pre_sid: pre_member,
                post_sid: post_member,
                follow: follow_view_operation.map(|follow_op| {
                    crate::select_actuator::SendFollowPin {
                        operation_id: follow_op.to_owned(),
                        target_output: target_output
                            .map(|output| tiler_core::directional::OutputId(output.to_owned())),
                        pre: pre_view.map(crate::runtime_types::SelectPhysical::Desktop),
                        post: post_view.map(crate::runtime_types::SelectPhysical::Desktop),
                        baseline,
                    }
                }),
            }),
        );
        let job = EngineJob::MemberAttempt {
            operation_id: operation_id.to_owned(),
            setter,
            pre_sid: pre_member,
            post_sid: post_member,
        };
        // Bump before enqueue (see `invalidate_clock` in runtime).
        invalidate_clock(&self.shared);
        if !self.inbox.try_send_data(job) {
            lock_shared(&self.shared).diagnostics.data_dropped_full += 1;
        }
        if let Some(follow_op) = follow_view_operation {
            // Follow view flights never carry a detached destination, so
            // their member reads are Desktop-arm only by contract.
            self.report_select_attempt(
                follow_op,
                target_output,
                setter,
                pre_view.map(crate::runtime_types::SelectPhysical::Desktop),
                post_view.map(crate::runtime_types::SelectPhysical::Desktop),
                baseline,
                None,
            );
        }
    }

    /// Stage one settled send at the tile boundary — the single helper
    /// both the live poll and the shutdown drain call. A called settle
    /// stages its legacy called member row plus any follow-view row
    /// verbatim via [`RuntimeHandle::report_send_outcome`]. A pre-call
    /// display refusal suppresses both legacy receipts: `Observed`
    /// enqueues exactly one dedicated no-call member job carrying the
    /// proved native home verbatim (borrowed from the settle, one owned
    /// job, never a setter), and `Unknown` enqueues no feedback at all.
    /// Callers queue this before any owner-reread trigger so the fresh
    /// report that reread causes pairs with the already-queued row.
    pub fn report_send_settle(&self, settle: &crate::workspace_send::SendSettle) {
        match &settle.display_refusal {
            None => self.report_send_outcome(
                settle.target.operation_id(),
                Some(settle.target.source().output.0.as_str()),
                settle.setter,
                settle.pre_member,
                settle.post_member,
                settle.pre_view,
                settle.post_view,
                settle
                    .baseline
                    .map(crate::runtime_types::SelectPhysical::Desktop),
                settle.follow_view_operation.as_deref(),
            ),
            Some(crate::workspace_send_effect::PreCallDisplayRefusal::Unknown) => {
                // No receipt row will ever arrive: barrier held by
                // proof-based fresh-facts acknowledgment only, never
                // awaiting an impossible receipt.
                lock_shared(&self.shared)
                    .select_actuator
                    .send_unknown(settle.target.operation_id());
            }
            Some(crate::workspace_send_effect::PreCallDisplayRefusal::Observed(observation)) => {
                // No-call arm: the send IS terminal here; note the
                // barrier before staging the proved-home row so a full
                // data lane can never strand the effect lane open.
                lock_shared(&self.shared).select_actuator.send_terminal(
                    Some(settle.target.operation_id()),
                    Some(crate::select_actuator::SendTerminalRow::RefusedBeforeCall {
                        window: settle.target.window().to_owned(),
                        post_output: observation.output.clone(),
                        post_sid: observation.space,
                    }),
                );
                let job = EngineJob::MemberRefusedBeforeCall {
                    operation_id: settle.target.operation_id().to_owned(),
                    window: settle.target.window().to_owned(),
                    post_output: observation.output.clone(),
                    post_sid: observation.space,
                };
                // Bump before enqueue (see `invalidate_clock` in runtime).
                invalidate_clock(&self.shared);
                if !self.inbox.try_send_data(job) {
                    lock_shared(&self.shared).diagnostics.data_dropped_full += 1;
                }
            }
        }
    }

    /// Flush one select/send lane report under its dispatch trace: the
    /// owner's accumulation (trace identity, `pid` 0) plus the owner-thread
    /// execution record (`timing-lane-exec` with the lane class as
    /// outcome). The lane report rides the handoff, not the engine maps, so
    /// this joins through the bounded op map (`op-<seq>` to trace): unknown
    /// or unmapped identities drop silently (the op-settle path already
    /// stages the drain evidence; this only adds the lane split).
    #[cfg(target_os = "macos")]
    pub(crate) fn flush_lane_native(
        &self,
        operation_id: &str,
        report: crate::stage_timing::LaneNativeReport,
    ) {
        let Some(seq) = crate::stage_timing::parse_op_seq(operation_id) else {
            return;
        };
        let Some((trace, _, _)) = crate::stage_timing::trace_for_op(seq) else {
            return;
        };
        crate::stage_timing::emit_native_agg_for_trace(&self.shared, trace, report.summary);
        crate::stage_timing::record(
            &self.shared,
            trace,
            crate::stage_timing::stage::LANE_EXEC,
            report.kind,
            report.exec_us,
        );
    }

    /// Emit one coalesced border-submit record (`timing-publish` with the
    /// `border-submit` detail) under the latest publication trace:
    /// `elapsed_us` is the tick-plus-drive time for a pushed change
    /// (change-only: `BorderEffect::None` never calls this). Coalesced
    /// latest-publication attribution only - never an exact causal
    /// per-action render or paint claim (submit, never painted proof; an
    /// obsolete publication may be skipped entirely). No-op when disabled
    /// or when no publication has landed yet (trace 0).
    #[cfg(target_os = "macos")]
    pub(crate) fn note_border_submit(&self, elapsed_us: u64) {
        let trace = crate::stage_timing::last_publish();
        if trace == 0 {
            return;
        }
        crate::stage_timing::record(
            &self.shared,
            trace,
            crate::stage_timing::stage::PUBLISH,
            "border-submit",
            elapsed_us,
        );
    }

    /// Emit one coalesced indicator-submit record (`timing-publish` with
    /// the `indicator-submit` detail) under the latest publication trace:
    /// `elapsed_us` is the tick-plus-push time for an applied render
    /// (change-only: duplicate/disarmed ticks never call this). Same
    /// coalesced-attribution contract as
    /// [`RuntimeHandle::note_border_submit`]. No-op when disabled or
    /// publication-less.
    #[cfg(target_os = "macos")]
    pub(crate) fn note_indicator_submit(&self, elapsed_us: u64) {
        let trace = crate::stage_timing::last_publish();
        if trace == 0 {
            return;
        }
        crate::stage_timing::record(
            &self.shared,
            trace,
            crate::stage_timing::stage::PUBLISH,
            "indicator-submit",
            elapsed_us,
        );
    }

    /// Release one deferred selection focus after the native selection
    /// proved arrival (main thread, on the matching select completion's
    /// verified post): the post must name the bound Desktop Space, the app
    /// must be live at its bound generation, and the foreground must not
    /// have moved to another app. Anything else drops the intent counted
    /// instead of dispatching stale; a repeat completion finds nothing (no
    /// replay). See
    /// [`crate::world_dispatch::release_selection_focus_after_arrival`].
    #[cfg(any(target_os = "macos", test))]
    pub(crate) fn release_selection_focus(
        &self,
        completion_op: Option<&str>,
        post: Option<crate::runtime_types::SelectPhysical>,
        frontmost_pid: Option<u32>,
    ) -> crate::world_dispatch::SelectionFocusRelease {
        crate::world_dispatch::release_selection_focus_after_arrival(
            &self.shared,
            &self.focus_queue,
            completion_op,
            match post {
                Some(crate::runtime_types::SelectPhysical::Desktop(sid)) => Some(sid),
                _ => None,
            },
            frontmost_pid,
        )
    }

    /// Drop any deferred selection focus naming one operation (refused
    /// select completion): arrival never proved, so the intent must never
    /// fire. Returns true when an intent was dropped.
    pub fn drop_selection_focus(&self, operation_id: Option<&str>) -> bool {
        crate::world_dispatch::drop_selection_focus_for_operation(&self.shared, operation_id)
    }

    /// Terminal feedback for the deferred selection focus whose select
    /// authority a discard route above revoked: take ownership of the
    /// still-unreleased intent (exactly once) and stage its superseded
    /// no-call in the Shared slot for the next engine drain.
    fn flush_discarded_selection_focus(&self, operation_id: &str) {
        crate::world_dispatch::take_unreleased_selection_focus(
            &self.shared,
            operation_id,
            "discarded-with-select",
            tiler_core::world_report::FocusNoCallReason::Superseded,
        );
    }

    /// Park one claimed select whose native effect never ran (guard
    /// block or owner preflight failure before the selector effect):
    /// frees the prepared slot and stores the exact descriptor
    /// (latest per output) outside the claim queue — no wake, no
    /// receipt row, no reread. The descriptor survives identical
    /// coherent republications (refresh rebinds/prunes it without
    /// waking) and is released only by [`Self::resume_parked_selects`]
    /// or dropped by [`Self::discard_select_pending`]. Callers release
    /// the drain (`release_select_after_drain`) on their own path as
    /// before. Returns false when the claim/permit pair is stale,
    /// discarded, or superseded (the caller then abandons/retires the
    /// completion); see
    /// [`crate::select_actuator::SelectActuator::park_claim`] for the
    /// structural acceptance rules, including creation-only issued
    /// completions.
    pub fn park_select_claim(
        &self,
        claim: ClaimedSelect,
        permit: &crate::select_actuator::SelectIssuePermit,
    ) -> bool {
        lock_shared(&self.shared)
            .select_actuator
            .park_claim(claim, permit)
    }

    /// Release fresh parked selects back to the claim-queue front (in
    /// park order; a newer same-output queued claim superseding a
    /// parked one still wins the drain scan silently). The host wakes
    /// only when at least one released claim is actionable right now
    /// (latest grant, unsealed, pins current, barrier clear is the
    /// scan's business); a released-but-not-yet-actionable claim
    /// (sealed/stale pins, grant revoked under a held View, dropped
    /// creation-only grant) wakes on the next coherent projection
    /// that rebinds it, through the ordinary refresh wake. Parking
    /// itself never wakes, so a guard-blocked park cannot spin a
    /// refresh cycle. Returns whether any parked claim was released.
    pub fn resume_parked_selects(&self) -> bool {
        let (released, wake) = lock_shared(&self.shared).resume_parked_selects();
        // An expired parked discard above revoked the deferred intent's
        // authority: retire it with its terminal no-call, once.
        crate::world_dispatch::retire_discarded_selection_focus(
            &self.shared,
            "discarded-with-select",
            tiler_core::world_report::FocusNoCallReason::Superseded,
        );
        if let Some(wake) = wake {
            wake.signal();
        }
        released
    }

    /// Mark queued selects held by the currently closed host guard.
    /// The timestamp survives a parked release or reprojection; this
    /// does not arm a wake or extend a prior deferral.
    #[cfg(any(target_os = "macos", test))]
    pub(crate) fn note_select_guard_closed(&self, now: Instant) {
        for claim in &mut lock_shared(&self.shared).select_pending {
            if !matches!(
                claim.action,
                crate::runtime_types::InputSemanticAction::WorkspaceSend { .. }
            ) {
                claim.select_guarded_since.get_or_insert(now);
            }
        }
    }

    /// Drop only the queued sends (never a claimed/inflight send, never
    /// a select): their barrier legs leave with no receipt and no wake
    /// — they never ran, and this path has no fresh pinned-window home
    /// for before-call evidence. Queued selects and parked selects
    /// stay untouched. Shared accounting with
    /// [`Self::discard_select_pending`]. Returns whether any queued
    /// send was dropped.
    pub fn discard_select_pending_sends(&self) -> bool {
        let mut guard = lock_shared(&self.shared);
        let send_ops = take_queued_send_ops(&mut guard);
        if send_ops.is_empty() {
            return false;
        }
        guard.select_actuator.send_discarded(&send_ops);
        if guard.select_pending.is_empty() {
            guard.select_claim_pending = false;
        }
        true
    }

    /// Drop all queued and parked product selects plus queued sends
    /// without dispatching (lock/session teardown): no `ViewAttempt`
    /// row and no wake — a dropped select's retained core
    /// View simply holds unproven until a later coherent reply settles
    /// or supersedes it, never reauthorized by identical publication.
    /// A deferred selection focus naming a dropped select is the
    /// exception: its authority is revoked here, so the taker seats
    /// one terminal superseded no-call for it (exactly once) and the
    /// seat requests one reread; a stopped engine drains nothing.
    /// Every authorization entry is removed and every unissued permit
    /// revoked (a prepared active slot too), so a cancelled in-flight
    /// completion landing after this call can neither issue nor
    /// repark; an already-issued active slot is undisturbed — its
    /// genuine terminal receipt still masks and still incorporates.
    /// Never touches a drain in progress (`select_busy`): a claimed
    /// descriptor is already out of the queue, and its completion
    /// path (park/abandon/retire) owns it. Returns whether anything
    /// (queued, parked, or authority) was dropped.
    pub fn discard_select_pending(&self) -> bool {
        let mut guard = lock_shared(&self.shared);
        if guard.select_busy {
            return false;
        }
        let had_queued = !guard.select_pending.is_empty();
        let send_ops = take_queued_send_ops(&mut guard);
        // One pending slot: remember only whether a popped claim named
        // the bound deferred intent.
        let pending_op = guard
            .selection_focus_pending
            .as_ref()
            .map(|pending| pending.operation_id.clone());
        let mut pending_discarded = false;
        while let Some(claim) = guard.select_pending.pop_back() {
            pending_discarded |= claim.operation_id.is_some()
                && claim.operation_id.as_deref() == pending_op.as_deref();
            guard.select_actuator.discard_claim(claim);
        }
        if !send_ops.is_empty() {
            guard.select_actuator.send_discarded(&send_ops);
        }
        let had_authority = guard.select_actuator.discard_pending_authority();
        guard.select_claim_pending = false;
        drop(guard);
        crate::world_dispatch::discard_selection_focus_if(
            &self.shared,
            "discarded-with-select",
            tiler_core::world_report::FocusNoCallReason::Superseded,
            |guard, pending| {
                !pending.owner_queued
                    && ((pending_discarded
                        && pending_op.as_deref() == Some(pending.operation_id.as_str()))
                        || guard
                            .select_actuator
                            .operation_is_discarded(&pending.operation_id))
            },
        );
        had_queued || had_authority
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeMap, VecDeque};
    use std::sync::Arc;
    use std::time::Instant;

    use crate::runtime::Shared;
    use crate::runtime_types::{InputSemanticAction, RuntimeConfig};
    use crate::world_sequencer::ObservationClock;

    struct StubAx;
    impl crate::runtime_backend::AxBackendFactory for StubAx {
        fn create(&self, _pid: u32) -> Result<Box<dyn crate::runtime_backend::AxBackend>, String> {
            Err("test stub creates nothing".to_owned())
        }
    }

    fn test_handle() -> RuntimeHandle {
        let shared = Arc::new(std::sync::Mutex::new(Shared {
            config: RuntimeConfig::default(),
            handles_live: 0,
            generation_counter: 0,
            log_counter: 0,
            start: Instant::now(),
            apps: BTreeMap::new(),
            clock: Arc::new(ObservationClock::new()),
            cursor_ack_seq: 0,
            midflight_hook: std::sync::Mutex::new(None),
            post_accept_hook: std::sync::Mutex::new(None),
            topology: None,
            display_inputs: None,
            select_wake: None,
            main_wake: None,
            topology_revision: 0,
            native_context: None,
            native_publication: None,
            creation_receipt_pending: false,
            native_cell: crate::runtime_shared::NativeContextCell::new(),
            select_pending: VecDeque::new(),
            select_busy: false,
            select_claim_pending: false,
            select_actuator: Default::default(),
            selection_focus_pending: None,
            discarded_focus_feedback: None,
            engine_inbox: None,
            arrival_captures: std::collections::BTreeMap::new(),
            selection_focus_floor_seq: 0,
            close_focus_current: None,
            focus_evidence: None,
            zombies: Vec::new(),
            engine_handle: None,
            input_handle: None,
            logger_handle: None,
            input_thread: None,
            terminal: None,
            admission_closed: false,
            stop_engine: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            stop_input: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            log_tx: None,
            diagnostics: crate::runtime_types::RuntimeDiagnostics::default(),
            log: VecDeque::new(),
            last_desired: Vec::new(),
            test_wake: None,
            test_seq: 0,
            last_geometry_key: None,
            last_presentation: crate::runtime::empty_world_presentation_v4(),
            last_pager_bindings: Vec::new(),
            last_workspace_desires: Vec::new(),
            last_detached_currents: Vec::new(),
            last_reply_revision: 0,
            last_reply_observation_seq: 0,
            last_occupancy_capture: None,
            indicator_capture_seq: 0,
            last_native_creations: Vec::new(),
            last_core_generation: String::new(),
            indicator_revision: 0,
            presentation_style: crate::active_border::PresentationStylePx::default(),
            gesture_settlement: None,
            gesture_settlement_seq: 0,
        }));
        RuntimeHandle {
            shared: Arc::clone(&shared),
            inbox: Arc::new(crate::runtime_thread::Inbox::new(16)),
            focus_queue: Arc::new(std::sync::Mutex::new(Vec::new())),
            ax_factory: Arc::new(StubAx),
            cursor_gate: Arc::new(crate::cursor_observer::CoreCursorGate::default()),
        }
    }

    /// Engine-publication shape: the store sets the slot and the wake under
    /// one lock, so a take and a claim never disagree about what is pending.
    /// Seeding the actuator grant mirrors production projection: only a
    /// coherence-proved reply's latest standalone View per output stands
    /// authorized, and only those claims drain.
    fn publish(handle: &RuntimeHandle, operation_id: &str) {
        publish_on(handle, operation_id, "macos-display-1");
    }

    fn publish_on(handle: &RuntimeHandle, operation_id: &str, output: &str) {
        let mut guard = lock_shared(&handle.shared);
        let mut claim = ClaimedSelect::tap(InputSemanticAction::WorkspaceSelect { index: 2 });
        claim.operation_id = Some(operation_id.to_owned());
        claim.select_target_output = Some(output.to_owned());
        guard
            .select_actuator
            .authorize_for_test(output, operation_id);
        guard.select_pending.push_back(claim);
        guard.select_claim_pending = true;
    }

    #[test]
    fn claim_wake_quiets_steady_state_and_spends_once() {
        // Steady state (no publication) wakes nothing: the gate stays shut
        // and the body runs only on the cadence backstop.
        let handle = test_handle();
        assert!(!handle.take_select_claim_pending());
        assert!(handle.claim_select_for_drain().is_none());
        assert!(!handle.take_select_claim_pending());
    }

    #[test]
    fn claim_between_check_and_drain_is_not_lost() {
        // The take consumes the wake while the slot stays the truth: a claim
        // stored before the take still drains after it (check-then-drain
        // loses nothing), and the claim take clears the wake so no spurious
        // extra body follows.
        let handle = test_handle();
        publish(&handle, "op-1");
        assert!(handle.take_select_claim_pending(), "publication wakes once");
        assert!(
            !handle.take_select_claim_pending(),
            "wake consumed at most once"
        );
        let claimed = handle
            .claim_select_for_drain()
            .expect("slot is truth: consumed wake loses no claim");
        assert_eq!(claimed.operation_id.as_deref(), Some("op-1"));
        assert!(
            !handle.take_select_claim_pending(),
            "claim take leaves no residual wake"
        );
        handle.release_select_after_drain();
        // A later publication re-arms (no stuck latch).
        publish(&handle, "op-2");
        assert!(handle.take_select_claim_pending());
    }

    #[test]
    fn release_rearm_pokes_installed_main_wake() {
        // Production completion publisher: releasing the claim after the
        // drain re-arms the sticky flag AND pokes the installed main wake
        // (flag-set then signal) when entries stay queued, so the next
        // drain runs on the completion event. An empty queue re-arms
        // nothing and pokes nothing. Deterministic: state only, no timing.
        let handle = test_handle();
        let signal = crate::ffi::MainWakeSignal::detached();
        lock_shared(&handle.shared).main_wake = Some(signal.clone());
        publish_on(&handle, "op-1", "macos-display-1");
        publish_on(&handle, "op-2", "macos-display-2");
        assert!(handle.take_select_claim_pending());
        handle
            .claim_select_for_drain()
            .expect("oldest claim drains first");
        let before = signal.generation();
        handle.release_select_after_drain();
        assert!(
            lock_shared(&handle.shared).select_claim_pending,
            "queued remainder re-arms the sticky flag"
        );
        assert_eq!(
            signal.generation(),
            before + 1,
            "re-arm pokes the installed wake exactly once"
        );
        handle
            .claim_select_for_drain()
            .expect("second claim drains next");
        let drained = signal.generation();
        handle.release_select_after_drain();
        assert!(
            !lock_shared(&handle.shared).select_claim_pending,
            "empty queue re-arms nothing"
        );
        assert_eq!(signal.generation(), drained, "empty release pokes nothing");
    }

    #[test]
    fn superseded_queued_select_drops_silent_latest_drains_and_discard_clears() {
        // Latest-per-output: two publications for one output queue in
        // order behind one coalesced wake, but only the latest grant
        // drains — the superseded claim drops silently (zero attempts,
        // no replay), never oldest-first actuation of a stale target.
        let handle = test_handle();
        publish(&handle, "op-1");
        publish(&handle, "op-2");
        assert!(
            handle.take_select_claim_pending(),
            "bursts coalesce into one wake"
        );
        assert!(!handle.take_select_claim_pending());
        let claimed = handle
            .claim_select_for_drain()
            .expect("latest grant drains");
        assert_eq!(claimed.operation_id.as_deref(), Some("op-2"));
        handle.release_select_after_drain();
        assert!(
            handle.claim_select_for_drain().is_none(),
            "superseded claim never replays"
        );
        assert!(
            lock_shared(&handle.shared).select_pending.is_empty(),
            "superseded claim left the queue silently"
        );
        // Discard drops every queued claim at once (multi-drop) and clears
        // the wake, so the pump never runs an early body for claims that
        // will never drain. A drain in progress is never touched.
        publish(&handle, "op-3");
        publish(&handle, "op-4");
        assert!(handle.discard_select_pending(), "queued claims dropped");
        assert!(
            !handle.take_select_claim_pending(),
            "drop clears the wake: no lost-wake gap, no spurious early body"
        );
        assert!(handle.claim_select_for_drain().is_none());
        assert!(!handle.discard_select_pending(), "empty drop stays quiet");
    }
    #[test]
    fn discard_queued_send_without_fresh_home_withholds_receipt_and_unblocks_select() {
        let handle = test_handle();
        {
            let mut guard = lock_shared(&handle.shared);
            let mut send = ClaimedSelect::tap(InputSemanticAction::WorkspaceSend {
                index: 2,
                follow: true,
            });
            send.operation_id = Some("send-1".to_owned());
            guard.select_pending.push_back(send);
            guard.select_actuator.send_stored();
        }

        assert!(handle.discard_select_pending());
        // The sentinel must be the first data job: discard must not invent
        // a member or follow-view attempt for a send that never drained.
        assert!(handle.inbox.try_send_data(EngineJob::Observation {
            pid: 9,
            generation: 1,
            seq: 1,
            windows: Vec::new(),
            focused_wid: None,
        }));
        assert!(matches!(
            handle
                .inbox
                .recv(&std::sync::atomic::AtomicBool::new(false)),
            Some(EngineJob::Observation { pid: 9, .. })
        ));
        publish(&handle, "op-2");
        let select = handle
            .claim_select_for_drain()
            .expect("discarded send leaves no barrier waiting for an ack");
        assert_eq!(select.operation_id.as_deref(), Some("op-2"));
    }

    #[test]
    fn independent_outputs_interleave_and_survive_sibling_supersession() {
        // Per-output grants are independent: output one's claim drains
        // oldest-first across outputs, and a newer grant for output two
        // supersedes only output two's queued claim.
        let handle = test_handle();
        publish_on(&handle, "op-a1", "macos-display-1");
        publish_on(&handle, "op-b1", "macos-display-2");
        let first = handle.claim_select_for_drain().expect("oldest drains");
        assert_eq!(first.operation_id.as_deref(), Some("op-a1"));
        handle.release_select_after_drain();
        publish_on(&handle, "op-b2", "macos-display-2");
        let second = handle.claim_select_for_drain().expect("latest of B drains");
        assert_eq!(second.operation_id.as_deref(), Some("op-b2"));
        handle.release_select_after_drain();
        assert!(handle.claim_select_for_drain().is_none());
        assert!(lock_shared(&handle.shared).select_pending.is_empty());
    }

    #[test]
    fn commandless_projection_holds_claim_until_reauthorized() {
        // A projection with no eligible row for the output revokes the
        // grant; the queued claim holds (no refusal, no loss) until a
        // later truthful reply re-authorizes the same operation.
        let handle = test_handle();
        publish(&handle, "op-1");
        {
            let mut guard = lock_shared(&handle.shared);
            guard.select_actuator.project_outputs(&[], 1, None);
        }
        assert!(
            handle.claim_select_for_drain().is_none(),
            "revoked grant never claims"
        );
        assert_eq!(
            lock_shared(&handle.shared).select_pending.len(),
            1,
            "claim held, not dropped or refused, awaiting truth"
        );
        let mut claim = ClaimedSelect::tap(InputSemanticAction::WorkspaceSelect { index: 2 });
        claim.operation_id = Some("op-1".to_owned());
        claim.select_target_output = Some("macos-display-1".to_owned());
        assert!(
            handle.select_issue_permit(&claim).is_none(),
            "no permit under a revoked grant"
        );
        lock_shared(&handle.shared)
            .select_actuator
            .authorize_for_test("macos-display-1", "op-1");
        let claimed = handle
            .claim_select_for_drain()
            .expect("re-authorized claim drains");
        assert_eq!(claimed.operation_id.as_deref(), Some("op-1"));
        handle.release_select_after_drain();
    }

    #[test]
    fn send_barrier_claims_send_first_and_blocks_select_until_ack() {
        // Binding v4 shared FIFO: a queued send anywhere in the queue
        // barriers standalone issuance and claims oldest-send-first,
        // skipping the waiting select; inflight then
        // terminal-unincorporated keep blocking until the receipt ack.
        let handle = test_handle();
        publish(&handle, "op-1");
        {
            let mut guard = lock_shared(&handle.shared);
            let mut send = ClaimedSelect::tap(InputSemanticAction::WorkspaceSend {
                index: 2,
                follow: true,
            });
            send.operation_id = Some("send-1".to_owned());
            guard.select_pending.push_back(send);
            guard.select_actuator.send_stored();
        }
        let mut select_claim =
            ClaimedSelect::tap(InputSemanticAction::WorkspaceSelect { index: 2 });
        select_claim.operation_id = Some("op-1".to_owned());
        select_claim.select_target_output = Some("macos-display-1".to_owned());
        assert!(
            handle.select_issue_permit(&select_claim).is_none(),
            "queued send barriers the permit (binding v4)"
        );
        let first = handle
            .claim_select_for_drain()
            .expect("send claims first, skipping select");
        assert_eq!(first.operation_id.as_deref(), Some("send-1"));
        handle.release_select_after_drain();
        assert!(
            handle.claim_select_for_drain().is_none(),
            "inflight send still barriers"
        );
        assert!(
            handle.select_issue_permit(&select_claim).is_none(),
            "inflight send barriers the permit"
        );
        handle.report_send_outcome(
            "send-1",
            Some("macos-display-1"),
            FrameSetter::Accepted,
            None,
            None,
            None,
            None,
            None,
            None,
        );
        assert!(
            handle.claim_select_for_drain().is_none(),
            "terminal-unincorporated send still barriers"
        );
        assert!(
            handle.select_issue_permit(&select_claim).is_none(),
            "terminal send barriers the permit"
        );
        lock_shared(&handle.shared)
            .select_actuator
            .acknowledge_send("send-1");
        // Production acks inside coherent consume, after the refresh
        // reprojection rebinds pins invalidated by the send outcome:
        // simulate that reprojection before claiming.
        {
            let mut guard = lock_shared(&handle.shared);
            let watermark = guard.clock.get();
            guard.select_actuator.project_outputs(
                &[(
                    tiler_core::directional::OutputId("macos-display-1".to_owned()),
                    "op-1".to_owned(),
                    String::new(),
                    None,
                )],
                watermark,
                None,
            );
        }
        let second = handle
            .claim_select_for_drain()
            .expect("acked barrier + rebind releases the select");
        assert_eq!(second.operation_id.as_deref(), Some("op-1"));
        assert!(
            handle.select_issue_permit(&second).is_some(),
            "acked barrier releases the permit"
        );
        handle.release_select_after_drain();
    }

    #[test]
    fn prepared_mark_fenced_by_queued_send_sealed_release_then_rebind() {
        // Binding v4 end-to-end deferral: an already-prepared permit's
        // mark fences false behind a queued send; the slot frees sealed
        // (grant kept, descriptor requeued), the send claims ahead, and
        // only a coherent reprojection unsealing the pins lets the same
        // grant mark.
        let handle = test_handle();
        publish(&handle, "op-1");
        let claimed = handle.claim_select_for_drain().expect("select claims");
        let permit = handle
            .select_issue_permit(&claimed)
            .expect("prepared permit");
        {
            let mut guard = lock_shared(&handle.shared);
            let mut send = ClaimedSelect::tap(InputSemanticAction::WorkspaceSend {
                index: 2,
                follow: true,
            });
            send.operation_id = Some("send-1".to_owned());
            guard.select_pending.push_back(send);
            guard.select_actuator.send_stored();
        }
        assert!(
            !permit.mark_issued(),
            "queued send revokes the prepared mark (deferral, not refusal)"
        );
        assert!(permit.authorized(), "grant still latest, merely fenced");
        assert!(handle.release_select_slot_sealed(&permit));
        handle.release_select_after_drain();
        assert!(
            handle.requeue_select_claim(claimed.clone()),
            "still-latest descriptor requeues"
        );
        let send = handle
            .claim_select_for_drain()
            .expect("send claims ahead of the deferred select");
        assert_eq!(send.operation_id.as_deref(), Some("send-1"));
        handle.release_select_after_drain();
        handle.report_send_outcome(
            "send-1",
            Some("macos-display-1"),
            FrameSetter::Accepted,
            None,
            None,
            None,
            None,
            None,
            None,
        );
        assert!(
            handle.claim_select_for_drain().is_none(),
            "terminal send still barriers"
        );
        lock_shared(&handle.shared)
            .select_actuator
            .acknowledge_send("send-1");
        // The send outcome invalidated input pins: the sealed+stale
        // grant skips the scan (anti-spin) until coherent reprojection,
        // exactly as production consume orders refresh before ack.
        assert!(
            handle.claim_select_for_drain().is_none(),
            "sealed+stale grant skips after ack until rebind"
        );
        assert!(handle.has_actuator_reconciliation_pending());
        let permit2 = handle
            .select_issue_permit(&claimed)
            .expect("same grant re-prepares for the held descriptor");
        assert!(
            !permit2.mark_issued(),
            "sealed until coherent rebind: pins alone do not unseal"
        );
        {
            let mut guard = lock_shared(&handle.shared);
            let watermark = guard.clock.get();
            guard.select_actuator.project_outputs(
                &[(
                    tiler_core::directional::OutputId("macos-display-1".to_owned()),
                    "op-1".to_owned(),
                    String::new(),
                    None,
                )],
                watermark,
                None,
            );
        }
        assert!(permit2.mark_issued(), "rebound grant marks");
    }

    #[test]
    fn sealed_or_stale_grant_claim_skips_until_rebind_and_counts_pending() {
        // Anti-spin: a sealed (then pin-stale) authorized grant is
        // skipped by the scan, retained intact, and visible to the
        // recovery gate until a coherent reprojection rebinds it.
        let handle = test_handle();
        publish(&handle, "op-1");
        assert!(!handle.has_actuator_reconciliation_pending());
        lock_shared(&handle.shared)
            .select_actuator
            .seal_outstanding();
        assert!(
            handle.claim_select_for_drain().is_none(),
            "sealed grant never claims (no retry spin)"
        );
        assert_eq!(lock_shared(&handle.shared).select_pending.len(), 1);
        assert!(
            handle.has_actuator_reconciliation_pending(),
            "sealed latest descriptor reads as owed reconciliation"
        );
        // Coherent reprojection rebinds (unseals + fresh pins).
        {
            let mut guard = lock_shared(&handle.shared);
            let watermark = guard.clock.get();
            guard.select_actuator.project_outputs(
                &[(
                    tiler_core::directional::OutputId("macos-display-1".to_owned()),
                    "op-1".to_owned(),
                    String::new(),
                    None,
                )],
                watermark,
                None,
            );
        }
        assert!(!handle.has_actuator_reconciliation_pending());
        // Pin-stale after an invalidating input: same skip + owed read.
        invalidate_clock(&handle.shared);
        assert!(
            handle.claim_select_for_drain().is_none(),
            "pin-stale grant never claims"
        );
        assert!(handle.has_actuator_reconciliation_pending());
        {
            let mut guard = lock_shared(&handle.shared);
            let watermark = guard.clock.get();
            guard.select_actuator.project_outputs(
                &[(
                    tiler_core::directional::OutputId("macos-display-1".to_owned()),
                    "op-1".to_owned(),
                    String::new(),
                    None,
                )],
                watermark,
                None,
            );
        }
        let claimed = handle
            .claim_select_for_drain()
            .expect("rebound grant drains");
        assert_eq!(claimed.operation_id.as_deref(), Some("op-1"));
        handle.release_select_after_drain();
    }

    #[test]
    fn queued_claim_waits_behind_busy_drain_and_releases_in_order() {
        // While a drain holds the front claim, a queued claim waits (never
        // lost, never overlapping): the concurrent claim returns None, the
        // queued remainder keeps the wake armed, and release dequeues it
        // next in order.
        let handle = test_handle();
        publish(&handle, "op-1");
        assert!(handle.take_select_claim_pending());
        let first = handle.claim_select_for_drain().expect("front drains");
        assert_eq!(first.operation_id.as_deref(), Some("op-1"));
        assert!(handle.claim_select_for_drain().is_none(), "busy serializes");
        publish(&handle, "op-2");
        assert!(handle.claim_select_for_drain().is_none(), "still busy");
        assert!(
            handle.take_select_claim_pending(),
            "queued remainder keeps the wake armed behind the drain"
        );
        handle.release_select_after_drain();
        let second = handle
            .claim_select_for_drain()
            .expect("queued claim drains after release");
        assert_eq!(second.operation_id.as_deref(), Some("op-2"));
        handle.release_select_after_drain();
        assert!(handle.claim_select_for_drain().is_none());
    }

    #[test]
    fn park_yields_no_row_or_wake_and_resume_dispatches_latest_once() {
        // Guard block: park stores the descriptor with no staged row,
        // no pending wake, and no main-wake poke; the parked permit
        // cannot mark. The explicit host-edge resume requeues it,
        // wakes once (pins still current), and it drains exactly once.
        let handle = test_handle();
        let signal = crate::ffi::MainWakeSignal::detached();
        lock_shared(&handle.shared).main_wake = Some(signal.clone());
        publish(&handle, "op-1");
        assert!(handle.take_select_claim_pending());
        let claimed = handle.claim_select_for_drain().expect("select claims");
        let permit = handle
            .select_issue_permit(&claimed)
            .expect("prepared permit");
        let pokes = signal.generation();
        assert!(handle.park_select_claim(claimed.clone(), &permit));
        handle.release_select_after_drain();
        assert_eq!(signal.generation(), pokes, "park pokes no wake");
        assert!(
            !handle.take_select_claim_pending(),
            "park arms no claim wake"
        );
        assert!(
            handle.claim_select_for_drain().is_none(),
            "parked descriptor is outside the drain queue"
        );
        assert!(!permit.mark_issued(), "parked permit cannot mark");
        assert!(
            handle.resume_parked_selects(),
            "host-edge resume releases the parked claim"
        );
        assert_eq!(
            signal.generation(),
            pokes + 1,
            "actionable resume pokes the main wake exactly once"
        );
        assert!(handle.take_select_claim_pending());
        let resumed = handle
            .claim_select_for_drain()
            .expect("resumed claim drains");
        assert_eq!(resumed.operation_id.as_deref(), Some("op-1"));
        handle.release_select_after_drain();
        assert!(
            handle.claim_select_for_drain().is_none(),
            "resumed claim dispatches latest once, never replayed"
        );
        assert!(!handle.resume_parked_selects(), "nothing left parked");
        // No synthetic row was staged at park or resume: the sentinel
        // observation is the first data job in the lane.
        assert!(handle.inbox.try_send_data(EngineJob::Observation {
            pid: 9,
            generation: 1,
            seq: 1,
            windows: Vec::new(),
            focused_wid: None,
        }));
        assert!(matches!(
            handle
                .inbox
                .recv(&std::sync::atomic::AtomicBool::new(false)),
            Some(EngineJob::Observation { pid: 9, .. })
        ));
    }

    #[test]
    fn same_op_reprojection_does_not_rearm_parked_until_resume() {
        // A same-operation coherent reprojection (the projection a
        // same-op reply performs) refreshes pins but never wakes a
        // parked descriptor: only the explicit resume releases it.
        let handle = test_handle();
        let signal = crate::ffi::MainWakeSignal::detached();
        lock_shared(&handle.shared).main_wake = Some(signal.clone());
        publish(&handle, "op-1");
        assert!(handle.take_select_claim_pending());
        let claimed = handle.claim_select_for_drain().expect("select claims");
        let permit = handle
            .select_issue_permit(&claimed)
            .expect("prepared permit");
        assert!(handle.park_select_claim(claimed, &permit));
        handle.release_select_after_drain();
        let pokes = signal.generation();
        {
            let mut guard = lock_shared(&handle.shared);
            let watermark = guard.clock.get();
            guard.select_actuator.project_outputs(
                &[(
                    tiler_core::directional::OutputId("macos-display-1".to_owned()),
                    "op-1".to_owned(),
                    String::new(),
                    None,
                )],
                watermark,
                None,
            );
        }
        assert_eq!(
            signal.generation(),
            pokes,
            "same-op reprojection pokes nothing for a parked claim"
        );
        assert!(!handle.take_select_claim_pending());
        assert!(
            handle.claim_select_for_drain().is_none(),
            "still parked after reprojection"
        );
        assert!(handle.resume_parked_selects());
        let resumed = handle
            .claim_select_for_drain()
            .expect("resume after rebind drains");
        assert_eq!(resumed.operation_id.as_deref(), Some("op-1"));
        handle.release_select_after_drain();
    }

    #[test]
    fn discard_prevents_parked_and_inflight_replay() {
        // A lock boundary fences parked work and an already-submitted
        // prepared permit. A coherent same-op reply cannot reauthorize
        // either, but a newer select on the same output still drains.
        let handle = test_handle();
        publish(&handle, "op-1");
        assert!(handle.take_select_claim_pending());
        let claimed = handle.claim_select_for_drain().expect("select claims");
        let permit = handle
            .select_issue_permit(&claimed)
            .expect("prepared permit");
        assert!(handle.park_select_claim(claimed, &permit));
        handle.release_select_after_drain();
        assert!(handle.discard_select_pending(), "parked claim dropped");
        assert!(!handle.resume_parked_selects(), "nothing resurrects");
        assert!(handle.claim_select_for_drain().is_none());
        let output = tiler_core::directional::OutputId("macos-display-1".to_owned());
        {
            let mut guard = lock_shared(&handle.shared);
            guard.select_actuator.project_outputs(
                &[(
                    output.clone(),
                    "op-1".to_owned(),
                    "ws-2".to_owned(),
                    Some(1),
                )],
                0,
                None,
            );
            assert!(
                guard
                    .select_actuator
                    .authorized_for("op-1", &output.0)
                    .is_none()
            );
        }

        publish(&handle, "op-2");
        let inflight = handle.claim_select_for_drain().expect("second claims");
        let inflight_permit = handle
            .select_issue_permit(&inflight)
            .expect("in-flight prepared permit");
        handle.release_select_after_drain();
        assert!(
            handle.discard_select_pending(),
            "lock discard drops the prepared authority"
        );
        assert!(
            !handle.park_select_claim(inflight.clone(), &inflight_permit),
            "cancelled in-flight completion cannot repark after discard"
        );
        assert!(
            !inflight_permit.mark_issued(),
            "discarded prepared permit can never issue"
        );
        assert!(handle.claim_select_for_drain().is_none());
        for operation in ["op-2", "op-3"] {
            let mut guard = lock_shared(&handle.shared);
            guard.select_actuator.project_outputs(
                &[(
                    output.clone(),
                    operation.to_owned(),
                    "ws-2".to_owned(),
                    None,
                )],
                0,
                None,
            );
            if operation == "op-2" {
                assert!(
                    guard
                        .select_actuator
                        .authorized_for(operation, &output.0)
                        .is_none()
                );
            }
            let mut claim = inflight.clone();
            claim.operation_id = Some(operation.to_owned());
            guard.select_pending.push_back(claim);
            drop(guard);
            let drained = handle.claim_select_for_drain();
            if operation == "op-2" {
                assert!(
                    drained.is_none(),
                    "a republished discarded View cannot actuate"
                );
            } else {
                assert_eq!(drained.unwrap().operation_id.as_deref(), Some(operation));
                handle.release_select_after_drain();
            }
        }
    }

    #[test]
    fn long_guard_expires_parked_and_queued_selects_without_a_wake() {
        for parked in [false, true] {
            let handle = test_handle();
            let signal = crate::ffi::MainWakeSignal::detached();
            lock_shared(&handle.shared).main_wake = Some(signal.clone());
            publish(&handle, "op-1");
            assert!(handle.take_select_claim_pending());
            let started = Instant::now() - SELECT_GUARD_MAX_AGE;
            if parked {
                let mut claim = handle.claim_select_for_drain().expect("initial select");
                // The guard failed once the owner had prepared the claim.
                claim.select_guarded_since = Some(started);
                let permit = handle.select_issue_permit(&claim).expect("prepared permit");
                assert!(handle.park_select_claim(claim, &permit));
                handle.release_select_after_drain();
            } else {
                handle.note_select_guard_closed(started);
                // A later guard sample must not extend the original intent.
                handle.note_select_guard_closed(Instant::now());
            }
            if parked {
                // The expired parked discard also revokes the bound
                // deferred intent's authority: resume retires it with
                // its terminal row seated, exactly once.
                lock_shared(&handle.shared).selection_focus_pending =
                    Some(crate::runtime_shared::DeferredSelectionFocus {
                        operation_id: "op-1".to_owned(),
                        command_seq: 1,
                        focus_id: "focus-1".to_owned(),
                        issued_revision: 1,
                        adapter_incarnation: "adapter-1".to_owned(),
                        core_generation: "gen-1".to_owned(),
                        window: tiler_core::directional::WindowId("4242_7".to_owned()),
                        output: tiler_core::directional::OutputId("macos-display-1".to_owned()),
                        workspace: "ws-a".to_owned(),
                        after_shown: tiler_core::world_report::AfterShown {
                            op: "op-1".to_owned(),
                            obs: 1,
                            members: Vec::new(),
                            views: Vec::new(),
                            selected: Vec::new(),
                            departing: Vec::new(),
                        },
                        route: crate::focus_route::FocusRoute::Slps,
                        expected_sid: 1,
                        app_generation: Some(1),
                        prior_focus: Some("4242_7".to_owned()),
                        prior_frontmost: Some(4242),
                        proven_stamp: None,
                        owner_queued: false,
                    });
            }

            let generation = signal.generation();
            assert!(!handle.resume_parked_selects());
            if parked {
                let guard = lock_shared(&handle.shared);
                assert!(
                    guard.selection_focus_pending.is_none(),
                    "expired park resume takes the bound intent"
                );
                assert_eq!(
                    guard
                        .discarded_focus_feedback
                        .as_ref()
                        .expect("terminal row seated")
                        .0
                        .focus_id,
                    "focus-1"
                );
                drop(guard);
            }
            assert!(handle.claim_select_for_drain().is_none());
            assert_eq!(signal.generation(), generation);
            assert!(!handle.take_select_claim_pending());
            let guard = lock_shared(&handle.shared);
            assert!(
                guard
                    .select_actuator
                    .authorized_for("op-1", "macos-display-1")
                    .is_none()
            );
            assert!(guard.select_actuator.terminal_view_receipt().is_none());
        }
    }

    #[test]
    fn discard_sends_drops_only_queued_sends() {
        // Secure-Input/topology-guard cleanup: queued sends leave the
        // barrier with no receipt, while the queued select stays and
        // drains once the barrier clears.
        let handle = test_handle();
        publish(&handle, "op-1");
        {
            let mut guard = lock_shared(&handle.shared);
            let mut send = ClaimedSelect::tap(InputSemanticAction::WorkspaceSend {
                index: 2,
                follow: true,
            });
            send.operation_id = Some("send-1".to_owned());
            guard.select_pending.push_back(send);
            guard.select_actuator.send_stored();
        }
        assert!(handle.discard_select_pending_sends());
        assert!(
            !handle.discard_select_pending_sends(),
            "no queued send left to drop"
        );
        let claimed = handle
            .claim_select_for_drain()
            .expect("queued select untouched and unblocked");
        assert_eq!(claimed.operation_id.as_deref(), Some("op-1"));
        handle.release_select_after_drain();
    }

    #[test]
    fn issued_slot_survives_discard_masking_until_carried_receipt() {
        // Issued-at-sleep regression: lock discard removes queued
        // work and every authorization entry (so even a creation-only
        // park from the issued permit now refuses), but the issued
        // slot itself is undisturbed — it keeps masking its output
        // until the genuine matching receipt rides a publication
        // begun after its acquisition, and still accepts that row.
        let handle = test_handle();
        publish(&handle, "op-1");
        let claimed = handle.claim_select_for_drain().expect("select claims");
        let permit = handle
            .select_issue_permit(&claimed)
            .expect("prepared permit");
        assert!(permit.mark_issued(), "selector effect linearized");
        handle.release_select_after_drain();
        publish_on(&handle, "op-2", "macos-display-2");
        assert!(handle.discard_select_pending(), "queued work dropped");
        assert!(
            !handle.park_select_claim(claimed.clone(), &permit),
            "discard removed the issued grant entry: no creation-only park"
        );
        let row = tiler_core::world_report::ViewAttempt {
            operation_id: "op-1".to_owned(),
            target_output: tiler_core::directional::OutputId("macos-display-1".to_owned()),
            target_workspace: "ws-2".to_owned(),
            disposition: tiler_core::world_report::FrameSetter::Accepted,
            pre: None,
            post: None,
            baseline: None,
            attempt_ms: 0,
            post_member: None,
        };
        {
            let mut guard = lock_shared(&handle.shared);
            guard
                .select_actuator
                .stage_terminal_view_receipt(row.clone());
            let actuator = &guard.select_actuator;
            let masked = tiler_core::directional::OutputId("macos-display-1".to_owned());
            assert_eq!(
                actuator.masked_select_output(None, None),
                Some(&masked),
                "issued slot still masks after discard"
            );
            assert_eq!(
                actuator.masked_select_output(
                    Some(crate::runtime_types::NativePublication::begun_at(0)),
                    Some(&row),
                ),
                Some(&masked),
                "carrying a stale-begun publication still masks"
            );
            assert_eq!(
                actuator.masked_select_output(
                    Some(crate::runtime_types::NativePublication::begun_at(u64::MAX)),
                    Some(&tiler_core::world_report::ViewAttempt {
                        operation_id: "op-other".to_owned(),
                        ..row.clone()
                    }),
                ),
                Some(&masked),
                "omitting the genuine row still masks"
            );
            assert!(
                actuator
                    .masked_select_output(
                        Some(crate::runtime_types::NativePublication::begun_at(u64::MAX)),
                        Some(&row),
                    )
                    .is_none(),
                "genuine row carried by a later publication unmasks"
            );
        }
        let mut guard = lock_shared(&handle.shared);
        guard.select_actuator.acknowledge_select(&row);
        assert!(
            guard
                .select_actuator
                .masked_select_output(None, None)
                .is_none()
        );
        assert!(guard.select_actuator.terminal_view_receipt().is_none());
    }

    #[test]
    fn creation_attempt_arms_hint_on_enqueue() {
        // The hint is armed on admission, so the controller keeps
        // conditional recovery for this engine-only creation (no local
        // owner pending twin) while the job sits queued, presentations
        // off included.
        let handle = test_handle();
        assert!(!handle.has_creation_receipt_pending());
        handle.report_creation_attempt(
            "op-1",
            "ws-2",
            "macos-display-1",
            FrameSetter::Accepted,
            &[317],
            &[317, 999],
            Some(999),
            1,
            CreationWitness::acquired_now(),
        );
        assert!(
            handle.has_creation_receipt_pending(),
            "admission of the queued creation arms the shared hint"
        );
    }
}
