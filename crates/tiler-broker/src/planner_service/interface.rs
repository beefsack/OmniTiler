//! Planner D-Bus method surface and world-call diagnostics helpers.

use tiler_log::{Event, Field, FieldKey, Level};

use crate::broker_log::BrokerLog;
use crate::float_intent_store::INTENT_MAX_REPLY_BYTES;
use crate::host::Host;
use crate::world_broker::{
    BrokerCall, BrokerCallSummary, BrokerOutcome, BrokerReason, BrokerRoute,
};
use crate::world_service::{WORLD_SERVICE_MAX_REPLY, WORLD_SERVICE_MAX_REQUEST, WorldServiceError};

use super::admission::{IntentAdmission, admit_intent_call};
use super::capture_pause::{
    CapturePauseError, query_connection_pid, validate_capture_pause_lease_id,
    validate_capture_pause_ttl,
};
use super::diagnostics::SetLogLevelError;
use super::{INTERFACE, OBJECT, PlannerEndpoint, PlannerError, WORLD_WAKE_SIGNAL};

fn log_world_failure(log: &BrokerLog, op: &'static str, error: &WorldServiceError) {
    let (level, event, outcome, reason) = match error {
        WorldServiceError::Oversized => (
            Level::Warn,
            Event::WorldCall,
            "unavailable",
            "request-oversize",
        ),
        WorldServiceError::ReplyOversize => (
            Level::Warn,
            Event::WorldCall,
            "unavailable",
            "reply-oversize",
        ),
        WorldServiceError::InvalidReply(_) => (
            Level::Error,
            Event::BrokerFault,
            "unavailable",
            "reply-invalid",
        ),
        WorldServiceError::Unavailable(_) => {
            (Level::Warn, Event::WorldCall, "unavailable", "unavailable")
        }
    };
    log.log(
        level,
        event,
        &[
            Field::text(FieldKey::Op, op),
            Field::text(FieldKey::Outcome, outcome),
            Field::text(FieldKey::Reason, reason),
        ],
    );
}

fn log_capture_rejection(log: &BrokerLog, op: &'static str, reason: &'static str) {
    log.log(
        Level::Warn,
        Event::WorldCall,
        &[
            Field::text(FieldKey::Op, op),
            Field::text(FieldKey::Outcome, "rejected"),
            Field::text(FieldKey::Reason, reason),
        ],
    );
}

fn log_world_rejection(log: &BrokerLog, op: &'static str, reason: BrokerReason) {
    log.log(
        Level::Warn,
        Event::WorldCall,
        &[
            Field::text(FieldKey::Op, op),
            Field::text(FieldKey::Outcome, "rejected"),
            Field::text(FieldKey::Reason, reason.as_str()),
        ],
    );
}

fn world_unavailable(
    log: &BrokerLog,
    route: BrokerRoute,
    reason: &'static str,
    text: &'static str,
) -> PlannerError {
    log.log(
        Level::Warn,
        Event::WorldCall,
        &[
            Field::text(FieldKey::Op, route.as_str()),
            Field::text(FieldKey::Outcome, "unavailable"),
            Field::text(FieldKey::Reason, reason),
        ],
    );
    PlannerError::Unavailable(text.to_owned())
}

fn check_world_call(
    log: &BrokerLog,
    route: BrokerRoute,
    result: Result<BrokerCall, WorldServiceError>,
) -> Result<BrokerCall, PlannerError> {
    let error = match result {
        Ok(call) if call.body.len() <= WORLD_SERVICE_MAX_REPLY => return Ok(call),
        Ok(_) => WorldServiceError::ReplyOversize,
        Err(error) => error,
    };
    log_world_failure(log, route.as_str(), &error);
    Err(match error {
        WorldServiceError::Oversized => {
            PlannerError::Unavailable("request exceeds size bound".to_owned())
        }
        WorldServiceError::ReplyOversize => {
            PlannerError::Unavailable("reply exceeds size bound".to_owned())
        }
        WorldServiceError::InvalidReply(_) => {
            PlannerError::InvalidReply("reply-invalid".to_owned())
        }
        WorldServiceError::Unavailable(message) => PlannerError::Unavailable(message),
    })
}

fn log_world_call(log: &BrokerLog, summary: &BrokerCallSummary) {
    let level = if summary.outcome == BrokerOutcome::Rejected {
        Level::Warn
    } else {
        Level::Debug
    };
    if !level.is_enabled(log.level()) {
        return;
    }
    let mut fields = [
        Field::text(FieldKey::Op, summary.route.as_str()),
        Field::text(FieldKey::Outcome, summary.outcome.as_str()),
        Field::text(FieldKey::Gen, &summary.generation),
        Field::text(FieldKey::Reason, ""),
        Field::text(FieldKey::Rev, ""),
        Field::text(FieldKey::Obs, ""),
        Field::text(FieldKey::Cmdseq, ""),
    ];
    let mut len = 3;
    if let Some(reason) = summary.reason {
        fields[len] = Field::text(FieldKey::Reason, reason.as_str());
        len += 1;
    }
    for (key, value) in [
        (FieldKey::Rev, &summary.state_revision),
        (FieldKey::Obs, &summary.observation_seq),
        (FieldKey::Cmdseq, &summary.command_seq),
    ] {
        if let Some(value) = value {
            fields[len] = Field::display(key, value);
            len += 1;
        }
    }
    log.log(level, Event::WorldCall, &fields[..len]);
}

/// The broker decides whether this reply wakes anyone. Emission is only a
/// latency hint: a bus failure never changes the bound reply bytes.
async fn emit_world_wake(connection: &zbus::Connection, summary: &BrokerCallSummary) {
    let Some(signal) = summary.signal else {
        return;
    };
    let revision = signal.revision.to_string();
    let _ = connection
        .emit_signal(
            None::<&str>,
            OBJECT,
            INTERFACE,
            WORLD_WAKE_SIGNAL,
            &(
                summary.generation.as_ref(),
                revision.as_str(),
                signal.kind.as_str(),
            ),
        )
        .await;
}

#[zbus::interface(name = "com.omnitiler.Planner1")]
impl PlannerEndpoint {
    /// World discovery/bootstrap route. Authenticated same-UID caller that
    /// must also be the current selected trusted-compositor unique owner
    /// (single active adapter, resolved as of the request's receive
    /// position through the intent namespace seam, never from the caller);
    /// alternating same-UID non-owner senders are rejected
    /// before touching backend state, so they can neither read generations
    /// nor reset ordering. Returns the serving generation plus capabilities
    /// with `ready=false` and no applicable desired state. Malformed
    /// discovery requests and authorization failures return bounded in-band
    /// errors bound to the serving generation; only oversize/closed surface
    /// as D-Bus errors. Lock-free: the backend mutex serializes against
    /// world flights, and poison replacement mints a fresh generation
    /// rather than serving partial state. A new producer lifetime
    /// (compositor restart) re-handshakes onto a fresh generation and re-observes
    /// from rev 0; a service restart does the same and
    /// rejects stale reports until re-discovery.
    #[zbus(name = "DiscoverWorld")]
    async fn discover_world(
        &self,
        request: String,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(signal_emitter)] emitter: zbus::object_server::SignalEmitter<'_>,
    ) -> Result<String, PlannerError> {
        let route = BrokerRoute::Discover;
        if request.len() > WORLD_SERVICE_MAX_REQUEST {
            return Err(world_unavailable(
                &self.log,
                route,
                "request-oversize",
                "request exceeds size bound",
            ));
        }
        if emitter.connection().is_closed() {
            return Err(world_unavailable(
                &self.log,
                route,
                "connection-closed",
                "planner serving connection was lost",
            ));
        }
        let Some(caller) = self.authorize_caller(emitter.connection(), &header).await else {
            log_world_rejection(&self.log, route.as_str(), BrokerReason::Unauthorized);
            return Ok(self.world.setup_error_body("unauthorized", "unauthorized"));
        };
        let receipt = match self
            .authorize_trusted_receipt(emitter.connection(), &header, &caller)
            .await
        {
            Ok((_namespace, receipt)) => receipt,
            Err(reason) => {
                log_world_rejection(&self.log, route.as_str(), BrokerReason::from_kind(reason));
                return Ok(self.world.setup_error_body(reason, reason));
            }
        };
        // Test-only commit barrier: park this handler after receipt
        // authorization and before the backend commit so a regression
        // can commit a newer received operation first, deterministically.
        #[cfg(test)]
        {
            let gate = {
                let mut slot = self
                    .discovery_commit_gate
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner());
                match slot.as_ref() {
                    Some(gate) if request.contains(&gate.match_substr) => slot.take(),
                    _ => None,
                }
            };
            if let Some(gate) = gate {
                let _ = gate.entered_tx.send(());
                let _release = gate.release_lock.lock().await;
            }
        }
        // Commit-time revalidation under the backend lock: a stale
        // handshake can never reset a successor's bound session.
        let armed = receipt.is_armed();
        let result = match self.world.discover_call_fenced_armed(
            &request,
            Some(&|| receipt.still_current()),
            armed,
            receipt.ordering_token(),
        ) {
            Ok(Some(call)) => Ok(call),
            Ok(None) => {
                log_world_rejection(
                    &self.log,
                    route.as_str(),
                    BrokerReason::from_kind("not-compositor-owner"),
                );
                return Ok(self
                    .world
                    .setup_error_body("not-compositor-owner", "not-compositor-owner"));
            }
            Err(error) => Err(error),
        };
        let call = check_world_call(&self.log, route, result)?;
        log_world_call(&self.log, &call.summary);
        // Fresh-handshake shortcut reapply (GNOME only): an accepted
        // fresh handshake (never a resume grant or lock arm) claims
        // its backend receipt order synchronously, installs the
        // replay pause overlay with an initial `true` bootstrap to
        // this exact owner (so the binder cannot register before
        // the sweep runs), and spawns the sweep detached; the
        // handshake reply below returns without awaiting it. A
        // refused or failed sweep logs fixed tokens inside the
        // dispatch and never changes this reply; its finisher
        // unicasts the then-current lease state instead.
        let fresh_handshake = self.world.host() == Host::Gnome
            && call.summary.reason.is_none()
            && call.summary.outcome == BrokerOutcome::Handshake
            && !call.summary.resume_grant;
        let mut replay_started = false;
        if fresh_handshake {
            replay_started = super::shortcut_preimage::begin_reapply_after_handshake(
                self,
                receipt,
                emitter.connection(),
                &caller,
            )
            .await;
        }
        // Joining-compositor bootstrap (GN2): an accepted handshake or
        // resume grant unicasts the current pause state to this exact
        // sender, under the lease emission lock, before the reply is
        // returned. Settings, lifecycle hints, and every refusal never
        // bootstrap: success outcomes carry no `reason`, and the resume
        // arm is the typed `resume_grant` discriminator minted at the
        // resume site, never a re-parse of reply bytes. Fresh
        // handshakes already bootstrapped `true` above as replay
        // holders, so the plain lease-state bootstrap is skipped for
        // them (falling back to it only when no replay path exists).
        let joining = self.world.host() == Host::Gnome
            && call.summary.reason.is_none()
            && (call.summary.outcome == BrokerOutcome::Handshake || call.summary.resume_grant);
        if joining
            && !replay_started
            && !self
                .capture_pause
                .emit_current_to(emitter.connection(), &caller)
                .await
        {
            // Best-effort like `WorldWake`: a failed send never
            // changes the bound reply, but a lost bootstrap stays
            // observable (fixed tokens only, never payload bytes).
            self.log.log(
                Level::Warn,
                Event::BrokerFault,
                &[
                    Field::text(FieldKey::Op, "discover-world"),
                    Field::text(FieldKey::Reason, "capture-pause-bootstrap-failed"),
                ],
            );
        }
        Ok(call.body)
    }

    /// World capture/actuator route. Bounded non-queuing single-flight with
    /// same-UID verification plus the current-selected-owner check (single live
    /// sender; see [`PlannerEndpoint::discover_world`]), connection-loss,
    /// and reply-size checks. A delayed reply or request from a superseded
    /// generation or a non-owner sender can never reset ordering: generation
    /// binding rejects before evaluation and the owner check rejects before
    /// any state access. Authorized calls evaluate one broker capture
    /// envelope against the sole broker: watermark binding, redelivery
    /// replay, broker-owned sequencing, then the parked FIFO followed by the
    /// optional `inlineCommands` batch in input order inside one prepared
    /// capture. Accepted/duplicate/consumed outcomes return the bound reply
    /// (including one positional `inlineResults` row per nonempty inline
    /// entry), core rejections return bounded in-band errors, and only
    /// oversize replies fail closed as `Unavailable`. Diagnostics use the
    /// broker's typed summary and never echo payload bytes. An accepted
    /// capture best-effort emits `WorldWake`/`presentation-updated`.
    #[zbus(name = "DescribeWorld")]
    async fn describe_world(
        &self,
        request: String,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(signal_emitter)] emitter: zbus::object_server::SignalEmitter<'_>,
    ) -> Result<String, PlannerError> {
        let route = BrokerRoute::Capture;
        let Some(guard) = self.world.try_acquire_guard() else {
            return Err(world_unavailable(
                &self.log,
                route,
                "busy",
                "planner is busy",
            ));
        };
        if request.len() > WORLD_SERVICE_MAX_REQUEST {
            drop(guard);
            return Err(world_unavailable(
                &self.log,
                route,
                "request-oversize",
                "request exceeds size bound",
            ));
        }
        if emitter.connection().is_closed() {
            drop(guard);
            return Err(world_unavailable(
                &self.log,
                route,
                "connection-closed",
                "planner serving connection was lost",
            ));
        }
        let Some(caller) = self.authorize_caller(emitter.connection(), &header).await else {
            drop(guard);
            log_world_rejection(&self.log, route.as_str(), BrokerReason::Unauthorized);
            return Ok(self.world.error_body("unauthorized", "unauthorized"));
        };
        let receipt = match self
            .authorize_trusted_receipt(emitter.connection(), &header, &caller)
            .await
        {
            Ok((_namespace, receipt)) => receipt,
            Err(reason) => {
                drop(guard);
                log_world_rejection(&self.log, route.as_str(), BrokerReason::from_kind(reason));
                return Ok(self.world.error_body(reason, reason));
            }
        };
        // Commit-time revalidation under the backend lock (see
        // `discover_world`): the capture applies only if the receipt
        // owner is still the selected owner at the commit point.
        let armed = receipt.is_armed();
        let result = match self.world.evaluate_capture_call_fenced_armed(
            &request,
            Some(&|| receipt.still_current()),
            armed,
        ) {
            Ok(Some(call)) => Ok(call),
            Ok(None) => {
                drop(guard);
                log_world_rejection(
                    &self.log,
                    route.as_str(),
                    BrokerReason::from_kind("not-compositor-owner"),
                );
                return Ok(self
                    .world
                    .error_body("not-compositor-owner", "not-compositor-owner"));
            }
            Err(error) => Err(error),
        };
        drop(guard);
        let call = check_world_call(&self.log, route, result)?;
        log_world_call(&self.log, &call.summary);
        emit_world_wake(emitter.connection(), &call.summary).await;
        Ok(call.body)
    }

    /// External command queue route. Same-UID only (independent
    /// query/command role): presenting clients file commands here without
    /// actuating anything themselves. The client namespace binds the
    /// authenticated sender. No trusted-owner gate, no capture-lock
    /// contention: short broker critical section only. The command waits for
    /// the next fresh actuator capture, which drains the parked FIFO in order
    /// before any capture-local inline batch; duplicates at or below the
    /// per-sender per-client high-water never re-execute. Malformed requests
    /// and authorization failures return bounded in-band errors; only
    /// oversize/closed surface as D-Bus errors. A newly queued command
    /// best-effort emits
    /// `WorldWake`/`command-queued` so the actuator sends a fresh capture.
    #[zbus(name = "QueueWorldCommand")]
    async fn queue_world_command(
        &self,
        request: String,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(signal_emitter)] emitter: zbus::object_server::SignalEmitter<'_>,
    ) -> Result<String, PlannerError> {
        let route = BrokerRoute::Queue;
        if request.len() > WORLD_SERVICE_MAX_REQUEST {
            return Err(world_unavailable(
                &self.log,
                route,
                "request-oversize",
                "request exceeds size bound",
            ));
        }
        if emitter.connection().is_closed() {
            return Err(world_unavailable(
                &self.log,
                route,
                "connection-closed",
                "planner serving connection was lost",
            ));
        }
        let Some(caller) = header.sender().map(ToString::to_string) else {
            log_world_rejection(&self.log, route.as_str(), BrokerReason::Unauthorized);
            return Ok(self.world.error_body("unauthorized", "unauthorized"));
        };
        let in_flight = self.world.begin_in_flight_queue(&caller);
        #[cfg(test)]
        self.queue_auth_calls
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if self
            .authorize_caller(emitter.connection(), &header)
            .await
            .is_none()
        {
            drop(in_flight);
            log_world_rejection(&self.log, route.as_str(), BrokerReason::Unauthorized);
            return Ok(self.world.error_body("unauthorized", "unauthorized"));
        }
        #[cfg(test)]
        let test_result_tx = {
            let gate = self
                .queue_auth_gate
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .take();
            if let Some(gate) = gate {
                let _ = gate.entered_tx.send(());
                let _release = gate.release_lock.lock().await;
                gate.result_tx.clone()
            } else {
                None
            }
        };
        let result = match self.world.commit_in_flight_queue_call(in_flight, &request) {
            Ok(Some(call)) => Ok(call),
            Ok(None) => {
                log_world_rejection(&self.log, route.as_str(), BrokerReason::Unauthorized);
                let body = self.world.error_body("unauthorized", "unauthorized");
                #[cfg(test)]
                if let Some(tx) = test_result_tx {
                    let _ = tx.send(body.clone());
                }
                return Ok(body);
            }
            Err(error) => Err(error),
        };
        let call = check_world_call(&self.log, route, result)?;
        #[cfg(test)]
        if let Some(tx) = test_result_tx {
            let _ = tx.send(call.body.clone());
        }
        log_world_call(&self.log, &call.summary);
        emit_world_wake(emitter.connection(), &call.summary).await;
        Ok(call.body)
    }

    /// Command result route. Same-UID only: the issuing client collects the
    /// terminal outcome of its filed command. `pending` while queued or
    /// undispatched; `ready` (with the core result) or `failed` (with the
    /// explicit rejection kind/message) once the world verdict lands,
    /// re-served while remembered; `duplicate` after bounded eviction;
    /// unknown-command rejection for anything else. The client namespace
    /// binds the authenticated sender, so one sender can never collect
    /// another's results. Never re-executes, never touches the engine.
    #[zbus(name = "TakeCommandResult")]
    async fn take_command_result(
        &self,
        request: String,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(signal_emitter)] emitter: zbus::object_server::SignalEmitter<'_>,
    ) -> Result<String, PlannerError> {
        let route = BrokerRoute::Take;
        if request.len() > WORLD_SERVICE_MAX_REQUEST {
            return Err(world_unavailable(
                &self.log,
                route,
                "request-oversize",
                "request exceeds size bound",
            ));
        }
        if emitter.connection().is_closed() {
            return Err(world_unavailable(
                &self.log,
                route,
                "connection-closed",
                "planner serving connection was lost",
            ));
        }
        let Some(caller) = self.authorize_caller(emitter.connection(), &header).await else {
            log_world_rejection(&self.log, route.as_str(), BrokerReason::Unauthorized);
            return Ok(self.world.error_body("unauthorized", "unauthorized"));
        };
        let call = check_world_call(
            &self.log,
            route,
            self.world.take_result_call(&caller, &request),
        )?;
        log_world_call(&self.log, &call.summary);
        Ok(call.body)
    }

    /// Presentation query route. Same-UID only: any client reads the cached
    /// accepted presentation (snapshot plus presentation, no transfers,
    /// effects, terminal results, settlements, or warp desires). Rejects
    /// not-ready before the first accepted capture. Never touches the
    /// engine and never actuates.
    #[zbus(name = "ReadWorldPresentation")]
    async fn read_world_presentation(
        &self,
        request: String,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(signal_emitter)] emitter: zbus::object_server::SignalEmitter<'_>,
    ) -> Result<String, PlannerError> {
        let route = BrokerRoute::Read;
        if request.len() > WORLD_SERVICE_MAX_REQUEST {
            return Err(world_unavailable(
                &self.log,
                route,
                "request-oversize",
                "request exceeds size bound",
            ));
        }
        if emitter.connection().is_closed() {
            return Err(world_unavailable(
                &self.log,
                route,
                "connection-closed",
                "planner serving connection was lost",
            ));
        }
        if self
            .authorize_caller(emitter.connection(), &header)
            .await
            .is_none()
        {
            log_world_rejection(&self.log, route.as_str(), BrokerReason::Unauthorized);
            return Ok(self.world.error_body("unauthorized", "unauthorized"));
        }
        let call = check_world_call(
            &self.log,
            route,
            self.world.read_presentation_call(&request),
        )?;
        log_world_call(&self.log, &call.summary);
        Ok(call.body)
    }

    /// External wait route. Same authentication as the capture/discovery
    /// routes (same-UID plus the current selected trusted owner as the single
    /// active adapter, resolved as of the request's receive position on the
    /// armed serving path); the generation and producer lifetime additionally
    /// bind inside the broker. The call parks while idle and completes on
    /// queued work (`wake`), supersession (`superseded`), or the idle
    /// server lease (`lease`, cursor unchanged). It never takes the
    /// capture single-flight lock and never touches the engine: the
    /// follow-up capture drains. Malformed requests and authorization
    /// failures return bounded in-band errors; only oversize/closed surface
    /// as D-Bus errors.
    #[zbus(name = "WaitWorldWake")]
    async fn wait_world_wake(
        &self,
        request: String,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(signal_emitter)] emitter: zbus::object_server::SignalEmitter<'_>,
    ) -> Result<String, PlannerError> {
        let route = BrokerRoute::Wait;
        if request.len() > WORLD_SERVICE_MAX_REQUEST {
            return Err(world_unavailable(
                &self.log,
                route,
                "request-oversize",
                "request exceeds size bound",
            ));
        }
        if emitter.connection().is_closed() {
            return Err(world_unavailable(
                &self.log,
                route,
                "connection-closed",
                "planner serving connection was lost",
            ));
        }
        let Some(caller) = self.authorize_caller(emitter.connection(), &header).await else {
            log_world_rejection(&self.log, route.as_str(), BrokerReason::Unauthorized);
            return Ok(self.world.error_body("unauthorized", "unauthorized"));
        };
        let receipt = match self
            .authorize_trusted_receipt(emitter.connection(), &header, &caller)
            .await
        {
            Ok((_namespace, receipt)) => receipt,
            Err(reason) => {
                log_world_rejection(&self.log, route.as_str(), BrokerReason::from_kind(reason));
                return Ok(self.world.error_body(reason, reason));
            }
        };
        let (generation, lifetime, nonce, cursor) =
            match crate::world_broker::parse_wait_request(&request) {
                Ok(parsed) => parsed,
                Err((kind, message)) => {
                    log_world_rejection(&self.log, route.as_str(), BrokerReason::from_kind(kind));
                    return Ok(self.world.error_body(kind, message));
                }
            };
        // The parked wait retains the receipt fence: registration and
        // every parked poll revalidate it under the backend lock, so
        // a superseded owner cannot keep or take wait authority.
        let call = self
            .world
            .wait_for_wake_call_fenced(
                lifetime,
                generation,
                nonce,
                cursor,
                receipt.into_validator(),
            )
            .await;
        let call = check_world_call(&self.log, route, Ok(call))?;
        log_world_call(&self.log, &call.summary);
        Ok(call.body)
    }

    /// Opaque-intent read route. Authenticated same-UID caller that must also
    /// be the current selected trusted owner; the namespace is derived from the serving
    /// bus, never from the caller. Returns the stored opaque snapshot, a
    /// degraded empty reply when the content is missing or unusable (the old
    /// v1 membership body degrades as corrupt with no conversion), or an
    /// in-band rejection for authorization and request failures. Only an
    /// oversize body or reply fails closed as `Unavailable`.
    #[zbus(name = "ReadFloatIntent")]
    async fn read_float_intent(
        &self,
        request: String,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(signal_emitter)] emitter: zbus::object_server::SignalEmitter<'_>,
    ) -> Result<String, PlannerError> {
        use crate::float_intent_store::{
            intent_rejection, parse_read_request, read_degraded_reply, read_ok_reply,
        };
        let (guard, sender) = match admit_intent_call(
            self,
            &self.intent_lock,
            request.len(),
            &header,
            emitter.connection(),
            "intent",
            "read",
        )
        .await
        {
            IntentAdmission::Admitted { _guard, sender } => (_guard, sender),
            IntentAdmission::Reject => return Ok(intent_rejection("-", "unauthorized")),
            IntentAdmission::Fail(error) => return Err(error),
        };
        // Emits the terminal structured outcome after the intent lock
        // releases, then returns the in-band reply. The closure deliberately
        // has no correlation parameter: logging never sees wire ids.
        let log = self.log.clone();
        let finish = |guard: async_lock::MutexGuard<'_, ()>,
                      outcome: &'static str,
                      returned: Option<usize>,
                      reason: Option<&'static str>,
                      reply: String| {
            drop(guard);
            log.persistence_outcome("intent", "read", outcome, returned, reason);
            reply
        };
        let parsed = match parse_read_request(&request) {
            Ok(parsed) => parsed,
            Err(error) => {
                let reply = intent_rejection(&error.correlation, error.reason);
                return Ok(finish(guard, error.reason, None, Some(error.reason), reply));
            }
        };
        let namespace = match self
            .authorize_trusted_sender(emitter.connection(), &header, &sender)
            .await
        {
            Ok(namespace) => namespace,
            Err("not-compositor-owner") => {
                let reply = intent_rejection(&parsed.correlation, "not-compositor-owner");
                return Ok(finish(
                    guard,
                    "rejected",
                    None,
                    Some("not-compositor-owner"),
                    reply,
                ));
            }
            Err(reason) => {
                let reply = read_degraded_reply(&parsed.correlation, reason);
                return Ok(finish(guard, "degraded", Some(0), Some(reason), reply));
            }
        };
        let Some(store) = &self.intent_store else {
            let reply = read_degraded_reply(&parsed.correlation, "namespace-unavailable");
            return Ok(finish(
                guard,
                "degraded",
                Some(0),
                Some("namespace-unavailable"),
                reply,
            ));
        };
        let read = store.read_membership(&namespace);
        let (outcome, returned, reason, reply) = match read.degraded {
            None => (
                "ok",
                read.records.len(),
                None,
                read_ok_reply(&parsed.correlation, &read.records, read.stored),
            ),
            Some(reason) => (
                "degraded",
                0,
                Some(reason),
                read_degraded_reply(&parsed.correlation, reason),
            ),
        };
        if reply.len() > INTENT_MAX_REPLY_BYTES {
            drop(guard);
            log.persistence_outcome(
                "intent",
                "read",
                "unavailable",
                None,
                Some("reply-oversize"),
            );
            return Err(PlannerError::Unavailable(
                "reply exceeds size bound".to_owned(),
            ));
        }
        Ok(finish(guard, outcome, Some(returned), reason, reply))
    }

    /// Opaque-intent write route. Same authentication and namespace rules as
    /// the read route. Persists the full opaque snapshot (empty `records`
    /// clears); a write failure retains the previous local intent and the
    /// next settled update rewrites. Replies mirror the read route outcomes
    /// with `stored` and `rejected`/`unavailable` failure shapes. The store
    /// never interprets inner `data` JSON.
    #[zbus(name = "WriteFloatIntent")]
    async fn write_float_intent(
        &self,
        request: String,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(signal_emitter)] emitter: zbus::object_server::SignalEmitter<'_>,
    ) -> Result<String, PlannerError> {
        use crate::float_intent_store::{
            intent_rejection, parse_write_request, write_failed_reply, write_stored_reply,
        };
        let (guard, sender) = match admit_intent_call(
            self,
            &self.intent_lock,
            request.len(),
            &header,
            emitter.connection(),
            "intent",
            "write",
        )
        .await
        {
            IntentAdmission::Admitted { _guard, sender } => (_guard, sender),
            IntentAdmission::Reject => return Ok(intent_rejection("-", "unauthorized")),
            IntentAdmission::Fail(error) => return Err(error),
        };
        // Emits the terminal structured outcome after the intent lock
        // releases. The closure deliberately has no correlation parameter.
        let log = self.log.clone();
        let finish = |guard: async_lock::MutexGuard<'_, ()>,
                      outcome: &'static str,
                      stored: Option<usize>,
                      reason: Option<&'static str>,
                      reply: String| {
            drop(guard);
            log.persistence_outcome("intent", "write", outcome, stored, reason);
            reply
        };
        let parsed = match parse_write_request(&request) {
            Ok(parsed) => parsed,
            Err(error) => {
                let reply = if error.reason == "invalid-members" {
                    write_failed_reply(&error.correlation, "rejected", error.reason)
                } else {
                    intent_rejection(&error.correlation, error.reason)
                };
                return Ok(finish(guard, "rejected", None, Some(error.reason), reply));
            }
        };
        let namespace = match self
            .authorize_trusted_sender(emitter.connection(), &header, &sender)
            .await
        {
            Ok(namespace) => namespace,
            Err("not-compositor-owner") => {
                let reply = intent_rejection(&parsed.correlation, "not-compositor-owner");
                return Ok(finish(
                    guard,
                    "rejected",
                    None,
                    Some("not-compositor-owner"),
                    reply,
                ));
            }
            Err(reason) => {
                let reply = write_failed_reply(&parsed.correlation, "unavailable", reason);
                return Ok(finish(guard, "unavailable", None, Some(reason), reply));
            }
        };
        let (outcome, stored, reason, reply) = match &self.intent_store {
            None => (
                "unavailable",
                None,
                Some("namespace-unavailable"),
                write_failed_reply(&parsed.correlation, "unavailable", "namespace-unavailable"),
            ),
            Some(store) => match store.write_records(&namespace, &parsed.records) {
                Ok(stored) => (
                    "stored",
                    Some(stored),
                    None,
                    write_stored_reply(&parsed.correlation, stored),
                ),
                Err(reason) => {
                    let outcome = if reason == "invalid-members" {
                        "rejected"
                    } else {
                        "unavailable"
                    };
                    (
                        outcome,
                        None,
                        Some(reason),
                        write_failed_reply(&parsed.correlation, outcome, reason),
                    )
                }
            },
        };
        if reply.len() > INTENT_MAX_REPLY_BYTES {
            drop(guard);
            log.persistence_outcome(
                "intent",
                "write",
                "unavailable",
                None,
                Some("reply-oversize"),
            );
            return Err(PlannerError::Unavailable(
                "reply exceeds size bound".to_owned(),
            ));
        }
        Ok(finish(guard, outcome, stored, reason, reply))
    }

    /// Native-preimage read route. Same authentication and namespace rules
    /// as the opaque-intent read route, on the separate preimage slot.
    /// Returns the stored snapshot, a degraded empty reply when the content
    /// is missing or unusable, or an in-band rejection for authorization and
    /// request failures. Only an oversize body or reply fails closed as
    /// `Unavailable`.
    #[zbus(name = "ReadNativePreimage")]
    async fn read_native_preimage(
        &self,
        request: String,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(signal_emitter)] emitter: zbus::object_server::SignalEmitter<'_>,
    ) -> Result<String, PlannerError> {
        use crate::native_preimage_store::{
            parse_read_preimage_request, preimage_degraded_reply, preimage_ok_reply,
            preimage_rejection,
        };
        let (guard, sender) = match admit_intent_call(
            self,
            &self.preimage_lock,
            request.len(),
            &header,
            emitter.connection(),
            "preimage",
            "read",
        )
        .await
        {
            IntentAdmission::Admitted { _guard, sender } => (_guard, sender),
            IntentAdmission::Reject => return Ok(preimage_rejection("-", "unauthorized")),
            IntentAdmission::Fail(error) => return Err(error),
        };
        // Emits the terminal structured outcome after the intent lock
        // releases. The closure deliberately has no correlation parameter.
        let log = self.log.clone();
        let finish = |guard: async_lock::MutexGuard<'_, ()>,
                      outcome: &'static str,
                      returned: Option<usize>,
                      reason: Option<&'static str>,
                      reply: String| {
            drop(guard);
            log.persistence_outcome("preimage", "read", outcome, returned, reason);
            reply
        };
        let parsed = match parse_read_preimage_request(&request) {
            Ok(parsed) => parsed,
            Err(error) => {
                let reply = preimage_rejection(&error.correlation, error.reason);
                return Ok(finish(guard, error.reason, None, Some(error.reason), reply));
            }
        };
        let namespace = match self
            .authorize_trusted_sender(emitter.connection(), &header, &sender)
            .await
        {
            Ok(namespace) => namespace,
            Err("not-compositor-owner") => {
                let reply = preimage_rejection(&parsed.correlation, "not-compositor-owner");
                return Ok(finish(
                    guard,
                    "rejected",
                    None,
                    Some("not-compositor-owner"),
                    reply,
                ));
            }
            Err(reason) => {
                let reply = preimage_degraded_reply(&parsed.correlation, reason);
                return Ok(finish(guard, "degraded", Some(0), Some(reason), reply));
            }
        };
        let Some(store) = &self.preimage_store else {
            let reply = preimage_degraded_reply(&parsed.correlation, "namespace-unavailable");
            return Ok(finish(
                guard,
                "degraded",
                Some(0),
                Some("namespace-unavailable"),
                reply,
            ));
        };
        let read = store.read_preimages(&namespace);
        let (outcome, returned, reason, reply) = match read.degraded {
            None => (
                "ok",
                read.records.len(),
                None,
                preimage_ok_reply(&parsed.correlation, &read.records, read.stored),
            ),
            Some(reason) => (
                "degraded",
                0,
                Some(reason),
                preimage_degraded_reply(&parsed.correlation, reason),
            ),
        };
        if reply.len() > INTENT_MAX_REPLY_BYTES {
            drop(guard);
            log.persistence_outcome(
                "preimage",
                "read",
                "unavailable",
                None,
                Some("reply-oversize"),
            );
            return Err(PlannerError::Unavailable(
                "reply exceeds size bound".to_owned(),
            ));
        }
        Ok(finish(guard, outcome, Some(returned), reason, reply))
    }

    /// Native-preimage write route. Same authentication and namespace rules
    /// as the opaque-intent write route, on the separate preimage slot.
    /// Persists the full snapshot (empty `records` clears); a write failure
    /// retains the previous local preimages. Replies mirror the read route
    /// outcomes with `stored` and `rejected`/`unavailable` failure shapes.
    #[zbus(name = "WriteNativePreimage")]
    async fn write_native_preimage(
        &self,
        request: String,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(signal_emitter)] emitter: zbus::object_server::SignalEmitter<'_>,
    ) -> Result<String, PlannerError> {
        use crate::native_preimage_store::{
            parse_write_preimage_request_for_host, preimage_failed_reply, preimage_rejection,
            preimage_stored_reply,
        };
        let (guard, sender) = match admit_intent_call(
            self,
            &self.preimage_lock,
            request.len(),
            &header,
            emitter.connection(),
            "preimage",
            "write",
        )
        .await
        {
            IntentAdmission::Admitted { _guard, sender } => (_guard, sender),
            IntentAdmission::Reject => return Ok(preimage_rejection("-", "unauthorized")),
            IntentAdmission::Fail(error) => return Err(error),
        };
        // Emits the terminal structured outcome after the intent lock
        // releases. The closure deliberately has no correlation parameter.
        let log = self.log.clone();
        let finish = |guard: async_lock::MutexGuard<'_, ()>,
                      outcome: &'static str,
                      stored: Option<usize>,
                      reason: Option<&'static str>,
                      reply: String| {
            drop(guard);
            log.persistence_outcome("preimage", "write", outcome, stored, reason);
            reply
        };
        let parsed = match parse_write_preimage_request_for_host(&request, self.world.host()) {
            Ok(parsed) => parsed,
            Err(error) => {
                let reply = if error.reason == "invalid-members" {
                    preimage_failed_reply(&error.correlation, "rejected", error.reason)
                } else {
                    preimage_rejection(&error.correlation, error.reason)
                };
                return Ok(finish(guard, "rejected", None, Some(error.reason), reply));
            }
        };
        let namespace = match self
            .authorize_trusted_sender(emitter.connection(), &header, &sender)
            .await
        {
            Ok(namespace) => namespace,
            Err("not-compositor-owner") => {
                let reply = preimage_rejection(&parsed.correlation, "not-compositor-owner");
                return Ok(finish(
                    guard,
                    "rejected",
                    None,
                    Some("not-compositor-owner"),
                    reply,
                ));
            }
            Err(reason) => {
                let reply = preimage_failed_reply(&parsed.correlation, "unavailable", reason);
                return Ok(finish(guard, "unavailable", None, Some(reason), reply));
            }
        };
        let (outcome, stored, reason, reply) = match &self.preimage_store {
            None => (
                "unavailable",
                None,
                Some("namespace-unavailable"),
                preimage_failed_reply(&parsed.correlation, "unavailable", "namespace-unavailable"),
            ),
            Some(store) => match store.write_preimages(&namespace, &parsed.records) {
                Ok(stored) => (
                    "stored",
                    Some(stored),
                    None,
                    preimage_stored_reply(&parsed.correlation, stored),
                ),
                Err(reason) => {
                    let outcome = if reason == "invalid-members" {
                        "rejected"
                    } else {
                        "unavailable"
                    };
                    (
                        outcome,
                        None,
                        Some(reason),
                        preimage_failed_reply(&parsed.correlation, outcome, reason),
                    )
                }
            },
        };
        if reply.len() > INTENT_MAX_REPLY_BYTES {
            drop(guard);
            log.persistence_outcome(
                "preimage",
                "write",
                "unavailable",
                None,
                Some("reply-oversize"),
            );
            return Err(PlannerError::Unavailable(
                "reply exceeds size bound".to_owned(),
            ));
        }
        Ok(finish(guard, outcome, stored, reason, reply))
    }

    /// Read summary schema v1 of the accepted typed world. Any authorized
    /// same-UID caller may read it; actuator ownership is not required.
    /// The snapshot is empty until the first ready capture. No projection
    /// bytes or host identities leave this read-only endpoint.
    #[zbus(name = "GetSanitizedWorldSummary")]
    async fn get_sanitized_world_summary(
        &self,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(signal_emitter)] emitter: zbus::object_server::SignalEmitter<'_>,
    ) -> Result<String, PlannerError> {
        if self
            .authorize_caller(emitter.connection(), &header)
            .await
            .is_none()
        {
            log_world_rejection(
                &self.log,
                "get-sanitized-world-summary",
                BrokerReason::Unauthorized,
            );
            return Err(PlannerError::Unauthorized);
        }
        self.world.sanitized_world_summary().map_err(|_| {
            self.log.log(
                Level::Warn,
                Event::BrokerFault,
                &[
                    Field::text(FieldKey::Op, "get-sanitized-world-summary"),
                    Field::text(FieldKey::Reason, "snapshot-unavailable"),
                ],
            );
            PlannerError::Unavailable("world summary unavailable".to_owned())
        })
    }

    /// GNOME adapter signal: emitted when the capture-paused state
    /// flips (`true` on arm, `false` on end/disconnect/expiry).
    #[zbus(signal)]
    pub(super) async fn capture_pause_changed(
        emitter: zbus::object_server::SignalEmitter<'_>,
        paused: bool,
    ) -> zbus::Result<()>;

    /// Capture-pause begin route. Same-UID authentication runs first
    /// (an unauthorized caller learns nothing about accepted values).
    /// On KDE the route then answers `UnsupportedOperation`: a KDE
    /// pause only means something if it blocks KGlobalAccel
    /// shortcuts, and no such native block exists in this slice, so
    /// returning `direct` would claim an effect that never happens.
    /// On GNOME the wire arguments (`lease_id` nonzero, `ttl_ms` in
    /// `1..=10_000`) are validated next, then the claimed
    /// `client_pid` is verified
    /// against `GetConnectionUnixProcessID` for the authenticated
    /// sender: a mismatch or a failed lookup is `Unauthorized`. The
    /// lease binds that sender; a competing live lease is `Busy` and
    /// re-beginning the same sender+lease renews in place. Linux
    /// capture is direct, so the reply mode is always `direct`; on
    /// GNOME the false-to-true transition emits
    /// `CapturePauseChanged(true)`. The lease fails open on End,
    /// sender disconnect, or TTL expiry (see `capture_pause`).
    #[zbus(name = "BeginCapturePause")]
    async fn begin_capture_pause(
        &self,
        client_pid: u32,
        lease_id: u64,
        ttl_ms: u32,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(signal_emitter)] emitter: zbus::object_server::SignalEmitter<'_>,
    ) -> Result<String, CapturePauseError> {
        const OP: &str = "begin-capture-pause";
        if emitter.connection().is_closed() {
            log_capture_rejection(&self.log, OP, "connection-closed");
            return Err(CapturePauseError::Unavailable);
        }
        let Some(sender) = self.authorize_caller(emitter.connection(), &header).await else {
            log_capture_rejection(&self.log, OP, "unauthorized");
            return Err(CapturePauseError::Unauthorized);
        };
        if self.world.host() != Host::Gnome {
            log_capture_rejection(&self.log, OP, "unsupported-operation");
            return Err(CapturePauseError::UnsupportedOperation);
        }
        if let Err(error) = validate_capture_pause_lease_id(lease_id)
            .and_then(|()| validate_capture_pause_ttl(ttl_ms))
        {
            log_capture_rejection(&self.log, OP, error.reason());
            return Err(error);
        }
        if self.sender_disconnected(emitter.connection(), &sender) {
            log_capture_rejection(&self.log, OP, "unauthorized");
            return Err(CapturePauseError::Unauthorized);
        }
        match query_connection_pid(emitter.connection(), &sender).await {
            Some(pid) if pid == client_pid => {}
            _ => {
                log_capture_rejection(&self.log, OP, "pid-mismatch");
                return Err(CapturePauseError::Unauthorized);
            }
        }
        let sender_disconnected = || self.sender_disconnected(emitter.connection(), &sender);
        match self
            .capture_pause
            .begin(
                emitter.connection(),
                &sender,
                lease_id,
                ttl_ms,
                &sender_disconnected,
            )
            .await
        {
            Ok(mode) => Ok(mode.to_owned()),
            Err(error) => {
                log_capture_rejection(&self.log, OP, error.reason());
                Err(error)
            }
        }
    }

    /// Capture-pause renew route. Same-UID authentication, then the
    /// wire arguments, then the exact bound sender+lease must be live:
    /// foreign, stale, or expired leases are `StaleLease` (an expired
    /// lease is released here and never resurrected).
    #[zbus(name = "RenewCapturePause")]
    async fn renew_capture_pause(
        &self,
        lease_id: u64,
        ttl_ms: u32,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(signal_emitter)] emitter: zbus::object_server::SignalEmitter<'_>,
    ) -> Result<(), CapturePauseError> {
        const OP: &str = "renew-capture-pause";
        if emitter.connection().is_closed() {
            log_capture_rejection(&self.log, OP, "connection-closed");
            return Err(CapturePauseError::Unavailable);
        }
        let Some(sender) = self.authorize_caller(emitter.connection(), &header).await else {
            log_capture_rejection(&self.log, OP, "unauthorized");
            return Err(CapturePauseError::Unauthorized);
        };
        if self.world.host() != Host::Gnome {
            log_capture_rejection(&self.log, OP, "unsupported-operation");
            return Err(CapturePauseError::UnsupportedOperation);
        }
        if let Err(error) = validate_capture_pause_lease_id(lease_id)
            .and_then(|()| validate_capture_pause_ttl(ttl_ms))
        {
            log_capture_rejection(&self.log, OP, error.reason());
            return Err(error);
        }
        match self
            .capture_pause
            .renew(emitter.connection(), &sender, lease_id, ttl_ms)
            .await
        {
            Ok(()) => Ok(()),
            Err(error) => {
                log_capture_rejection(&self.log, OP, error.reason());
                Err(error)
            }
        }
    }

    /// Capture-pause end route. Same-UID authentication, then the
    /// exact bound sender+lease is released immediately; anything
    /// else is `StaleLease` and never touches a live foreign lease.
    #[zbus(name = "EndCapturePause")]
    async fn end_capture_pause(
        &self,
        lease_id: u64,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(signal_emitter)] emitter: zbus::object_server::SignalEmitter<'_>,
    ) -> Result<(), CapturePauseError> {
        const OP: &str = "end-capture-pause";
        if emitter.connection().is_closed() {
            log_capture_rejection(&self.log, OP, "connection-closed");
            return Err(CapturePauseError::Unavailable);
        }
        let Some(sender) = self.authorize_caller(emitter.connection(), &header).await else {
            log_capture_rejection(&self.log, OP, "unauthorized");
            return Err(CapturePauseError::Unauthorized);
        };
        if self.world.host() != Host::Gnome {
            log_capture_rejection(&self.log, OP, "unsupported-operation");
            return Err(CapturePauseError::UnsupportedOperation);
        }
        if let Err(error) = validate_capture_pause_lease_id(lease_id) {
            log_capture_rejection(&self.log, OP, error.reason());
            return Err(error);
        }
        match self
            .capture_pause
            .end(emitter.connection(), &sender, lease_id)
            .await
        {
            Ok(()) => Ok(()),
            Err(error) => {
                log_capture_rejection(&self.log, OP, error.reason());
                Err(error)
            }
        }
    }

    /// Restore the shortcut ledger only for the authenticated GNOME Shell owner.
    #[zbus(name = "RestoreShortcutPreimage")]
    async fn restore_shortcut_preimage(
        &self,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(signal_emitter)] emitter: zbus::object_server::SignalEmitter<'_>,
    ) -> Result<(), super::shortcut_preimage::ShortcutPreimageError> {
        super::shortcut_preimage::handle_restore_shortcut_preimage(
            self,
            &header,
            emitter.connection(),
        )
        .await
    }

    /// Diagnostics control: switch this serving lifetime's broker log
    /// threshold. The existing fail-closed same-UID authorization runs before
    /// the level string is validated, so an unauthorized caller always sees
    /// `Unauthorized` and never learns which values are accepted. Exactly
    /// `info` and `debug` are accepted; anything else returns the standard
    /// D-Bus `InvalidArgs`. The change is in-memory only and the next service
    /// lifetime resets to its startup threshold.
    #[zbus(name = "SetLogLevel")]
    async fn set_log_level(
        &self,
        level: String,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(signal_emitter)] emitter: zbus::object_server::SignalEmitter<'_>,
    ) -> Result<String, SetLogLevelError> {
        if self
            .authorize_caller(emitter.connection(), &header)
            .await
            .is_none()
        {
            log_world_rejection(&self.log, "set-log-level", BrokerReason::Unauthorized);
            return Err(SetLogLevelError::Unauthorized);
        }
        let applied = match level.as_str() {
            "info" => Level::Info,
            "debug" => Level::Debug,
            _ => return Err(SetLogLevelError::InvalidArgs),
        };
        self.log.set_level(applied);
        Ok(applied.token().to_owned())
    }

    /// Diagnostics health snapshot (S1 Linux envelope). Same-UID
    /// authorization first, exactly like `GetSanitizedWorldSummary` (no
    /// compositor ownership is required of the caller), then the
    /// tied-owner snapshot from [`crate::health`]: daemon version, the
    /// live log level, and - GNOME only - the connected selected
    /// owner's `ShellVersion`, UID-verified and fenced to this request
    /// there. `capture_armed`/`workspace_mode`/`host` have no honest
    /// broker source yet and stay omitted. An unrepresentable live log
    /// threshold surfaces as `Planner1.Unavailable`.
    #[zbus(name = "GetHealthSnapshot")]
    async fn get_health_snapshot(
        &self,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(signal_emitter)] emitter: zbus::object_server::SignalEmitter<'_>,
    ) -> Result<String, PlannerError> {
        const OP: &str = "get-health-snapshot";
        if self
            .authorize_caller(emitter.connection(), &header)
            .await
            .is_none()
        {
            log_world_rejection(&self.log, OP, BrokerReason::Unauthorized);
            return Err(PlannerError::Unauthorized);
        }
        let connection = emitter.connection();
        let auth = self.armed_auth(connection);
        let target = auth.and_then(|auth| auth.claim_request(&header));
        match crate::health::health_snapshot_json(
            connection,
            self.world.host(),
            auth.map(|auth| auth.as_ref()),
            target,
            self.log.level(),
            0,
        )
        .await
        {
            Some(snapshot) => Ok(snapshot),
            None => {
                self.log.log(
                    Level::Warn,
                    Event::BrokerFault,
                    &[
                        Field::text(FieldKey::Op, OP),
                        Field::text(FieldKey::Reason, "snapshot-unavailable"),
                    ],
                );
                Err(PlannerError::Unavailable(
                    "health snapshot unavailable".to_owned(),
                ))
            }
        }
    }
}
