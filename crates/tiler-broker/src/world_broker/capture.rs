//! Strict v4 capture dispatch, binding, replay, and projection preparation.
//!
//! A syntactically invalid capture rejects without touching the engine or
//! the queue. A valid capture snapshots the parked FIFO plus inline batch,
//! stamps the broker namespace, decodes through the strict codec, gates raw
//! attempt stamps against the dispatch clock, and finishes one
//! capture/run/publication. Rejections bind and replay for their source but
//! never touch the presentation cache.

use std::collections::VecDeque;

use serde_json::Map;

use tiler_log::{Event, Field, FieldKey, Level};
use tiler_protocol::world_protocol::{
    WORLD_MAX_REPLY_BYTES, WORLD_MAX_REQUEST_BYTES, WorldOutcome,
    decode_report_v4_map_with_context, encode_error,
};
#[cfg(test)]
use tiler_protocol::world_reply_write::write_cached_projection_v4;
use tiler_protocol::world_reply_write::{
    BrokerGestureAssoc, BrokerInlineResult, BrokerReplyBind, CachedProjectionV4,
    write_bound_reply_v4, write_bound_reply_v4_prevalidated,
    write_cached_projection_v4_prevalidated,
};

use super::WorldBroker;
use super::diagnostics::DiagnosticsInput;
use super::state::{
    BROKER_VERSION, BrokerError, BrokerPresentationMeta, QueuedCommand, is_canonical_u64,
};
use super::summary::{
    BrokerCall, BrokerCallSummary, BrokerOutcome, BrokerReason, BrokerRoute, BrokerSignalKind,
};
use super::wire::{
    ParsedCapture, bind_response, compact_json_exceeds_limit, decode_inline_commands, json_string,
    map_protocol_reply_error, parse_capture_envelope,
};

/// Outcome of one fresh capture dispatch: either an unbound core reply for
/// the caller to strip, project, bind, and remember, or an already-shaped
/// core rejection for the caller to bind and remember without touching the
/// presentation cache.
pub(super) struct PreparedCapture {
    bound: String,
    projection: CachedProjectionV4,
    preview_assoc_is_some: bool,
    has_preview_geometry: bool,
    suspended: bool,
    preview_id: Option<u64>,
}

/// Checked contiguous internal command sequence range staged for one
/// capture-local inline batch. The broker prechecks the range before
/// dispatch and commits it only when a ready transition is adopted, so
/// refusals and bootstraps leave the sequence namespace untouched.
#[derive(Clone, Copy)]
struct InlineSeqRange {
    first: u64,
    count: u64,
}

impl InlineSeqRange {
    #[cfg(test)]
    const EMPTY: Self = Self { first: 0, count: 0 };

    fn end(self) -> u64 {
        self.first + self.count
    }
}

impl WorldBroker {
    /// Bounded in-band rejection for a parsed capture: binds the source,
    /// watermark, and clock, and carries the closed rejection reason.
    fn bound_error(
        &self,
        kind: &str,
        message: &str,
        parsed: &ParsedCapture,
        clock: u64,
    ) -> BrokerCall {
        let body = bind_response(
            &encode_error(kind, message, self.generation()),
            &parsed.source,
            parsed.native_invalid,
            clock,
        );
        let summary = BrokerCallSummary::rejected(
            BrokerRoute::Capture,
            self.generation_token.clone(),
            BrokerReason::from_kind(kind),
        )
        .with_watermark(parsed.native_invalid);
        BrokerCall::new(body, summary)
    }

    /// Body-only projection of [`Self::dispatch_capture_call`].
    pub fn dispatch_capture(&mut self, envelope: &str) -> Result<String, BrokerError> {
        self.dispatch_capture_call(envelope).map(|call| call.body)
    }

    /// Evaluate one capture envelope end to end with typed metadata. Bound
    /// the bytes, parse the strict v4 envelope, replay byte-identical
    /// redeliveries of remembered sources without touching the engine (never
    /// draining from an old capture), otherwise bind
    /// generation/lifetime/watermark/source sequence, stamp the broker-owned
    /// sequencing namespace, validate commandless before draining, snapshot
    /// the whole parked FIFO batch, and dispatch. In-band rejections bind for
    /// their source and are remembered exactly like accepted replies, but
    /// never touch the presentation cache (last accepted projection only)
    /// and never retire queued commands they did not dispatch.
    pub fn dispatch_capture_call(&mut self, envelope: &str) -> Result<BrokerCall, BrokerError> {
        self.dispatch_capture_call_armed(envelope, false)
    }

    /// Armed capture variant: `armed` is the authenticated armed
    /// receipt verdict from the serving path. Only an armed call may
    /// commit the GN5 first-capture proof exception; an unarmed
    /// proof attempt refuses in phase without consuming the slot.
    /// Active-phase captures are unaffected by the verdict.
    pub fn dispatch_capture_call_armed(
        &mut self,
        envelope: &str,
        armed: bool,
    ) -> Result<BrokerCall, BrokerError> {
        let phase = self.retention_phase();
        let awaiting_proof = phase == tiler_core::world_retention::RetentionPhase::AwaitingProof;
        if envelope.len() > WORLD_MAX_REQUEST_BYTES {
            return Err(BrokerError::Oversized);
        }
        let parsed = match parse_capture_envelope(envelope) {
            Ok(parsed) => parsed,
            Err(failure) => {
                let body = bind_response(
                    &encode_error(failure.kind, failure.message, self.generation()),
                    &failure.source,
                    failure.native_invalid,
                    self.monotonic_ms(),
                );
                let summary = BrokerCallSummary::rejected(
                    BrokerRoute::Capture,
                    self.generation_token.clone(),
                    BrokerReason::from_kind(failure.kind),
                )
                .with_watermark(failure.native_invalid);
                return Ok(BrokerCall::new(body, summary));
            }
        };
        // Byte-identical redelivery of a remembered source replays exactly:
        // no new sequences, no revision bump, and never a drain from an old
        // capture. A remembered source with different bytes refuses as
        // reused instead of aliasing a new observation. Prior-source
        // replay is guarded to the active phase: suspended, awaiting
        // proof and sealed sessions never republish a remembered reply.
        if phase == tiler_core::world_retention::RetentionPhase::Active
            && let Some(remembered) = self.responses.get(&parsed.source)
        {
            if remembered.request == envelope.as_bytes() {
                return Ok(BrokerCall::new(
                    remembered.reply.clone(),
                    remembered.summary.clone().replayed(),
                ));
            }
            return Ok(self.bound_error(
                "source-reused",
                "capture source reused with different body",
                &parsed,
                self.monotonic_ms(),
            ));
        }
        let clock_now = self.monotonic_ms();
        // Generation binding: delayed captures from a rotated broker refuse
        // without applying.
        if parsed.generation != self.generation() {
            return Ok(self.bound_error(
                "generation-mismatch",
                "generation mismatch",
                &parsed,
                clock_now,
            ));
        }
        // Single active capture lifetime: the envelope adapter must be the
        // lifetime bound at discovery, so old lifetimes cannot apply after a
        // new one binds (and undiscovered lifetimes never apply at all).
        if self.capture_lifetime.as_deref() != Some(parsed.adapter.as_str()) {
            return Ok(self.bound_error("unknown-adapter", "unknown adapter", &parsed, clock_now));
        }
        // Retention phase gate, after generation and adapter binding:
        // suspended and sealed sessions refuse without touching the
        // source floor, watermark, sequencing or replay cache, and an
        // unarmed awaiting-proof attempt refuses without consuming
        // the proof slot. An armed awaiting-proof capture proceeds
        // to the ordinary syntax gates and then the core proof gate,
        // which seals on well-formed evidence failures.
        match phase {
            tiler_core::world_retention::RetentionPhase::Suspended => {
                return Ok(self.bound_error(
                    super::KIND_LIFECYCLE_UNAVAILABLE,
                    super::MSG_LIFECYCLE_UNAVAILABLE,
                    &parsed,
                    clock_now,
                ));
            }
            tiler_core::world_retention::RetentionPhase::ProofSealed => {
                return Ok(self.bound_error(
                    super::KIND_RESUME_PROOF_FAILED,
                    super::MSG_RESUME_PROOF_FAILED,
                    &parsed,
                    clock_now,
                ));
            }
            tiler_core::world_retention::RetentionPhase::AwaitingProof if !armed => {
                return Ok(self.bound_error(
                    super::KIND_LIFECYCLE_UNAVAILABLE,
                    super::MSG_LIFECYCLE_UNAVAILABLE,
                    &parsed,
                    clock_now,
                ));
            }
            _ => {}
        }
        // Watermark monotonicity per lifetime: regressions refuse.
        let floor = self.watermarks.get(&parsed.adapter).copied().unwrap_or(0);
        if parsed.native_invalid < floor {
            return Ok(self.bound_error(
                "stale-watermark",
                "native watermark is stale",
                &parsed,
                clock_now,
            ));
        }
        // Per-capture source-sequence floor: only a sequence past the floor
        // dispatches. An unremembered source at or below the floor is an
        // older capture redelivered after eviction (or a rewound producer):
        // it refuses as stale and never re-dispatches forgotten facts into
        // a newer queue.
        if parsed.source_seq <= self.source_floor {
            return Ok(self.bound_error(
                "stale-source",
                "capture source is stale",
                &parsed,
                clock_now,
            ));
        }
        // Capture-local inline batch: validate every entry before any
        // dispatch side effect. This gate runs after the unchanged
        // replay/generation/lifetime/watermark/source binding gates but
        // before the source floor, command sequencing, or the external FIFO
        // drains, so invalid or over-capacity inline input refuses in-band
        // with no inline side effects and no internal-drain rotation.
        let inline_commands =
            match decode_inline_commands(parsed.inline_commands.as_ref(), self.pending.len()) {
                Ok(commands) => commands,
                Err((kind, message)) => {
                    return Ok(self.bound_error(kind, message, &parsed, clock_now));
                }
            };
        // v4 capture: the inner report already carries projected v4 facts
        // (the strict v4 codec owns the shape, including `rendererInput`).
        // The retired v3 raw KWin classification (`predicate`/`hostOwned`
        // adapter verdicts) has no v4 translation and is not attempted here:
        // a v4 report carries no such keys, and carrying them refuses as
        // `unknown-field` at the strict decode below. The raw gesture and
        // invalidation-witness lanes below are capture-only strips that stay
        // v4-compatible (absent keys pass through, present keys strip before
        // decode).
        // `focusChanges` is a core report lane, not a capture-only strip.
        // Its `after` names an incorporated core revision, never the
        // broker-stamped observation sequence or transport watermark.
        let ParsedCapture {
            adapter,
            generation,
            source,
            source_seq,
            native_invalid,
            inner,
            inline_commands: _,
        } = parsed;
        let mut raw_inner = inner;
        // Broker-owned gesture normalization: the raw native lane folds to
        // the core ingress lane (script never mints) on a staged map clone
        // before sequencing. A malformed lane remembers an exact-replay
        // rejection and never installs map state. The staged map installs only with an accepted
        // `FreshOutcome::Reply` below; every other outcome (rejection,
        // decode failure, engine rejection)
        // discards the staged mutation so a malformed report with a valid
        // native lane can never retire sources or spend identity/revision.
        let mut staged_gesture_lane = self.gesture_lane.clone();
        let gesture_assoc = match staged_gesture_lane.normalize_gesture_lane(&mut raw_inner) {
            Ok(assoc) => assoc,
            Err(crate::host::kde::GestureLaneError::Rotate) => {
                return Err(BrokerError::Rotate);
            }
            Err(crate::host::kde::GestureLaneError::Reject(kind, message)) => {
                let refused = ParsedCapture {
                    adapter,
                    generation,
                    source,
                    source_seq,
                    native_invalid,
                    inner: Map::new(),
                    inline_commands: None,
                };
                return self.remember_rejection(&refused, envelope, kind, message, clock_now);
            }
        };
        // Broker-owned causal-witness lane: the raw native-invalidation
        // witness rides the capture, is validated and stripped before the
        // strict core decode (same precedent as the gesture lane above), and
        // binds as this capture's covered value when the reply is accepted.
        // Missing or null proof yields no drawable coverage, never guessed
        // truth; malformed proof refuses like any other lane. This witness
        // is the effect-owned counter, never the JS transport watermark.
        let covered = match normalize_invalidation_witness(&mut raw_inner) {
            Ok(covered) => covered,
            Err((kind, message)) => {
                let refused = ParsedCapture {
                    adapter,
                    generation,
                    source,
                    source_seq,
                    native_invalid,
                    inner: Map::new(),
                    inline_commands: None,
                };
                return self.remember_rejection(&refused, envelope, kind, message, clock_now);
            }
        };
        let mut parsed = ParsedCapture {
            adapter,
            generation,
            source,
            source_seq,
            native_invalid,
            inner: raw_inner,
            inline_commands: None,
        };
        self.source_floor = parsed.source_seq;
        let observation_seq = self.take_observation_seq()?;
        let request_seq = self.take_request_seq()?;
        let clock = self.monotonic_ms();
        // Stamp the broker-owned namespace onto the commandless report and
        // validate it through the exact strict codec before any drain: a
        // syntactically invalid capture rejects here without touching the
        // engine or the queue, so it can never retire a good queued command.
        // No engine mutation happens in this gate.
        self.stamp_inner(
            &mut parsed.inner,
            &parsed.adapter,
            &parsed.source,
            observation_seq,
            request_seq,
            clock,
        );
        if compact_json_exceeds_limit(&parsed.inner, WORLD_MAX_REQUEST_BYTES) {
            return Err(BrokerError::Oversized);
        }
        let detached_allowed = self
            .engine
            .capabilities()
            .is_some_and(|host| host.detached_fullscreen_view);
        let decoded = decode_report_v4_map_with_context(&parsed.inner, detached_allowed);
        let mut plain_decoded = match decoded {
            Ok(decoded) => decoded,
            Err(error) => {
                return self.remember_rejection(
                    &parsed,
                    envelope,
                    error.kind,
                    error.message,
                    clock,
                );
            }
        };
        // The gate above decoded without mutation; ignore any identifiable
        // future-stamped attempt rows in place on the transient decoded report
        // before dispatching through the batched core lane. Replay and
        // source-reuse remain anchored to the original envelope bytes above,
        // and each fresh source carries a fresh broker reqSeq.
        // During the first-capture proof the attempt lanes are proof
        // evidence, never broker-filtered input: core verification
        // (and sealing) sees every well-formed row exactly as sent.
        if !awaiting_proof {
            gate_decoded_attempts_by_clock(&mut plain_decoded.report, clock);
        }
        // Stage a checked internal command sequence range for the
        // capture-local inline entries after every external FIFO sequence, so
        // the single ordered batch stays strictly ascending: parked FIFO
        // first, then the inline array in input order. The range is only
        // prechecked here; it commits after a ready transition is adopted,
        // so refusals and bootstraps never spend the command namespace.
        let inline_range = InlineSeqRange {
            first: self.next_command_seq,
            count: u64::try_from(inline_commands.len()).map_err(|_| BrokerError::Rotate)?,
        };
        if inline_range.first.checked_add(inline_range.count).is_none() {
            return Err(BrokerError::Rotate);
        }
        // Parked FIFO batch: snapshot the whole queue for this fresh
        // capture. Commands arriving during this dispatch stay parked for
        // the next capture. Every entry is already a typed WorldCommand
        // decoded once at queue ingress; the batch drains inside ONE
        // capture/run/publication through the batched core lane, which
        // settles each command individually with a single final world.
        let drained: VecDeque<QueuedCommand> = std::mem::take(&mut self.pending);
        let inline_batch = inline_commands
            .into_iter()
            .enumerate()
            .map(|(offset, mut entry)| {
                entry.seq = inline_range.first + offset as u64;
                entry
            });
        let batch: Vec<tiler_core::world_report::BatchedCommand> = drained
            .iter()
            .map(|queued| tiler_core::world_report::BatchedCommand {
                seq: queued.global_seq,
                command: queued.command.clone(),
                renderer_input: queued.renderer_input.clone(),
            })
            .chain(inline_batch)
            .collect();
        let wake_epoch = self.wake_epoch;
        let max_reply_bytes = self.final_reply_max_bytes();
        let mut prepared: Option<PreparedCapture> = None;
        #[cfg(test)]
        let test_reply_fault = self.test_reply_fault.take();
        #[cfg(test)]
        let engine_caps = self.engine.capabilities().cloned();
        let wake_precheck =
            |candidate: &tiler_core::world_engine::WakePrecheckCandidate<'_>| -> bool {
                let issued_count: u64 = if candidate.reply.ready {
                    drained
                        .iter()
                        .filter(|queued| {
                            candidate.dispositions.iter().any(|disp| {
                                disp.seq == queued.global_seq
                                    && matches!(
                                        disp.disposition,
                                        tiler_core::world_report::CommandDisposition::Executed(_)
                                            | tiler_core::world_report::CommandDisposition::Refused(
                                                _
                                            )
                                            | tiler_core::world_report::CommandDisposition::RedundantDetached(
                                                _
                                            )
                                            | tiler_core::world_report::CommandDisposition::AlreadyConsumed
                                    )
                            })
                        })
                        .count() as u64
                } else {
                    0
                };
                wake_epoch.checked_add(issued_count).is_some()
            };
        let gate = tiler_protocol::world_admission::ProtocolAdmissionGate::with_residual(
            plain_decoded.residual.as_ref(),
        )
        .with_wake_precheck(&wake_precheck);
        let settled = &self.settled;
        let retired = &self.retired;
        let log = &self.log;
        // Attach this serving lifetime's tiler-log writer as the run's
        // core diagnostic sink: refusals and (live-gated) traces reach
        // broker.log as `core` records and stderr verbatim, so no core
        // diagnostic output is lost on the real prepared capture path.
        let mut diagnostics = crate::broker_log::BrokerDiagnosticSink::new(log);
        let transition = match gate.dispatch_with_prepare_and_diagnostics(
            &mut self.engine,
            &plain_decoded.report,
            &batch,
            Some(&mut diagnostics),
            |candidate| {
                for disp in candidate.dispositions {
                    if matches!(
                        disp.disposition,
                        tiler_core::world_report::CommandDisposition::AlreadyConsumed
                    ) && let Some(queued) = drained.iter().find(|q| q.global_seq == disp.seq)
                    {
                        let key = queued.key();
                        if !queued.suppress_orphan_result
                            && !settled.contains_key(&key)
                            && !retired.contains_key(&key)
                        {
                            log.log(
                                Level::Error,
                                Event::BrokerFault,
                                &[
                                    Field::text(FieldKey::Reason, "missing-prior-result"),
                                    Field::display(FieldKey::Cmdseq, &disp.seq),
                                ],
                            );
                            return Err(BrokerError::Rotate);
                        }
                    }
                }
                #[cfg(test)]
                if let Some(fault) = test_reply_fault {
                    let mut mutated = candidate.reply.reply().clone();
                    fault(&mut mutated);
                    if let Err(err) = tiler_core::world_reply_validation::validate_reply_v4(
                        &mutated,
                        engine_caps.as_ref(),
                    ) {
                        let rule = if err.message == "request contains an unknown value" {
                            err.kind
                        } else {
                            err.message
                        };
                        return Err(BrokerError::InvalidReply(rule));
                    }
                }
                prepared = Some(prepare_capture_reply(
                    candidate,
                    true,
                    max_reply_bytes,
                    &parsed,
                    clock,
                    &mut staged_gesture_lane,
                    gesture_assoc.as_ref(),
                    inline_range,
                )?);
                Ok(())
            },
        ) {
            Ok(result) => {
                if gate.take_wake_exhausted() {
                    self.repark_batch(drained);
                    return Err(BrokerError::Rotate);
                }
                if let Some(rule) = gate.take_invalid_reply() {
                    self.repark_batch(drained);
                    return Err(BrokerError::InvalidReply(rule));
                }
                result
            }
            Err(err) => {
                self.repark_batch(drained);
                return Err(err);
            }
        };
        let observed_windows = std::mem::take(&mut plain_decoded.report.windows);
        self.finish_capture_outcome_prepared(
            &parsed,
            envelope,
            clock,
            covered,
            staged_gesture_lane,
            drained,
            inline_range,
            transition.incorporation,
            transition.outcome,
            transition.dispositions,
            prepared,
            Some(observed_windows),
        )
    }

    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub(super) fn finish_capture_outcome(
        &mut self,
        parsed: &ParsedCapture,
        envelope: &str,
        clock: u64,
        covered: Option<CoverWitness>,
        mut staged_gesture_lane: crate::host::kde::GestureLane,
        gesture_assoc: Option<crate::host::kde::GestureAssoc>,
        drained: VecDeque<QueuedCommand>,
        outcome: WorldOutcome,
        dispositions: Vec<tiler_core::world_report::BatchDisposition>,
    ) -> Result<String, BrokerError> {
        use tiler_core::world_report::ReportIncorporation;
        let incorporation = match &outcome {
            WorldOutcome::Accepted(reply) | WorldOutcome::CommandConsumed(reply) => {
                if reply.ready {
                    ReportIncorporation::Incorporated
                } else {
                    ReportIncorporation::BootstrapIntentOnly
                }
            }
            WorldOutcome::Duplicate(_) => ReportIncorporation::Replay,
            WorldOutcome::Rejected { .. } => ReportIncorporation::Rejected,
        };
        let prepared = match &outcome {
            WorldOutcome::Accepted(reply) | WorldOutcome::CommandConsumed(reply) => {
                Some(prepare_capture_reply_checked(
                    reply,
                    self.engine.active_gesture_id(),
                    true,
                    self.final_reply_max_bytes(),
                    parsed,
                    clock,
                    &mut staged_gesture_lane,
                    gesture_assoc.as_ref(),
                )?)
            }
            WorldOutcome::Duplicate(_) | WorldOutcome::Rejected { .. } => None,
        };
        self.finish_capture_outcome_prepared(
            parsed,
            envelope,
            clock,
            covered,
            staged_gesture_lane,
            drained,
            InlineSeqRange::EMPTY,
            incorporation,
            outcome,
            dispositions,
            prepared,
            None,
        )
        .map(|call| call.body)
    }

    #[allow(clippy::too_many_arguments)]
    fn finish_capture_outcome_prepared(
        &mut self,
        parsed: &ParsedCapture,
        envelope: &str,
        clock: u64,
        covered: Option<CoverWitness>,
        staged_gesture_lane: crate::host::kde::GestureLane,
        drained: VecDeque<QueuedCommand>,
        inline_range: InlineSeqRange,
        incorporation: tiler_core::world_report::ReportIncorporation,
        outcome: WorldOutcome,
        dispositions: Vec<tiler_core::world_report::BatchDisposition>,
        prepared: Option<PreparedCapture>,
        observed_windows: Option<Vec<tiler_core::world_report::WindowFact>>,
    ) -> Result<BrokerCall, BrokerError> {
        let (prepared, summary) = match outcome {
            WorldOutcome::Accepted(reply) | WorldOutcome::CommandConsumed(reply) => {
                let summary = BrokerCallSummary::new(
                    BrokerRoute::Capture,
                    capture_outcome(&reply),
                    self.generation_token.clone(),
                )
                .with_watermark(parsed.native_invalid)
                .with_observation(reply.state_revision, reply.based_on_observation_seq)
                .with_signal(BrokerSignalKind::PresentationUpdated, reply.state_revision);
                if reply.ready {
                    // Ready adoption commits the prechecked inline sequence
                    // range; refusals and bootstraps never spend it.
                    if inline_range.count > 0 {
                        self.next_command_seq = inline_range.end();
                    }
                    use tiler_core::world_report::{CommandDisposition, CommandResult};
                    for item in &dispositions {
                        if let CommandDisposition::Refused(kind)
                        | CommandDisposition::Executed(Some(CommandResult::Rejected {
                            kind,
                        })) = &item.disposition
                        {
                            self.log.log(
                                Level::Info,
                                Event::CommandRefused,
                                &[
                                    Field::text(FieldKey::Gen, self.generation()),
                                    Field::display(FieldKey::Cmdseq, &item.seq),
                                    Field::text(FieldKey::Reason, kind.as_str()),
                                ],
                            );
                        }
                    }
                    self.settle_batch_infallible(&drained, &dispositions);
                    if let Some(observed) = observed_windows {
                        self.diagnostics_input = Some(DiagnosticsInput::new(reply, observed));
                        self.diagnostics_json = None;
                    }
                } else {
                    // Pre-ready bootstrap can install pending intent without
                    // advancing replay, and never executes the drained batch.
                    self.repark_batch(drained);
                }
                (
                    prepared
                        .expect("prepare callback runs before Accepted/CommandConsumed adoption"),
                    summary,
                )
            }
            WorldOutcome::Duplicate(reply) => {
                // Defensive core duplicate returns cached publication with no
                // transition: repark drained batch and return without
                // installing gesture_lane, projection, coverage, watermark,
                // or source replay.
                self.repark_batch(drained);
                let bind = BrokerReplyBind {
                    source: &parsed.source,
                    native_invalid: parsed.native_invalid,
                    clock,
                    gesture_assoc: None,
                    gesture_settled_assoc: None,
                    inline_results: None,
                };
                // Defensive core replay is for the latest adopted candidate;
                // its retained roster plan is still the one published with it.
                let bound =
                    write_bound_reply_v4(&reply, self.engine.desired_shared_roster_plan(), &bind)
                        .map_err(map_protocol_reply_error)?;
                if bound.len() > self.final_reply_max_bytes() {
                    return Err(BrokerError::Oversized);
                }
                let summary = BrokerCallSummary::new(
                    BrokerRoute::Capture,
                    BrokerOutcome::Replayed,
                    self.generation_token.clone(),
                )
                .with_watermark(parsed.native_invalid)
                .with_observation(reply.state_revision, reply.based_on_observation_seq)
                .with_signal(BrokerSignalKind::PresentationUpdated, reply.state_revision)
                .replayed();
                return Ok(BrokerCall::new(bound, summary));
            }
            WorldOutcome::Rejected { kind, message } => {
                if incorporation != tiler_core::world_report::ReportIncorporation::NotAdmitted
                    && !drained.is_empty()
                    && kind == "snapshot-invalid"
                    && (message == "command-invalid" || message == "command-order-invalid")
                {
                    self.log.log(
                        Level::Error,
                        Event::BrokerFault,
                        &[Field::text(FieldKey::Reason, "internal-drain")],
                    );
                    return Err(BrokerError::Rotate);
                }
                self.repark_batch(drained);
                return self.remember_rejection(parsed, envelope, kind, message, clock);
            }
        };
        // Staged gesture map, projection, coverage, watermark, and source
        // replay install only after final preparation and settlement succeed.
        self.gesture_lane = staged_gesture_lane;
        if Level::Debug.is_enabled(self.log.level()) {
            let decision = if prepared.suspended {
                "suspended"
            } else if prepared.preview_id.is_none() {
                "absent"
            } else if !prepared.has_preview_geometry {
                "malformed"
            } else if prepared.preview_assoc_is_some {
                "projected-proven"
            } else {
                "projected-unproven"
            };
            let mut fields = [
                Field::text(FieldKey::Gen, self.generation()),
                Field::text(FieldKey::Outcome, decision),
                Field::text(FieldKey::Rev, ""),
                Field::text(FieldKey::Obs, ""),
                Field::text(FieldKey::Internal, ""),
            ];
            let mut len = 2;
            for (key, value) in [
                (FieldKey::Rev, &summary.state_revision),
                (FieldKey::Obs, &summary.observation_seq),
                (FieldKey::Internal, &prepared.preview_id),
            ] {
                if let Some(value) = value {
                    fields[len] = Field::display(key, value);
                    len += 1;
                }
            }
            self.log
                .log(Level::Debug, Event::DragPreviewProjection, &fields[..len]);
        }
        let PreparedCapture {
            bound, projection, ..
        } = prepared;
        self.presentation = Some(projection);
        self.presentation_meta = summary.state_revision.zip(summary.observation_seq).map(
            |(state_revision, observation_seq)| BrokerPresentationMeta {
                state_revision,
                observation_seq,
            },
        );
        self.presentation_covered = covered;
        self.watermarks
            .insert(parsed.adapter.clone(), parsed.native_invalid);
        self.remember_response(&parsed.source, envelope.as_bytes(), &bound, &summary);
        Ok(BrokerCall::new(bound, summary))
    }

    /// Bind one in-band rejection for its source, remember it for exact
    /// redelivery replay, and return it. Never touches the presentation
    /// cache, the watermark floor, or queued command state. Oversize fails
    /// closed without remembering.
    fn remember_rejection(
        &mut self,
        parsed: &ParsedCapture,
        envelope: &str,
        kind: &str,
        message: &str,
        clock: u64,
    ) -> Result<BrokerCall, BrokerError> {
        let call = self.bound_error(kind, message, parsed, clock);
        if call.body.len() > WORLD_MAX_REPLY_BYTES {
            return Err(BrokerError::Oversized);
        }
        self.remember_response(
            &parsed.source,
            envelope.as_bytes(),
            &call.body,
            &call.summary,
        );
        Ok(call)
    }

    /// Stamp the broker-owned namespace onto one commandless inner
    /// observation. The parked FIFO batch rides the typed core lane, never
    /// the stamped report. Pure over the map: no engine contact.
    pub(super) fn stamp_inner(
        &self,
        inner: &mut serde_json::Map<String, serde_json::Value>,
        adapter: &str,
        source: &str,
        observation_seq: u64,
        request_seq: u64,
        clock: u64,
    ) {
        inner.insert("v".to_owned(), serde_json::Value::from(BROKER_VERSION));
        inner.insert("adapter".to_owned(), json_string(adapter));
        inner.insert("gen".to_owned(), json_string(self.generation()));
        inner.insert("obs".to_owned(), json_string(&observation_seq.to_string()));
        inner.insert("reqSeq".to_owned(), json_string(&request_seq.to_string()));
        inner.insert("req".to_owned(), json_string(source));
        inner.insert("cmdSeq".to_owned(), serde_json::Value::Null);
        inner.insert("command".to_owned(), serde_json::Value::Null);
        inner.insert("monotonicMs".to_owned(), json_string(&clock.to_string()));
    }
}

fn to_broker_assoc(assoc: &crate::host::kde::GestureAssoc) -> BrokerGestureAssoc<'_> {
    BrokerGestureAssoc {
        instance: &assoc.instance,
        serial: &assoc.serial,
        core_id: assoc.core_id,
    }
}

/// Map each staged inline sequence to its closed positional outcome from the
/// core batch dispositions. A semantic refusal affects only its own entry;
/// missing and `NotRun` entries are `not-run`. `Executed(Rejected)` fails with
/// the core kind as both kind and message, matching the external take lane;
/// every other executed result readies with its typed result (or null).
/// Empty inline ranges cost nothing, and a contiguous range fills an indexed
/// positional slot table instead of hashing every disposition.
fn inline_results_for<'a>(
    inline_range: InlineSeqRange,
    dispositions: &'a [tiler_core::world_report::BatchDisposition],
) -> Vec<BrokerInlineResult<'a>> {
    use tiler_core::world_report::{CommandDisposition, CommandResult};
    if inline_range.count == 0 {
        return Vec::new();
    }
    let mut results = vec![BrokerInlineResult::NotRun; inline_range.count as usize];
    for item in dispositions {
        let Some(offset) = item.seq.checked_sub(inline_range.first) else {
            continue;
        };
        let Ok(index) = usize::try_from(offset) else {
            continue;
        };
        let Some(result) = results.get_mut(index) else {
            continue;
        };
        *result = match &item.disposition {
            CommandDisposition::Executed(Some(CommandResult::Rejected { kind }))
            | CommandDisposition::Refused(kind) => {
                let kind = kind.as_str();
                BrokerInlineResult::Failed {
                    kind,
                    message: kind,
                }
            }
            CommandDisposition::Executed(result) => BrokerInlineResult::Ready {
                result: result.as_ref(),
            },
            CommandDisposition::RedundantDetached(_) => BrokerInlineResult::Ready { result: None },
            CommandDisposition::AlreadyConsumed | CommandDisposition::NotRun => {
                BrokerInlineResult::NotRun
            }
        };
    }
    results
}

/// Closed outcome token for one accepted capture reply.
fn capture_outcome(reply: &tiler_core::world_report::WorldReplyV4) -> BrokerOutcome {
    if !reply.ready {
        BrokerOutcome::Bootstrap
    } else if reply.command_consumed {
        BrokerOutcome::Consumed
    } else {
        BrokerOutcome::Accepted
    }
}

/// Checked canonical encode of one v4 engine reply for the broker lane.
/// Never serves a partial reply if encoding or the byte gate fails.
#[allow(clippy::too_many_arguments)]
fn prepare_capture_reply(
    candidate: tiler_core::world_engine::PreparedCandidate<'_>,
    reconcile_pins: bool,
    max_reply_bytes: usize,
    parsed: &ParsedCapture,
    clock: u64,
    staged_gesture_lane: &mut crate::host::kde::GestureLane,
    gesture_assoc: Option<&crate::host::kde::GestureAssoc>,
    inline_range: InlineSeqRange,
) -> Result<PreparedCapture, BrokerError> {
    let validated = candidate.reply;
    let reply = validated.reply();
    let preview_id = reply.drag_preview.as_ref().map(|preview| preview.id);
    if reconcile_pins {
        staged_gesture_lane.reconcile_pins(
            candidate.active_gesture_id,
            reply.gesture_settled.map(|settled| settled.id),
            gesture_assoc,
        );
    }
    let settled_assoc = staged_gesture_lane
        .terminal_assoc_for(reply.gesture_settled.map(|settled| settled.id))
        .cloned();
    let inline_results = inline_results_for(inline_range, candidate.dispositions);
    let bind = BrokerReplyBind {
        source: &parsed.source,
        native_invalid: parsed.native_invalid,
        clock,
        gesture_assoc: gesture_assoc.map(to_broker_assoc),
        gesture_settled_assoc: settled_assoc.as_ref().map(to_broker_assoc),
        inline_results: (!inline_results.is_empty()).then_some(inline_results.as_slice()),
    };
    let bound = write_bound_reply_v4_prevalidated(validated, candidate.shared_roster_plan, &bind)
        .map_err(map_protocol_reply_error)?;
    if bound.len() > max_reply_bytes {
        return Err(BrokerError::Oversized);
    }
    let suspended = reply.drag_preview.as_ref().is_some_and(|preview| {
        reply
            .presentation
            .suspended_output
            .as_ref()
            .is_some_and(|suspended| preview.domain.output == *suspended)
    });
    let has_preview_geometry = !suspended && reply.drag_preview.is_some();
    let preview_assoc = staged_gesture_lane.active_assoc_for(preview_id);
    let producer = if has_preview_geometry {
        preview_assoc.map(|assoc| (assoc.instance.as_str(), assoc.serial.as_str()))
    } else {
        None
    };
    let projection = write_cached_projection_v4_prevalidated(validated, producer)
        .map_err(map_protocol_reply_error)?;
    Ok(PreparedCapture {
        bound,
        projection,
        preview_assoc_is_some: preview_assoc.is_some(),
        has_preview_geometry,
        suspended,
        preview_id,
    })
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(super) fn prepare_capture_reply_checked(
    reply: &tiler_core::world_report::WorldReplyV4,
    active_gesture_id: Option<u64>,
    reconcile_pins: bool,
    max_reply_bytes: usize,
    parsed: &ParsedCapture,
    clock: u64,
    staged_gesture_lane: &mut crate::host::kde::GestureLane,
    gesture_assoc: Option<&crate::host::kde::GestureAssoc>,
) -> Result<PreparedCapture, BrokerError> {
    let preview_id = reply.drag_preview.as_ref().map(|preview| preview.id);
    if reconcile_pins {
        staged_gesture_lane.reconcile_pins(
            active_gesture_id,
            reply.gesture_settled.map(|settled| settled.id),
            gesture_assoc,
        );
    }
    let settled_assoc = staged_gesture_lane
        .terminal_assoc_for(reply.gesture_settled.map(|settled| settled.id))
        .cloned();
    let bind = BrokerReplyBind {
        source: &parsed.source,
        native_invalid: parsed.native_invalid,
        clock,
        gesture_assoc: gesture_assoc.map(to_broker_assoc),
        gesture_settled_assoc: settled_assoc.as_ref().map(to_broker_assoc),
        inline_results: None,
    };
    let bound = write_bound_reply_v4(reply, None, &bind).map_err(map_protocol_reply_error)?;
    if bound.len() > max_reply_bytes {
        return Err(BrokerError::Oversized);
    }
    let suspended = reply.drag_preview.as_ref().is_some_and(|preview| {
        reply
            .presentation
            .suspended_output
            .as_ref()
            .is_some_and(|suspended| preview.domain.output == *suspended)
    });
    let has_preview_geometry = !suspended && reply.drag_preview.is_some();
    let preview_assoc = staged_gesture_lane.active_assoc_for(preview_id);
    let producer = if has_preview_geometry {
        preview_assoc.map(|assoc| (assoc.instance.as_str(), assoc.serial.as_str()))
    } else {
        None
    };
    let projection =
        write_cached_projection_v4(reply, producer).map_err(map_protocol_reply_error)?;
    Ok(PreparedCapture {
        bound,
        projection,
        preview_assoc_is_some: preview_assoc.is_some(),
        has_preview_geometry,
        suspended,
        preview_id,
    })
}

pub(super) fn gate_decoded_attempts_by_clock(
    report: &mut tiler_core::world_report::WorldReportV4,
    clock: u64,
) {
    report
        .frames
        .retain(|attempt| attempt.attempt_ms.is_none_or(|ms| ms <= clock));
    report
        .member_attempts
        .retain(|attempt| attempt.attempt_ms <= clock);
    report
        .view_attempts
        .retain(|attempt| attempt.attempt_ms <= clock);
    report
        .state_attempts
        .retain(|attempt| attempt.attempt_ms <= clock);
    report
        .creation_attempts
        .retain(|attempt| attempt.attempt_ms <= clock);
}

/// Causal coverage witness of one accepted capture: the
/// native-invalidation source instance plus the counter value the capture
/// covered. The counter is the effect-owned causal value, never the JS
/// transport watermark: captures carry it in the stripped raw
/// `nativeInvalidWitness` lane. Missing proof is `None` (no drawable
/// coverage, never guessed truth).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoverWitness {
    /// Witness source instance (opaque effect-facts instance).
    pub instance: String,
    /// Covered counter (canonical decimal u64).
    pub counter: String,
}

/// Validate and strip the raw native-invalidation witness lane of one
/// inner report before the strict core decode (same precedent as the
/// gesture lane): `nativeInvalidWitness` is null or missing (no proof,
/// `None`), or exactly `{"instance","counter"}` with an opaque instance
/// and a canonical u64 counter. Any other shape refuses as a lane error.
/// Pure over the map: never touches the engine.
pub fn normalize_invalidation_witness(
    inner: &mut serde_json::Map<String, serde_json::Value>,
) -> Result<Option<CoverWitness>, (&'static str, &'static str)> {
    let raw = match inner.remove("nativeInvalidWitness") {
        None | Some(serde_json::Value::Null) => return Ok(None),
        Some(serde_json::Value::Object(map)) => map,
        Some(_) => return Err(("malformed", "request is malformed")),
    };
    if raw.len() != 2 || !raw.contains_key("instance") || !raw.contains_key("counter") {
        if raw.keys().any(|k| k != "instance" && k != "counter") {
            return Err(("unknown-field", "request contains an unknown field"));
        }
        return Err(("malformed", "request is malformed"));
    }
    let instance = match raw.get("instance") {
        Some(serde_json::Value::String(s))
            if !s.is_empty() && s.len() <= 128 && tiler_core::bounds::is_opaque_id(s) =>
        {
            s.clone()
        }
        Some(serde_json::Value::String(_)) => {
            return Err(("unknown-value", "request contains an unknown value"));
        }
        _ => return Err(("malformed", "request is malformed")),
    };
    let counter = match raw.get("counter") {
        Some(serde_json::Value::String(s)) if is_canonical_u64(s) => s.clone(),
        Some(serde_json::Value::String(_)) => {
            return Err(("unknown-value", "request contains an unknown value"));
        }
        _ => return Err(("malformed", "request is malformed")),
    };
    Ok(Some(CoverWitness { instance, counter }))
}
