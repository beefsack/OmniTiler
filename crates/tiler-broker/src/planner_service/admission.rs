//! Ordered same-UID and selected-owner admission plus the shared intent and
//! preimage single-flight gates.

use std::sync::Arc;

use zbus::message::Header;

use crate::float_intent_store::{INTENT_MAX_REQUEST_BYTES, IntentNamespace};
use crate::host::Host;
use crate::serving_auth::ServingAuth;

use super::{PlannerEndpoint, PlannerError, caller_uid_authorized};

/// Live caller UID lookup through
/// `org.freedesktop.DBus.GetConnectionUnixUser`. `None` on any name
/// conversion, proxy, or lookup failure; callers treat that as unauthorized.
async fn query_caller_uid(connection: &zbus::Connection, caller: &str) -> Option<u32> {
    let unique_name = zbus::names::UniqueName::try_from(caller).ok()?;
    let dbus = zbus::fdo::DBusProxy::new(connection).await.ok()?;
    dbus.get_connection_unix_user(unique_name.into()).await.ok()
}

/// Fail-closed live same-UID verification. Used by unarmed endpoints and as
/// the cache-miss lookup on the armed path; the result is cached only by the
/// armed path, through [`ServingAuth::store_uid`].
async fn verify_same_uid_caller(connection: &zbus::Connection, caller: &str) -> bool {
    let Some(caller_uid) = query_caller_uid(connection, caller).await else {
        return false;
    };
    caller_uid_authorized(Some(caller_uid), rustix::process::geteuid().as_raw())
}

/// Derive the float-intent namespace from the serving bus: the session bus
/// id plus the current selected trusted-owner unique name. `None` when either
/// query fails or the bus values fail validation (missing selected owner
/// included). Never logs: callers carry only fixed reasons, never the queried
/// values. Live path for endpoints not armed by the serving path.
async fn resolve_intent_namespace(
    connection: &zbus::Connection,
    host: Host,
) -> Option<IntentNamespace> {
    let dbus = zbus::fdo::DBusProxy::new(connection).await.ok()?;
    let bus_id = dbus.get_id().await.ok()?.to_string();
    let service: zbus::names::BusName<'_> = host.trusted_owner_name().try_into().ok()?;
    let owner = dbus.get_name_owner(service).await.ok()?.to_string();
    IntentNamespace::parse(&bus_id, &owner)
}

/// Resolve the namespace through the ordered per-connection cache. The
/// immutable bus id is fetched once and retried on failure; the selected
/// owner is taken as of the request's own receive position, so a change
/// observed after the request can never authorize a sender that was not the
/// owner when the request arrived. Once warmed (bus id cached and an owner
/// observation covers the request) this makes no daemon round trip; the
/// private-daemon monitor test verifies zero queries after warmup. Unknown
/// owner state fails closed.
pub(super) async fn resolve_armed_namespace(
    auth: &ServingAuth,
    connection: &zbus::Connection,
    target: zbus::message::Sequence,
) -> Option<IntentNamespace> {
    if auth.is_closed() {
        return None;
    }
    let bus_id = match auth.cached_bus_id() {
        Some(bus_id) => bus_id,
        None => {
            let dbus = zbus::fdo::DBusProxy::new(connection).await.ok()?;
            let bus_id = dbus.get_id().await.ok()?.to_string();
            auth.store_bus_id(&bus_id);
            bus_id
        }
    };
    // Resolve from what the ordered stream already observed first. A live
    // GetNameOwner reply necessarily lands after this request's position, so
    // storing it as the baseline would mask an owner change observed before
    // the request (target 60, change at 50, reply at 65): that request would
    // fail closed despite having a complete observation. Only recover a
    // missing baseline when no observation covers the request.
    let owner = match auth.owner_at(target) {
        Some(Some(owner)) => owner,
        Some(None) => return None,
        None => {
            // The immutable-id fetch above may have awaited; never issue a
            // live owner lookup after terminal loss was observed.
            if auth.is_closed() {
                return None;
            }
            if auth.baseline_unknown()
                && let Ok((position, owner)) =
                    crate::serving_auth::query_name_owner(connection, auth.trusted_name()).await
            {
                auth.store_baseline(position, owner.as_deref());
            }
            auth.owner_at(target)??
        }
    };
    IntentNamespace::parse(&bus_id, &owner)
}

/// Shared admission gate for the intent and preimage methods: bounded
/// non-queuing single-flight on the caller-supplied per-store lock (never
/// the plan lock, so a settled call awaiting credential/namespace queries
/// cannot make the regular plan route go busy) with ordered same-UID
/// verification and connection-loss checks. Intent routes pass the intent
/// lock, preimage routes the preimage lock; the two slots persist to
/// different files and never exclude each other. Returns the held guard plus
/// the verified sender on admission, an in-band-rejection marker for
/// authorization failures (each method re-emits it in its own wire version),
/// or a terminal D-Bus error for busy/closed/oversize. Early exits reuse the
/// fixed uncorrelated summaries.
pub(super) enum IntentAdmission<'a> {
    Admitted {
        _guard: async_lock::MutexGuard<'a, ()>,
        sender: String,
    },
    Reject,
    Fail(PlannerError),
}

pub(super) async fn admit_intent_call<'a>(
    endpoint: &'a PlannerEndpoint,
    store_lock: &'a Arc<async_lock::Mutex<()>>,
    request_len: usize,
    header: &Header<'_>,
    connection: &zbus::Connection,
    subject: &'static str,
    op: &'static str,
) -> IntentAdmission<'a> {
    if request_len > INTENT_MAX_REQUEST_BYTES {
        let Some(_guard) = store_lock.try_lock() else {
            endpoint.log.persistence_outcome(
                subject,
                op,
                "unavailable",
                None,
                Some("planner-busy"),
            );
            return IntentAdmission::Fail(PlannerError::Unavailable("planner is busy".to_owned()));
        };
        drop(_guard);
        endpoint.log.persistence_outcome(
            subject,
            op,
            "unavailable",
            None,
            Some("request-oversize"),
        );
        return IntentAdmission::Fail(PlannerError::Unavailable(
            "request exceeds size bound".to_owned(),
        ));
    }
    let Some(_guard) = store_lock.try_lock() else {
        endpoint
            .log
            .persistence_outcome(subject, op, "unavailable", None, Some("planner-busy"));
        return IntentAdmission::Fail(PlannerError::Unavailable("planner is busy".to_owned()));
    };
    if connection.is_closed() {
        drop(_guard);
        endpoint.log.persistence_outcome(
            subject,
            op,
            "unavailable",
            None,
            Some("connection-closed"),
        );
        return IntentAdmission::Fail(PlannerError::Unavailable(
            "planner serving connection was lost".to_owned(),
        ));
    }
    let Some(sender) = endpoint.authorize_caller(connection, header).await else {
        drop(_guard);
        endpoint
            .log
            .persistence_outcome(subject, op, "rejected", None, Some("unauthorized"));
        return IntentAdmission::Reject;
    };
    IntentAdmission::Admitted { _guard, sender }
}

/// Shared namespace-plus-sender authorization for endpoints not armed by the
/// serving path: derives the namespace from the serving bus and checks the
/// verified sender against the live selected trusted owner. `Err` is the
/// fixed in-band reason.
async fn authorize_intent_sender(
    connection: &zbus::Connection,
    sender: &str,
    host: Host,
) -> Result<IntentNamespace, &'static str> {
    let Some(namespace) = resolve_intent_namespace(connection, host).await else {
        return Err("namespace-unavailable");
    };
    if !namespace.authorizes_sender(sender) {
        return Err("not-compositor-owner");
    }
    Ok(namespace)
}

/// Receipt fence for one trusted-owner authorization: everything a
/// later commit needs to revalidate, under the world backend lock,
/// that the owner observed at the request's receive position is
/// still the current selected owner. Carries no lifecycle types;
/// later lifecycle discovery ordering can consume the same fence
/// (receipt position plus authenticated owner) at its own commits.
pub(super) struct TrustedReceipt {
    /// Authenticated sender validated as the selected owner at receipt.
    expected_owner: String,
    /// Armed serving cache, when the request arrived on the armed path.
    auth: Option<Arc<ServingAuth>>,
    /// Receive position of the request on the serving connection.
    target: Option<zbus::message::Sequence>,
}

impl TrustedReceipt {
    /// Whether this receipt arrived on the armed serving path (ordered
    /// cache plus receive position). Unarmed receipts were checked by
    /// live bus query only; they never grant a GN5 lifecycle exception,
    /// however current they still read.
    pub(super) fn is_armed(&self) -> bool {
        self.auth.is_some() && self.target.is_some()
    }

    /// Synchronous commit-time revalidation: still current iff the
    /// ordered cache still resolves the request's own receive
    /// position to the authenticated owner. Any selected-owner
    /// transition observed after the request (loss, replacement, or
    /// same-sender reacquisition) revokes the historical owner, so
    /// this fails closed. Unarmed receipts carry no ordered state and
    /// stay current: their receipt check already queried the bus
    /// live, and there is no cache verdict to revalidate.
    pub(super) fn still_current(&self) -> bool {
        match (&self.auth, self.target) {
            (Some(auth), Some(target)) => auth
                .owner_at(target)
                .is_some_and(|owner| owner.as_deref() == Some(self.expected_owner.as_str())),
            _ => true,
        }
    }

    /// Shared validator for commits that retain authority beyond one
    /// synchronous call (the parked actuator wait).
    pub(super) fn into_validator(self) -> Arc<dyn Fn() -> bool + Send + Sync> {
        Arc::new(move || self.still_current())
    }

    /// Serving-cache identity plus receive position for lifecycle
    /// shortcut fencing: the same ordered position
    /// [`Self::ordering_token`] exposes to discovery supersession,
    /// handed to the shortcut fence so admitted operations compare
    /// by serving receipt order. `None` on the unarmed path.
    pub(super) fn serving_position(&self) -> Option<(Arc<ServingAuth>, zbus::message::Sequence)> {
        match (&self.auth, self.target) {
            (Some(auth), Some(target)) => Some((Arc::clone(auth), target)),
            _ => None,
        }
    }

    /// Receipt-position token for discovery supersession: the armed
    /// cache identity plus this request's receive position. `None` on
    /// the unarmed path, which carries no ordered position and never
    /// supersedes or is fenced by position.
    pub(super) fn ordering_token(&self) -> Option<crate::world_service::DiscoveryOrder> {
        match (&self.auth, self.target) {
            (Some(auth), Some(target)) => Some(crate::world_service::DiscoveryOrder::new(
                Arc::clone(auth),
                target,
            )),
            _ => None,
        }
    }
}

impl PlannerEndpoint {
    /// Whether the armed serving cache already recorded this sender's
    /// unique-name disconnect. Unarmed endpoints have no ordered
    /// disconnect record and always read `false` (their leases still
    /// expire by TTL; only the armed production path releases on
    /// disconnect, through the drainer hook).
    pub(super) fn sender_disconnected(&self, connection: &zbus::Connection, sender: &str) -> bool {
        self.armed_auth(connection)
            .is_some_and(|auth| auth.sender_disconnected(sender))
    }

    /// Armed auth state bound to this exact serving connection, if any.
    pub(super) fn armed_auth(&self, connection: &zbus::Connection) -> Option<&Arc<ServingAuth>> {
        self.serving_auth
            .as_ref()
            .filter(|auth| auth.is_bound_to(connection))
    }

    /// Fail-closed caller authorization. On the armed path the handler first
    /// waits until everything received before its own request has been
    /// processed, then consults the bounded per-connection UID cache or does
    /// one live lookup. A warm cache hit makes no authorization-daemon round
    /// trip (the private-daemon monitor test verifies zero queries after
    /// warmup). Unarmed endpoints always look the UID up live. Returns the
    /// caller's unique name only when its UID equals the Planner geteuid.
    pub(super) async fn authorize_caller(
        &self,
        connection: &zbus::Connection,
        header: &Header<'_>,
    ) -> Option<String> {
        let caller = header.sender()?.to_string();
        let Some(auth) = self.armed_auth(connection) else {
            return verify_same_uid_caller(connection, &caller)
                .await
                .then_some(caller);
        };
        let target = auth.claim_request(header)?;
        if !auth.wait_for_processed(target).await {
            return None;
        }
        // A request queued before acquisition must not authorize merely
        // because its barrier later polls after the boundary was processed.
        if !auth.planner_name_acquired_for(target) {
            return None;
        }
        let uid = match auth.cached_uid(&caller) {
            Some(uid) => uid,
            None => {
                // A closed cache reads as a miss; do not query the daemon
                // after terminal loss, and re-check after the await.
                if auth.is_closed() {
                    return None;
                }
                let epoch = auth.uid_epoch();
                let uid = query_caller_uid(connection, &caller).await?;
                auth.store_uid(&caller, uid, epoch);
                uid
            }
        };
        // The lookup above awaited: a terminal loss observed meanwhile must
        // still reject the request, even though its position was processed
        // before the loss and the UID was cached.
        if auth.is_closed() {
            return None;
        }
        caller_uid_authorized(Some(uid), rustix::process::geteuid().as_raw()).then_some(caller)
    }

    /// Trusted-compositor authorization for the current request. The armed
    /// path resolves the selected owner as of the request's receive position
    /// behind the ordered barrier; unarmed endpoints query the bus live.
    pub(super) async fn authorize_trusted_sender(
        &self,
        connection: &zbus::Connection,
        header: &Header<'_>,
        sender: &str,
    ) -> Result<IntentNamespace, &'static str> {
        self.authorize_trusted_receipt(connection, header, sender)
            .await
            .map(|(namespace, _receipt)| namespace)
    }

    /// Trusted authorization plus the [`TrustedReceipt`] fence for
    /// commit-time revalidation. Capture, discovery, and wait commits
    /// carry the fence into the world backend critical section;
    /// intent/preimage routes keep using
    /// [`Self::authorize_trusted_sender`] and drop it.
    pub(super) async fn authorize_trusted_receipt(
        &self,
        connection: &zbus::Connection,
        header: &Header<'_>,
        sender: &str,
    ) -> Result<(IntentNamespace, TrustedReceipt), &'static str> {
        let Some(auth) = self.armed_auth(connection) else {
            let namespace = authorize_intent_sender(connection, sender, self.world.host()).await?;
            return Ok((
                namespace,
                TrustedReceipt {
                    expected_owner: sender.to_owned(),
                    auth: None,
                    target: None,
                },
            ));
        };
        let Some(target) = auth.claim_request(header) else {
            return Err("not-compositor-owner");
        };
        if !auth.wait_for_processed(target).await {
            return Err("not-compositor-owner");
        }
        // A request queued before acquisition must not authorize merely
        // because its barrier later polls after the boundary was processed.
        if !auth.planner_name_acquired_for(target) {
            return Err("not-compositor-owner");
        }
        let namespace = resolve_armed_namespace(auth, connection, target)
            .await
            .ok_or("namespace-unavailable")?;
        // Namespace resolution may await a missing bus id or baseline; the
        // owner read itself also fails closed when terminal loss was observed,
        // and this final check covers a loss racing the return.
        if auth.is_closed() {
            return Err("not-compositor-owner");
        }
        if !namespace.authorizes_sender(sender) {
            return Err("not-compositor-owner");
        }
        Ok((
            namespace,
            TrustedReceipt {
                expected_owner: sender.to_owned(),
                auth: Some(Arc::clone(auth)),
                target: Some(target),
            },
        ))
    }
}
