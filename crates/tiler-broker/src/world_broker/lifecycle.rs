//! GN5 GNOME lock-screen lifecycle arms (suspend / reset / resume).
//!
//! These records ride the discovery route next to handshake and
//! settings; this module owns their broker-side handling: eligibility
//! (selected GNOME host plus an authenticated armed receipt, never a
//! direct or unarmed entry), suspend retirement of queued work,
//! waits, correlations, caches and presentation, resume adoption
//! under a fresh generation while keeping the source floor, clock
//! and monotonic sequencing domains, and the setup/bound refusal
//! shapes. The retained engine model itself lives in core
//! (`tiler_core::world_retention`); the first-capture proof commits
//! through the ordinary prepared capture route in `capture.rs`.
//! Settings, capture-pause leases and durable stores are separate
//! from this session state and are never touched here.

use std::sync::Arc;

use tiler_core::connection::HandshakeRequest;
use tiler_core::ids::NativeWorkspaceId;
use tiler_core::world_retention::{
    ResumeRequest as CoreResumeRequest, RetentionPhase, SuspendRequest as CoreSuspendRequest,
};
use tiler_protocol::lifecycle_protocol::{
    LifecycleErrorKind, LifecycleHint, LifecycleHintKind, LifecycleReply, ResumeReply,
    ResumeRequest as ProtocolResumeRequest, decode_lifecycle_hint, decode_resume_request,
    encode_lifecycle_reply, encode_lifecycle_setup_error, encode_resume_reply,
};

use super::WorldBroker;
use super::state::BrokerError;
use super::summary::{BrokerCall, BrokerCallSummary, BrokerOutcome, BrokerReason, BrokerRoute};
use crate::host::Host;

/// Phase-blocked current-binding refusal token (core-aligned message).
pub(crate) const KIND_LIFECYCLE_UNAVAILABLE: &str = "lifecycle-unavailable";
/// Sealed/failed proof refusal token.
pub(crate) const KIND_RESUME_PROOF_FAILED: &str = "resume-proof-failed";
pub(crate) const MSG_LIFECYCLE_UNAVAILABLE: &str =
    "lifecycle operation unavailable in retention phase";
pub(crate) const MSG_RESUME_PROOF_FAILED: &str = "retained resume proof failed";

/// Best-effort `type` peek for the unknown-type discovery fallthrough:
/// only the lifecycle arms continue from here, everything else keeps
/// the existing malformed precedence.
pub(super) fn peek_type(input: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(input).ok()?;
    value.get("type")?.as_str().map(ToOwned::to_owned)
}

impl WorldBroker {
    /// Sole bound-state probe: a successful handshake binds the
    /// producer lifetime and only rotation/poison replacement unbinds
    /// it, so the broker-owned lifetime is the one authority (no
    /// duplicate tracking in the service backend).
    pub(crate) fn producer_bound(&self) -> bool {
        self.capture_lifetime.is_some()
    }

    /// Current retained-model phase of the bound engine.
    pub(super) fn retention_phase(&self) -> RetentionPhase {
        self.engine.retention_phase()
    }

    /// Whether the bound session is phase-blocked for publication,
    /// commands and waits (suspended, awaiting proof, or sealed).
    pub(super) fn phase_blocked(&self) -> bool {
        self.retention_phase() != RetentionPhase::Active
    }

    /// Lifecycle eligibility: BOTH the selected GNOME host and an
    /// authenticated armed receipt. Direct/unarmed entry never
    /// grants the exception, and KDE never enters the arms.
    fn lifecycle_eligible(&self, armed: bool) -> bool {
        armed && self.host == Host::Gnome
    }

    /// Strict-validation gate for discovery receipt supersession: a
    /// binding-changing discovery operation counts only when it
    /// strictly decodes (handshake / hint / resume) and, for hints,
    /// still matches the current binding. Malformed operations and
    /// stale hints never supersede a newer committed receipt.
    pub(crate) fn discovery_supersession_eligible(&self, input: &str) -> bool {
        match peek_type(input).as_deref() {
            Some("handshake") => {
                tiler_protocol::connection_protocol::decode_handshake_request(input).is_ok()
            }
            Some("suspend-for-lock" | "reset") => decode_lifecycle_hint(input).is_ok_and(|hint| {
                hint.generation == self.generation()
                    && self.capture_lifetime.as_deref() == Some(hint.adapter.as_str())
            }),
            Some("resume") => decode_resume_request(input).is_ok(),
            _ => false,
        }
    }

    /// Settings phase fence: a well-formed settings record for the
    /// current binding refuses in `Suspended`/`ProofSealed` without
    /// routing, so it can neither mutate settings state nor advance
    /// the retained settings revision floor. Awaiting-proof settings
    /// (the freshness release) and Active settings keep the ordinary
    /// route; malformed or foreign-binding settings keep the existing
    /// discovery precedence untouched.
    pub(super) fn settings_phase_call(&self, input: &str) -> Option<BrokerCall> {
        // Phase gate first: Active/AwaitingProof (and KDE, which never
        // leaves Active) pay no added parse for phase fencing.
        if !matches!(
            self.retention_phase(),
            RetentionPhase::Suspended | RetentionPhase::ProofSealed
        ) {
            return None;
        }
        if peek_type(input).as_deref() != Some("settings") {
            return None;
        }
        let settings = tiler_protocol::connection_protocol::decode_settings(input).ok()?;
        if settings.generation.as_str() != self.generation()
            || self.capture_lifetime.as_deref() != Some(settings.adapter.as_str())
        {
            return None;
        }
        match self.retention_phase() {
            RetentionPhase::Suspended | RetentionPhase::ProofSealed => {
                Some(self.setup_rejected_call(KIND_LIFECYCLE_UNAVAILABLE))
            }
            _ => None,
        }
    }

    /// Five-key setup refusal for an ineligible lifecycle arm, bound
    /// to the serving generation.
    fn lifecycle_setup_call(&self) -> BrokerCall {
        let body = encode_lifecycle_setup_error(
            LifecycleErrorKind::LifecycleUnavailable,
            self.generation(),
        )
        .unwrap_or_else(|_| {
            self.setup_error_body(KIND_LIFECYCLE_UNAVAILABLE, MSG_LIFECYCLE_UNAVAILABLE)
        });
        BrokerCall::new(
            body,
            BrokerCallSummary::rejected(
                BrokerRoute::Discover,
                self.generation_token.clone(),
                BrokerReason::LifecycleUnavailable,
            ),
        )
    }

    /// Five-key setup refusal with the kind as its own message,
    /// mirroring the existing handshake-refusal shape.
    fn setup_rejected_call(&self, kind: &str) -> BrokerCall {
        BrokerCall::new(
            self.setup_error_body(kind, kind),
            BrokerCallSummary::rejected(
                BrokerRoute::Discover,
                self.generation_token.clone(),
                BrokerReason::from_kind(kind),
            ),
        )
    }

    /// Discovery fallthrough for lifecycle records. `Ok(None)` means
    /// the input is not a well-formed lifecycle arm and the caller
    /// keeps the existing malformed precedence untouched.
    pub(super) fn lifecycle_discover_call(
        &mut self,
        input: &str,
        armed: bool,
    ) -> Result<Option<BrokerCall>, BrokerError> {
        let Some(kind) = peek_type(input) else {
            return Ok(None);
        };
        match kind.as_str() {
            "suspend-for-lock" | "reset" => {
                let hint = match decode_lifecycle_hint(input) {
                    Ok(hint) => hint,
                    Err(_) => return Ok(None),
                };
                if !self.lifecycle_eligible(armed) {
                    return Ok(Some(self.lifecycle_setup_call()));
                }
                self.lifecycle_hint_call(&hint).map(Some)
            }
            "resume" => {
                let request = match decode_resume_request(input) {
                    Ok(request) => request,
                    Err(_) => return Ok(None),
                };
                if !self.lifecycle_eligible(armed) {
                    return Ok(Some(self.lifecycle_setup_call()));
                }
                self.lifecycle_resume_call(&request).map(Some)
            }
            _ => Ok(None),
        }
    }

    /// Suspend-or-reset hint commit. Generation mismatch fences
    /// first, then the retiring adapter binding; only then does the
    /// engine decide phase eligibility.
    fn lifecycle_hint_call(&mut self, hint: &LifecycleHint) -> Result<BrokerCall, BrokerError> {
        if hint.generation != self.generation() {
            return Ok(self.setup_rejected_call("generation-mismatch"));
        }
        if self.capture_lifetime.as_deref() != Some(hint.adapter.as_str()) {
            return Ok(self.setup_rejected_call("unknown-adapter"));
        }
        match hint.kind {
            LifecycleHintKind::SuspendForLock => self.lifecycle_suspend_call(hint),
            LifecycleHintKind::Reset => self.lifecycle_reset_call(hint),
        }
    }

    fn lifecycle_suspend_call(&mut self, hint: &LifecycleHint) -> Result<BrokerCall, BrokerError> {
        // Bounded transactional reply: encode and byte-check against
        // the final reply ceiling BEFORE any engine or broker
        // mutation, so an oversize acknowledgement leaves the bound
        // session exactly unchanged.
        let body = encode_lifecycle_reply(&LifecycleReply {
            adapter: hint.adapter.clone(),
            request: hint.request.clone(),
            generation: hint.generation.clone(),
        })
        .expect("decoded hint ids re-encode verbatim");
        if body.len() > self.final_reply_max_bytes() {
            return Err(BrokerError::Oversized);
        }
        let reply = self.engine.suspend(&CoreSuspendRequest {
            adapter: hint.adapter.clone(),
            generation: hint.generation.clone(),
        });
        if !reply.suspended {
            let kind = reply.kind.unwrap_or(KIND_LIFECYCLE_UNAVAILABLE);
            return Ok(self.setup_rejected_call(kind));
        }
        self.retire_suspended_session();
        Ok(BrokerCall::new(
            body,
            BrokerCallSummary::new(
                BrokerRoute::Discover,
                BrokerOutcome::Lifecycle,
                self.generation_token.clone(),
            ),
        ))
    }

    fn lifecycle_reset_call(&mut self, hint: &LifecycleHint) -> Result<BrokerCall, BrokerError> {
        let body = encode_lifecycle_reply(&LifecycleReply {
            adapter: hint.adapter.clone(),
            request: hint.request.clone(),
            generation: hint.generation.clone(),
        })
        .expect("decoded hint ids re-encode verbatim");
        if body.len() > self.final_reply_max_bytes() {
            return Err(BrokerError::Oversized);
        }
        // Reset drops the epoch session atomically: rotation replaces
        // the whole broker under a fresh generation and completes
        // any displaced parked waiter against it.
        self.rotate();
        Ok(BrokerCall::new(
            body,
            BrokerCallSummary::new(
                BrokerRoute::Discover,
                BrokerOutcome::Lifecycle,
                self.generation_token.clone(),
            ),
        ))
    }

    /// Retained resume: core mints the bounded grant and passes it
    /// to `prepare` before any engine mutation, so an oversize grant
    /// leaves the suspended session exactly unchanged. Only a
    /// prepared grant commits the engine candidate and the broker
    /// adoption below; there is no grant replay afterwards.
    fn lifecycle_resume_call(
        &mut self,
        request: &ProtocolResumeRequest,
    ) -> Result<BrokerCall, BrokerError> {
        let handshake = HandshakeRequest {
            adapter: request.adapter.clone(),
            request: request.request.clone(),
            application_identity: request.application_identity.clone(),
            capabilities: request.capabilities.clone(),
        };
        let core_request =
            CoreResumeRequest::from_handshake(&handshake, u64::from(request.workspace_count));
        let source_floor = self.source_floor;
        let clock = self.monotonic_ms();
        let reply_ceiling = self.final_reply_max_bytes();
        let request_correlation = request.request.clone();
        let prepared = self.engine.try_resume(&core_request, |grant| {
            let roster = grant
                .native_roster
                .iter()
                .map(|id| NativeWorkspaceId::parse(id).ok_or(BrokerError::Oversized))
                .collect::<Result<Vec<_>, _>>()?;
            // Bounded transactional grant: the prepared reply is
            // byte-checked against the final reply ceiling inside
            // `prepare`, before core commits the candidate, so an
            // oversize grant leaves the suspended session unchanged.
            encode_resume_reply(&ResumeReply {
                adapter: grant.adapter.clone(),
                request: request_correlation.clone(),
                generation: grant.generation.clone(),
                ready: false,
                source_floor,
                clock,
                settings_rev: grant.settings_rev,
                native_roster: roster,
            })
            .map_err(|_| BrokerError::Oversized)
            .and_then(|body| {
                if body.len() > reply_ceiling {
                    Err(BrokerError::Oversized)
                } else {
                    Ok(body)
                }
            })
        });
        match prepared {
            Err(error) => Err(error),
            Ok(Err(_kind)) => Ok(BrokerCall::new(
                encode_lifecycle_setup_error(LifecycleErrorKind::ResumeUnavailable, "")
                    .unwrap_or_else(|_| {
                        self.setup_error_body("resume-unavailable", "resume-unavailable")
                    }),
                BrokerCallSummary::rejected(
                    BrokerRoute::Discover,
                    self.generation_token.clone(),
                    BrokerReason::ResumeUnavailable,
                ),
            )),
            Ok(Ok(body)) => {
                let status = self.engine.retention_status();
                self.adopt_resumed_session(
                    status.adapter.as_deref().unwrap_or_default(),
                    &status.generation,
                );
                Ok(BrokerCall::new(
                    body,
                    BrokerCallSummary::new(
                        BrokerRoute::Discover,
                        BrokerOutcome::Lifecycle,
                        self.generation_token.clone(),
                    )
                    .resume_grant(),
                ))
            }
        }
    }

    /// Broker-side retirement at suspend: pending and in-flight
    /// external work, waiter, correlations/cache, diagnostics and
    /// presentation all retire. The source floor, clock base and
    /// monotonic request/observation/command domains are retained
    /// for the verified rebind.
    fn retire_suspended_session(&mut self) {
        self.pending.clear();
        self.highwater.clear();
        self.settled.clear();
        self.settled_order.clear();
        self.retired.clear();
        self.retired_order.clear();
        self.presentation = None;
        self.presentation_meta = None;
        self.diagnostics_input = None;
        self.diagnostics_json = None;
        self.presentation_covered = None;
        self.responses.clear();
        self.response_order.clear();
        self.response_bytes = 0;
        self.watermarks.clear();
        self.gesture_lane.reset();
        self.wait_ready = None;
        let reply = self.wait_rejection_call(KIND_LIFECYCLE_UNAVAILABLE, MSG_LIFECYCLE_UNAVAILABLE);
        self.finish_parked_waiter_with(reply);
    }

    /// Broker adoption after a committed resume grant: fresh
    /// generation token and adapter binding, isolated watermarks and
    /// command scopes reset, wake domain restarted. Source floor,
    /// clock and monotonic sequencing domains carry over.
    fn adopt_resumed_session(&mut self, adapter: &str, generation: &str) {
        self.generation_token = Arc::from(generation);
        self.capture_lifetime = Some(adapter.to_owned());
        self.pending.clear();
        self.highwater.clear();
        self.settled.clear();
        self.settled_order.clear();
        self.retired.clear();
        self.retired_order.clear();
        self.presentation = None;
        self.presentation_meta = None;
        self.diagnostics_input = None;
        self.diagnostics_json = None;
        self.presentation_covered = None;
        self.responses.clear();
        self.response_order.clear();
        self.response_bytes = 0;
        self.watermarks.clear();
        self.gesture_lane.reset();
        self.wake_epoch = 0;
        self.wait_ready = None;
        let reply = self.wait_rejection_call(KIND_LIFECYCLE_UNAVAILABLE, MSG_LIFECYCLE_UNAVAILABLE);
        self.finish_parked_waiter_with(reply);
        self.wait_ready = None;
    }
}
