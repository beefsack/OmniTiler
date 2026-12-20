//! GN5 selected-owner fencing for the world service boundary:
//! armed fenced discovery/capture commits, receipt-position
//! supersession, owner-loss rotation, ticket invalidation, and the
//! fenced wait constructors. Shared lock plumbing (`run_broker_call`,
//! poison recovery, `coerce_call`) stays in the parent module.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use super::{
    ClearPoison as _, DiscoveryOrder, KIND_REQUEST_SUPERSEDED, WAIT_LEASE_MS,
    WORLD_SERVICE_MAX_REQUEST, WorldService, WorldWaitCall,
};
use crate::host::Host;
use crate::world_broker::{
    BrokerCall, BrokerCallSummary, BrokerError, BrokerOutcome, BrokerReason, BrokerRoute,
    WorldBroker,
};
use crate::world_service::WorldServiceError;

impl WorldService {
    /// Fenced discovery commit: `fence` is consulted under the backend
    /// lock immediately before the broker runs, so a commit authorized
    /// at receipt can never land after the authority it relied on has
    /// been superseded (and the bound session torn down under the same
    /// lock). `Ok(None)` means the fence refused and no broker state
    /// changed; the caller renders its own rejection body.
    /// Armed fenced discovery commit: `armed` is the receipt's armed
    /// verdict, consulted together with `fence` under the backend
    /// lock. Only an armed commit on the selected GNOME host may
    /// enter the lifecycle arms; unarmed entry (including direct
    /// calls) refuses them in-band. `order` carries the armed
    /// receipt's receive position: on the GNOME armed path only, an
    /// accepted, strictly-validated binding-changing operation
    /// (`Handshake`/`Lifecycle` outcomes only) records its position
    /// under the backend lock at commit, and an older valid
    /// operation arriving after a newer commit is fenced as
    /// `request-superseded` before the broker runs. Malformed
    /// operations, stale hints, and in-band refusals of decodable
    /// operations never supersede, settings and KDE are unordered,
    /// and unarmed entry carries no position.
    pub(crate) fn discover_call_fenced_armed(
        &self,
        request: &str,
        fence: Option<&dyn Fn() -> bool>,
        armed: bool,
        order: Option<DiscoveryOrder>,
    ) -> std::result::Result<Option<BrokerCall>, WorldServiceError> {
        if request.len() > WORLD_SERVICE_MAX_REQUEST {
            return Err(WorldServiceError::Oversized);
        }
        let Some(order) = order.filter(|_| armed && self.host == Host::Gnome) else {
            return self.run_broker_call_fenced_armed(
                |broker| broker.discover_connection_call_armed(request, armed),
                fence,
            );
        };
        let mut backend = self.lock_backend_recovering_poison();
        if fence.is_some_and(|fence| !fence()) {
            self.backend.clear_poison_if_needed();
            return Ok(None);
        }
        let eligible = backend.broker.discovery_supersession_eligible(request);
        if eligible
            && let Some(horizon) = &backend.discovery_horizon
            && Arc::ptr_eq(&horizon.auth, &order.auth)
            && order.position <= horizon.position
        {
            let body = backend
                .broker
                .setup_error_body(KIND_REQUEST_SUPERSEDED, KIND_REQUEST_SUPERSEDED);
            let call = BrokerCall::new(
                body,
                BrokerCallSummary::rejected(
                    BrokerRoute::Discover,
                    Arc::from(backend.broker.generation()),
                    BrokerReason::RequestSuperseded,
                ),
            );
            self.backend.clear_poison_if_needed();
            return Self::coerce_call(Ok(call), &mut backend).map(Some);
        }
        let outcome = backend
            .broker
            .discover_connection_call_armed(request, armed);
        if matches!(&outcome, Ok(call) if call.summary.outcome == BrokerOutcome::Lifecycle) {
            self.invalidate_in_flight_queue();
        }
        // Record only after the broker outcome is committed in this
        // critical section and only for accepted binding-changing
        // outcomes: malformed, binding-stale, and in-band-refused
        // decodable operations never supersede an earlier receipt.
        let accepted_binding_change = matches!(
            &outcome,
            Ok(call)
                if matches!(
                    call.summary.outcome,
                    BrokerOutcome::Handshake | BrokerOutcome::Lifecycle
                )
        );
        if eligible && accepted_binding_change {
            backend.discovery_horizon =
                Some(DiscoveryOrder::new(Arc::clone(&order.auth), order.position));
        }
        self.backend.clear_poison_if_needed();
        let call = Self::coerce_call(outcome, &mut backend);
        Ok(Some(call?))
    }

    /// Drop the bound producer session after selected trusted-owner
    /// loss or replacement (GNOME only; KDE keeps its transition
    /// semantics). Rotation replaces the broker under a fresh
    /// generation, so every capture, queue, result, and presentation
    /// of the old session is gone and any displaced parked waiter
    /// completes immediately with generation-mismatch. An unbound
    /// world is left untouched: initial owner acquisition and loss
    /// before the first handshake never rotate the serving
    /// generation. Intent/preimage stores and capture-pause leases
    /// live outside the backend and are not touched.
    pub(crate) fn drop_selected_owner_session(&self) {
        if self.host != Host::Gnome {
            return;
        }
        let mut backend = self.lock_backend_recovering_poison();
        if backend.broker.producer_bound() {
            backend.broker.rotate();
        }
        self.backend.clear_poison_if_needed();
    }

    /// Fenced capture commit: same under-lock fence contract as
    /// [`Self::discover_call_fenced_armed`]. `Ok(None)` means the fence
    /// refused before any broker evaluation, so no source floor,
    /// replay entry, command drain, or publication state changed.
    /// Armed fenced capture commit: only an armed commit may land
    /// the GN5 first-capture proof; unarmed proof attempts refuse
    /// in phase without consuming the slot.
    pub(crate) fn evaluate_capture_call_fenced_armed(
        &self,
        envelope: &str,
        fence: Option<&dyn Fn() -> bool>,
        armed: bool,
    ) -> std::result::Result<Option<BrokerCall>, WorldServiceError> {
        if envelope.len() > WORLD_SERVICE_MAX_REQUEST {
            return Err(WorldServiceError::Oversized);
        }
        self.run_broker_call_fenced_armed(
            |broker| broker.dispatch_capture_call_armed(envelope, armed),
            fence,
        )
    }

    /// Test-support evaluator seam: armed discovery entry without a
    /// serving receipt. Gated by the repo's `test-support` feature
    /// (the `tiler-core` pattern), so production builds expose no
    /// unauthenticated arming entry; the only caller is the
    /// development-only `broker_world_eval` example under its explicit
    /// GNOME opt-in. Runs the armed fenced route with no fence and no
    /// receipt order: sequential local evaluator lines cannot
    /// supersede each other or race an owner transition, so neither
    /// guard has anything to fence here. The broker still gates the
    /// GN5 lifecycle arms on the selected GNOME host, so an armed
    /// call on the default KDE service refuses them exactly as the
    /// unarmed route does.
    #[cfg(any(test, feature = "test-support"))]
    pub fn discover_armed_for_test(
        &self,
        request: &str,
    ) -> std::result::Result<String, WorldServiceError> {
        match self.discover_call_fenced_armed(request, None, true, None)? {
            Some(call) => Ok(call.body),
            None => Err(WorldServiceError::Unavailable(
                "armed evaluator call fenced".to_owned(),
            )),
        }
    }

    /// Test-support evaluator seam: armed capture entry without a
    /// serving receipt. See [`Self::discover_armed_for_test`] for the
    /// gating and fence rationale; only an armed commit may land the
    /// GN5 first-capture proof, which is what the evaluator's GNOME
    /// mode exercises.
    #[cfg(any(test, feature = "test-support"))]
    pub fn evaluate_capture_armed_for_test(
        &self,
        envelope: &str,
    ) -> std::result::Result<String, WorldServiceError> {
        match self.evaluate_capture_call_fenced_armed(envelope, None, true)? {
            Some(call) => Ok(call.body),
            None => Err(WorldServiceError::Unavailable(
                "armed evaluator call fenced".to_owned(),
            )),
        }
    }

    /// Invalidate every registered in-flight issuer ticket. Caller must
    /// hold the backend lock: a committed lifecycle arm retiring all
    /// tickets in the same critical section means no pre-lifecycle
    /// authorization can file after the commit.
    fn invalidate_in_flight_queue(&self) {
        let entries = self
            .in_flight_queue
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        for entry in entries.iter() {
            entry.valid.store(false, Ordering::Release);
        }
    }

    /// Typed-metadata lease-parameterized wait constructor.
    pub(super) fn wait_with_lease_call(
        &self,
        lifetime: String,
        generation: String,
        nonce: String,
        cursor: u64,
        lease_ms: u64,
    ) -> WorldWaitCall {
        self.wait_with_lease_fenced_call(lifetime, generation, nonce, cursor, lease_ms, None)
    }

    /// Fenced wait constructor: the fence is consulted under the
    /// backend lock at registration (first poll) and on every parked
    /// poll, so a wait authorized at receipt retains no authority
    /// after its owner epoch is superseded. `None` keeps the plain
    /// generation/lifetime binding only.
    pub(crate) fn wait_for_wake_call_fenced(
        &self,
        lifetime: String,
        generation: String,
        nonce: String,
        cursor: u64,
        fence: Arc<dyn Fn() -> bool + Send + Sync>,
    ) -> WorldWaitCall {
        self.wait_with_lease_fenced_call(
            lifetime,
            generation,
            nonce,
            cursor,
            WAIT_LEASE_MS,
            Some(fence),
        )
    }

    fn wait_with_lease_fenced_call(
        &self,
        lifetime: String,
        generation: String,
        nonce: String,
        cursor: u64,
        lease_ms: u64,
        fence: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    ) -> WorldWaitCall {
        WorldWaitCall {
            service: self.clone(),
            lifetime,
            generation,
            nonce,
            cursor,
            lease_ms,
            fence,
            timer: None,
        }
    }

    pub(super) fn run_broker_call_fenced(
        &self,
        op: impl FnOnce(&mut WorldBroker) -> std::result::Result<BrokerCall, BrokerError>,
        fence: Option<&dyn Fn() -> bool>,
    ) -> std::result::Result<Option<BrokerCall>, WorldServiceError> {
        self.run_broker_call_fenced_armed(op, fence)
    }

    /// Broker call whose optional fence is consulted synchronously
    /// while the backend lock is held, immediately before the broker
    /// runs: selected-owner teardown takes the same lock, so the
    /// fence verdict and the commit are one critical section with no
    /// await while locked. A committed lifecycle arm retires every
    /// stale in-flight queue ticket in the same critical section, so
    /// no pre-lifecycle issuer ticket can file after the commit.
    fn run_broker_call_fenced_armed(
        &self,
        op: impl FnOnce(&mut WorldBroker) -> std::result::Result<BrokerCall, BrokerError>,
        fence: Option<&dyn Fn() -> bool>,
    ) -> std::result::Result<Option<BrokerCall>, WorldServiceError> {
        let mut backend = self.lock_backend_recovering_poison();
        if fence.is_some_and(|fence| !fence()) {
            self.backend.clear_poison_if_needed();
            return Ok(None);
        }
        let outcome = op(&mut backend.broker);
        if matches!(&outcome, Ok(call) if call.summary.outcome == BrokerOutcome::Lifecycle) {
            self.invalidate_in_flight_queue();
        }
        self.backend.clear_poison_if_needed();
        let call = Self::coerce_call(outcome, &mut backend);
        Ok(Some(call?))
    }
}
