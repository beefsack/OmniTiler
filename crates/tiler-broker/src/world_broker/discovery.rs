//! Connection-family discovery (`handshake`/`settings`) and setup errors.
//!
//! Only a successful handshake resets broker state; settings keep their
//! revision rules and never reset. The route forwards the producer identity
//! to the core engine without broker-side application-identity policy.

use std::sync::Arc;
use std::time::Instant;

use tiler_protocol::world_protocol::{WORLD_MAX_REQUEST_BYTES, encode_error};

use super::WorldBroker;
use super::state::BrokerError;
use super::summary::{BrokerCall, BrokerCallSummary, BrokerOutcome, BrokerReason, BrokerRoute};
use crate::host::Host;

impl WorldBroker {
    /// Discovery route for v4 connection-family messages (`handshake` and
    /// `settings`, dispatched by `type` through the connection router).
    /// Only a successful handshake resets: every handshake reaches core and
    /// starts fresh, so all broker sequencing, replay, queue, result, and
    /// presentation state drops with the old lifetime and the producer
    /// lifetime rebinds. Settings keep their revision rules and never reset.
    /// The engine binds at handshake; the broker forwards the producer
    /// identity as supplied with no application-identity policy.
    /// Body-only projection of [`Self::discover_connection_call`].
    pub fn discover_connection(&mut self, input: &str) -> Result<String, BrokerError> {
        self.discover_connection_call(input).map(|call| call.body)
    }

    /// Discovery route with typed metadata. Only a successful handshake
    /// resets; every handshake reaches core and starts fresh, so all broker
    /// sequencing, replay, queue, result, and presentation state drops with
    /// the old lifetime and the producer lifetime rebinds. Settings keep
    /// their revision rules and never reset. The engine binds at handshake;
    /// the broker forwards the producer identity as supplied with no
    /// application-identity policy.
    pub fn discover_connection_call(&mut self, input: &str) -> Result<BrokerCall, BrokerError> {
        self.discover_connection_call_armed(input, false)
    }

    /// Armed discovery variant: `armed` is the authenticated armed
    /// receipt verdict from the serving path. Only an armed call on
    /// the selected GNOME host may enter the GN5 lifecycle arms or
    /// opt the engine into retention capture; direct/unarmed entry
    /// keeps the handshake/settings routes and refuses lifecycle
    /// arms in-band.
    pub(crate) fn discover_connection_call_armed(
        &mut self,
        input: &str,
        armed: bool,
    ) -> Result<BrokerCall, BrokerError> {
        if input.len() > WORLD_MAX_REQUEST_BYTES {
            return Err(BrokerError::Oversized);
        }
        let max_reply_bytes = self.final_reply_max_bytes();
        // Settings phase fence (GNOME retention only): a well-formed
        // current-binding settings record in Suspended/ProofSealed
        // refuses here, before routing, so core settings state and
        // the retained revision floor cannot advance. Everything else
        // keeps the existing route precedence.
        if let Some(call) = self.settings_phase_call(input) {
            return Ok(call);
        }
        let reply = match tiler_protocol::connection_protocol::route_connection_request_bounded(
            &mut self.engine,
            input,
            max_reply_bytes,
        ) {
            Ok(reply) => reply,
            Err(e) => {
                if e.0 == "oversized" {
                    return Err(BrokerError::Oversized);
                }
                if e.0 == "message-type"
                    && let Some(call) = self.lifecycle_discover_call(input, armed)?
                {
                    if call.body.len() > max_reply_bytes {
                        return Err(BrokerError::Oversized);
                    }
                    return Ok(call);
                }
                let body = self.setup_error_body("malformed", "request is malformed");
                let summary = BrokerCallSummary::rejected(
                    BrokerRoute::Discover,
                    self.generation_token.clone(),
                    BrokerReason::Malformed,
                );
                return Ok(BrokerCall::new(body, summary));
            }
        };
        if reply.len() > max_reply_bytes {
            return Err(BrokerError::Oversized);
        }
        if let Ok(handshake) = tiler_protocol::connection_protocol::decode_handshake_reply(&reply) {
            if let Some(kind) = handshake.kind {
                let k = kind.as_str();
                let body = self.setup_error_body(k, k);
                let summary = BrokerCallSummary::rejected(
                    BrokerRoute::Discover,
                    self.generation_token.clone(),
                    BrokerReason::from_kind(k),
                );
                return Ok(BrokerCall::new(body, summary));
            }
            let generation: Arc<str> = Arc::from(
                handshake
                    .generation
                    .clone()
                    .unwrap_or_else(|| self.generation().to_owned()),
            );
            // Every successful handshake resets, including the first
            // one whose generation equals the construction seed.
            let displaced = self.take_parked_waiter();
            let clock_base = Instant::now();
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
            self.source_floor = 0;
            self.watermarks.clear();
            self.gesture_lane.reset();
            self.responses.clear();
            self.response_order.clear();
            self.response_bytes = 0;
            self.wake_epoch = 0;
            self.wait_ready = None;
            self.next_observation_seq = 1;
            self.next_request_seq = 1;
            self.next_command_seq = 1;
            self.clock_base = clock_base;
            self.generation_token = Arc::clone(&generation);
            if let Some(waiter) = displaced {
                self.complete_displaced(waiter);
            }
            self.capture_lifetime = Some(handshake.adapter);
            // GN5 retention opt-in: only an authenticated armed GNOME
            // handshake enables per-report snapshot capture (KDE and
            // unarmed lifetimes leave it off and pay nothing).
            if armed && self.host == Host::Gnome {
                self.engine.enable_retention();
            }
            let summary =
                BrokerCallSummary::new(BrokerRoute::Discover, BrokerOutcome::Handshake, generation);
            return Ok(BrokerCall::new(reply, summary));
        }
        if tiler_protocol::connection_protocol::decode_settings_reply(&reply).is_ok() {
            let summary = BrokerCallSummary::new(
                BrokerRoute::Discover,
                BrokerOutcome::Settings,
                self.generation_token.clone(),
            );
            return Ok(BrokerCall::new(reply, summary));
        }
        // The only other successful connection-router reply is the bounded
        // settings generation-mismatch error body.
        let summary = BrokerCallSummary::rejected(
            BrokerRoute::Discover,
            self.generation_token.clone(),
            BrokerReason::GenerationMismatch,
        );
        Ok(BrokerCall::new(reply, summary))
    }

    /// Unbound in-band rejection for connection setup (`DiscoverWorld`)
    /// carrying `{v,outcome,kind,message,gen}` without capture watermark,
    /// clock, or gesture binding.
    #[must_use]
    pub fn setup_error_body(&self, kind: &str, message: &str) -> String {
        encode_error(kind, message, self.generation())
    }
}
