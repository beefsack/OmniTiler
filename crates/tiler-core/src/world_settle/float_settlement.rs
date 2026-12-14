use crate::world_transaction::WorldTransaction;

use crate::world_engine::RetainedFloat;

impl WorldTransaction<'_> {
    /// Settle outstanding explicit float-placement targets against
    /// operation-correlated raw frame attempts plus the staged observation.
    /// The adapter reports mechanical write facts only (setter disposition,
    /// immediate pre-write and post-write frames, DPI pair); the core owns
    /// every verdict here. Correlation is exact: an attempt settles a float
    /// only when operation id, window, and target all match the retained
    /// target. Window/geometry-only matches never count.
    ///
    /// Evidence stages BEFORE any readability or authority hold: a gapped
    /// report (incomplete inventory, gesture barrier, minimized or
    /// unreadable fact) never erases knowledge the shared consumed-frames
    /// watermark forgets after acknowledgement. The latest fresh attempt
    /// rides under the operation as [`RetainedFloat::pending`] until
    /// settlement, close, replacement, or reset, and reconciles against
    /// later readable complete observations with no replay from either
    /// side (a spent operation is never re-dispatched or reissued).
    ///
    /// - Confirmation needs the staged observation at the target (native
    ///   truth, never setter success). A correlated readback at the target
    ///   corroborates, but the observation decides.
    /// - Explicit refusal needs a readable preimage that survived the
    ///   refused setter unchanged (readback equals prewrite, both readable,
    ///   prewrite differs from the target, staged fact still names the
    ///   preimage). Refusal evidence received during a gap is preserved
    ///   and reconciles once a readable preimage arrives after the
    ///   acknowledgement, instead of degrading into a permanent ambiguous
    ///   hold.
    /// - Anything else fresh and correlated latches no-reactuation
    ///   ambiguity under the operation identity: accepted clamp/mismatch,
    ///   throw, unreadable proof, and DPI-invalidated writes all hold
    ///   without re-actuation. A DPI transition never confirms and never
    ///   retries; it holds exactly like any other ambiguous write, and a
    ///   fresh transition additionally suspends same-report confirmation
    ///   until the next stable observation.
    /// - With no fresh correlated evidence the observation still decides,
    ///   but only on truthful readable complete data: at-target confirms,
    ///   an ambiguous latch holds (an accepted clamp never masquerades as
    ///   external supersession), and a frame matching neither the
    ///   command-time source nor the target proves newer native input unless
    ///   it matches the latest accepted, clocked, DPI-stable native write.
    ///   That older issued world's echo holds; unrelated input drops the
    ///   stale target without a fight.
    /// - Explicit closes always settle, even across gaps; absent facts hold
    ///   across the gap (never an inferred close). Incomplete inventory and
    ///   gesture barriers hold every flight without settling.
    /// - Every terminal verdict above (confirmation, proven refusal,
    ///   external supersession, close) emits one `operation_settled` event
    ///   with the original op/window/outcome; holds emit nothing.
    pub(crate) fn settle_floats(&mut self) {
        use crate::world_attempts::{
            AttemptDisposition, PropertyAttempt, RetentionPolicy, frame_evidence_matches,
            frame_watermark_stale, retain_candidate,
        };
        use crate::world_frames::dpi_basis_changed;
        use crate::world_report::OperationOutcome;
        let mut keep: Vec<RetainedFloat> = Vec::new();
        for mut retained in std::mem::take(&mut self.world.settlement.retained_floats) {
            if self.world.staged.closes.contains(&retained.window) {
                self.emit_operation(
                    retained.operation_id.clone(),
                    retained.window.clone(),
                    OperationOutcome::FloatAbandoned,
                    Some("closed"),
                );
                continue;
            }
            // Stage exact-correlated evidence first: a gap hold below must
            // never erase what the shared consumed watermark will forget.
            // At most one attempt per window rides a report, so the latest
            // fresh evidence simply replaces the retained copy. A DPI
            // transition on fresh evidence suspends same-report verdicts
            // (the write straddles coordinate bases); the evidence still
            // latches below and reconciles from later stable observations.
            let mut fresh_evidence = false;
            let mut fresh_dpi_flip = false;
            for attempt in self
                .world
                .staged
                .observation
                .property_attempts
                .iter()
                .filter(|attempt| {
                    attempt.as_frame().is_some_and(|evidence| {
                        frame_evidence_matches(
                            evidence,
                            &retained.window,
                            &retained.target,
                            Some(retained.operation_id.as_str()),
                        )
                    })
                })
            {
                let evidence = attempt.as_frame().expect("filtered frame attempt");
                if frame_watermark_stale(&self.world.settlement.consumed_frames, evidence) {
                    continue;
                }
                if dpi_basis_changed(evidence.dpi_before, evidence.dpi_after) {
                    fresh_dpi_flip = true;
                }
                // Clone only the actually retained exact-correlated row; the
                // shared primitive preserves report order (last fresh row
                // wins) and never stages a forged or replayed attempt.
                retain_candidate(
                    attempt,
                    &mut retained.pending,
                    RetentionPolicy::ReplacePending,
                );
                fresh_evidence = true;
            }
            // Safety exclusions hold: pending placement work must not
            // write an excluded window. (Held rows carry no facts, so the
            // readable gate below already holds them.)
            if self.is_excluded_window(&retained.window) {
                keep.push(retained);
                continue;
            }
            // Every verdict below except close needs truthful readable
            // complete data: complete inventory, no gesture barrier, and a
            // non-minimized readable fact. Anything less holds with the
            // captured receipt, which spends the operation even while held.
            let readable = self.world.staged.observation.inventory_complete
                && !self.world.staged.gesture_barrier
                && self
                    .world
                    .staged
                    .facts
                    .get(&retained.window)
                    .is_some_and(|fact| fact.minimized != Some(true) && fact.rect.is_some());
            let Some(current) = readable
                .then(|| {
                    self.world
                        .staged
                        .facts
                        .get(&retained.window)
                        .and_then(|fact| fact.rect)
                })
                .flatten()
            else {
                keep.push(retained);
                continue;
            };
            if current == retained.target && !fresh_dpi_flip {
                // Confirmed by native observation. A DPI transition on
                // this report's fresh evidence suspends the verdict: the
                // write straddles coordinate bases, so confirmation waits
                // for the next stable observation. Only a readable observed
                // target proves success, never the setter alone.
                self.emit_operation(
                    retained.operation_id.clone(),
                    retained.window.clone(),
                    OperationOutcome::FloatFrameProven,
                    None,
                );
                continue;
            }
            if let Some(pending) = retained
                .pending
                .as_ref()
                .and_then(PropertyAttempt::as_frame)
                && !dpi_basis_changed(pending.dpi_before, pending.dpi_after)
                && pending.disposition == AttemptDisposition::Refused
                && let (Some(pre), Some(readback)) = (pending.purpose.prewrite(), pending.readback)
                && pre != retained.target
                && readback == pre
                && current == pre
            {
                // Proven refusal reconciled against readable evidence: the
                // retained refusal preimage survived unchanged, possibly
                // across the acknowledgement gap, on a stable DPI basis.
                // No replay is involved; the stale target simply drops.
                self.emit_operation(
                    retained.operation_id.clone(),
                    retained.window.clone(),
                    OperationOutcome::FloatRefusedProven,
                    None,
                );
                continue;
            }
            if fresh_evidence {
                // Do not read a fresh clamp, throw, or DPI transition as
                // external input on the very report that consumed the write.
                // The retained receipt already prevents re-actuation.
                keep.push(retained);
                continue;
            }
            // An already-issued older world can land after this target was
            // retained. Its latest mechanical attempt is self-echo evidence,
            // not a float completion or permission to repeat either write.
            let fresh_frame = self
                .world
                .staged
                .observation
                .property_attempts
                .iter()
                .filter_map(PropertyAttempt::as_frame)
                .find(|evidence| {
                    evidence.window == retained.window
                        && !frame_watermark_stale(&self.world.settlement.consumed_frames, evidence)
                });
            let echo_target = match fresh_frame {
                Some(evidence) => crate::world_attempts::is_qualifying_timed_echo(evidence)
                    .then_some(evidence.target),
                None => self
                    .world
                    .settlement
                    .consumed_frames
                    .get(&retained.window)
                    .and_then(|watermark| watermark.timed_echo),
            };
            let pending_readback = retained
                .pending
                .as_ref()
                .and_then(PropertyAttempt::as_frame)
                .and_then(|attempt| attempt.readback);
            if retained.source.is_some_and(|source| current != source)
                && echo_target != Some(current)
                && pending_readback != Some(current)
            {
                // Neither command preimage nor a known write echo explains
                // the new frame. Adopt the external move without replay.
                self.emit_operation(
                    retained.operation_id.clone(),
                    retained.window.clone(),
                    OperationOutcome::FloatAbandoned,
                    Some("external"),
                );
            } else {
                keep.push(retained);
            }
        }
        self.world.settlement.retained_floats = keep;
    }
}
