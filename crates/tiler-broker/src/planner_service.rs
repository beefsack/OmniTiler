//! Planner service boundary: retained world/intent D-Bus service.
//!
//! Contract identity: service `com.omnitiler.Planner`, object
//! `/com/omnitiler/Planner`, interface `com.omnitiler.Planner1`,
//! methods `DiscoverWorld`, `DescribeWorld`, `QueueWorldCommand`,
//! `TakeCommandResult`, `ReadWorldPresentation`, `ReadFloatIntent`,
//! `WriteFloatIntent`, `ReadNativePreimage`, `WriteNativePreimage`. The world capture route carries the sole broker; the
//! query/command routes share its backend; the intent routes carry the
//! session-scoped opaque intent snapshot; the preimage routes carry the
//! separate adapter-owned native-state preimage snapshot.
//!
//! Boundary rules: no Rust-to-compositor calls except `org.freedesktop.DBus`
//! identity/owner queries (`GetConnectionUnixUser` for same-UID caller
//! verification, `GetId` plus `GetNameOwner(<selected trusted owner>)` for
//! opaque-intent and native-preimage namespace derivation and live
//! selected-owner authorization), no other persistence beyond the
//! session-scoped opaque intent snapshot plus the separate native preimage
//! snapshot, no
//! tray coupling, no autostart, no native mutation. Bounded single-flight
//! endpoint handling via independent world-capture, intent, and preimage
//! non-queuing async locks (the query/command routes are short broker
//! critical sections under the backend mutex and never take the capture
//! lock, so they stay responsive during a capture flight; the intent and
//! preimage slots persist to different files and never exclude each other,
//! so back-to-back seed reads admit together). Name acquisition uses `DoNotQueue`;
//! name loss is terminal.
//!
//! Authorization runs behind an ordered receive barrier when the service is
//! attached through the armed serving path: one unfiltered message stream on
//! the serving connection observes `NameOwnerChanged` signals and incoming
//! requests in socket receive order, and every handler waits until the
//! stream has processed everything received before its own request. Only
//! then may it consult the per-connection cache. Cache authorization is
//! enabled only for request positions at or after the receive position of our
//! first authenticated own-owner `NameOwnerChanged`; a method sent to the
//! unique name before that boundary is refused even if its barrier is polled
//! later. A warmed request makes no authorization-daemon round trips: the
//! bus id, selected-owner history, and caller UID all come from the ordered
//! cache (the private-daemon monitor test verifies zero
//! `GetId`/`GetNameOwner`/`GetConnectionUnixUser` calls after warmup). The
//! immutable bus id is fetched once and a failed fetch is retried; caller
//! UIDs are cached per unique name with a fixed bound and evicted on
//! disconnect; the selected trusted-compositor owner is a receive-ordered
//! signal history resolved at the request's own position (a baseline captured
//! before publication, or a live fetch whose reply position is recorded).
//! Unknown owner state fails closed instead of borrowing a newer owner, and a
//! selected-owner transition observed after a request revokes the historical
//! owner: that request fails closed rather than being authorized from a stale
//! cache view. Endpoints not armed by the serving path cache nothing and keep
//! doing live queries.
//!
//! Capture/discovery calls authorize fail-closed: the
//! caller unique name's Unix UID must equal the Planner geteuid AND the
//! caller must be the selected trusted-compositor unique owner as of the
//! request's receive position with no later transition observed (single live
//! sender). The
//! query/command routes authorize same-UID only (independent role):
//! presenting, queueing, and collecting never actuate. WorldWake signals
//! (`WorldWake(gen, rev, kind)`) wake the actuator after queued commands and
//! subscribers after accepted captures; both are best-effort.
//!
//! Rust returns domain rejections in-band; the active compositor adapter
//! journals the bounded command and rejection lines after it receives each
//! reply.

use std::sync::Arc;

use tiler_log::panic_hook::{PanicRole, set_current_thread_role};
use tiler_log::{Event, Field, FieldKey, Level};
use zbus::blocking::{Connection, MessageIterator};
use zbus::fdo::NameOwnerChanged;
use zbus::fdo::{RequestNameFlags, RequestNameReply};
use zbus::message::Header;

use crate::broker_log::{BrokerFault, BrokerLog, BrokerSession};
use crate::float_intent_store::{
    FloatIntentStore, INTENT_MAX_REPLY_BYTES, INTENT_MAX_REQUEST_BYTES, IntentNamespace,
};
use crate::host::{Host, ServiceSelection};
use crate::native_preimage_store::NativePreimageStore;
use crate::serving_auth::ServingAuth;
use crate::world_broker::{
    BrokerCall, BrokerCallSummary, BrokerOutcome, BrokerReason, BrokerRoute,
};
use crate::world_service::{
    WORLD_SERVICE_MAX_REPLY, WORLD_SERVICE_MAX_REQUEST, WorldService, WorldServiceError,
};

pub const SERVICE: &str = "com.omnitiler.Planner";
pub const OBJECT: &str = "/com/omnitiler/Planner";
pub const INTERFACE: &str = "com.omnitiler.Planner1";
/// Best-effort wake signal: `WorldWake(gen, rev, kind)` with kind
/// `presentation-updated` (accepted capture, subscribers re-read) or
/// `command-queued` (new queued command, actuator sends a fresh capture).
pub const WORLD_WAKE_SIGNAL: &str = "WorldWake";
/// Pure same-UID decision. Accepts iff `caller_uid` is present and equals
/// `expected_uid`; missing or differing UIDs reject fail-closed.
#[must_use]
pub fn caller_uid_authorized(caller_uid: Option<u32>, expected_uid: u32) -> bool {
    matches!(caller_uid, Some(uid) if uid == expected_uid)
}

// No nested-compositor manifest binding, nested mode, manifest parsing,
// forensics, or ambient environment authority in this service.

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

#[derive(Debug, zbus::DBusError, PartialEq, Eq)]
#[zbus(prefix = "com.omnitiler.Planner1")]
pub enum PlannerError {
    Unauthorized,
    Unavailable(String),
    InvalidReply(String),
}

#[cfg(test)]
#[derive(Debug)]
struct TestQueueAuthGate {
    entered_tx: std::sync::mpsc::Sender<()>,
    release_lock: Arc<async_lock::Mutex<()>>,
    result_tx: Option<std::sync::mpsc::Sender<String>>,
}

#[derive(Clone, Debug)]
pub struct PlannerEndpoint {
    /// World boundary: retained [`WorldService`] backend (fresh core
    /// generation at construction, poison replacement under a new one).
    /// Cloned endpoints share one backend.
    /// Single-flight admission uses the service's own non-queuing lock.
    world: WorldService,
    intent_store: Option<FloatIntentStore>,
    preimage_store: Option<NativePreimageStore>,
    /// Separate intent single-flight: intent I/O (including bus credential
    /// and namespace queries) never holds the world lock, so an overlapping
    /// settled-intent call cannot make `DescribeWorld` go busy. Concurrent
    /// intent calls fail fast as busy on this mutex instead of queueing.
    intent_lock: Arc<async_lock::Mutex<()>>,
    /// Separate preimage single-flight: the native-preimage slot uses its
    /// own non-queuing mutex, independent of the opaque-intent mutex and the
    /// world lock. The two slots persist to different files with different
    /// temp prefixes through atomic replace, so they need no cross-store
    /// exclusion; back-to-back seed reads (intent plus preimage) admit
    /// together instead of the second surfacing busy.
    preimage_lock: Arc<async_lock::Mutex<()>>,
    /// Per-serving-connection ordered authorization cache. Remains `None`
    /// for endpoints attached directly to an object server (tests and other
    /// local seams): those cache nothing and query the bus live. The armed
    /// serving path sets it before publishing the planner object or name,
    /// and every use is additionally bound to the exact serving connection
    /// (bus server GUID plus its unique name), so a cloned endpoint rebound
    /// to another connection falls back to live queries.
    serving_auth: Option<Arc<ServingAuth>>,
    /// Per-serving structured log. Disabled for endpoints built outside an
    /// owning serving session, so direct object-server seams touch no files.
    log: BrokerLog,
    #[cfg(test)]
    queue_auth_gate: Arc<std::sync::Mutex<Option<Arc<TestQueueAuthGate>>>>,
    #[cfg(test)]
    queue_auth_calls: Arc<std::sync::atomic::AtomicUsize>,
}

impl PlannerEndpoint {
    #[must_use]
    pub fn new() -> Self {
        Self::with_host(Host::default())
    }

    /// Production constructor for the selected host: runtime intent and
    /// preimage stores, host-gated world backend.
    #[must_use]
    pub fn with_host(host: Host) -> Self {
        Self::with_stores(
            host,
            FloatIntentStore::from_runtime_dir(),
            NativePreimageStore::from_runtime_dir(),
        )
    }

    fn with_stores(
        host: Host,
        intent_store: Option<FloatIntentStore>,
        preimage_store: Option<NativePreimageStore>,
    ) -> Self {
        Self {
            world: WorldService::with_host(host),
            intent_store,
            preimage_store,
            intent_lock: Arc::new(async_lock::Mutex::new(())),
            preimage_lock: Arc::new(async_lock::Mutex::new(())),
            serving_auth: None,
            log: BrokerLog::default(),
            #[cfg(test)]
            queue_auth_gate: Arc::new(std::sync::Mutex::new(None)),
            #[cfg(test)]
            queue_auth_calls: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        }
    }

    /// Attach the serving lifetime's shared log handle. The production run
    /// path clones the owned session handle here; direct test seams keep the
    /// disabled default.
    #[must_use]
    pub(crate) fn with_log(mut self, log: BrokerLog) -> Self {
        self.world.set_log(log.clone());
        self.log = log;
        self
    }

    /// Test seam: endpoint with the intent store rooted at a private
    /// directory. The world uses the default host.
    #[must_use]
    pub fn with_intent_root(root: std::path::PathBuf) -> Self {
        Self::with_stores(
            Host::default(),
            Some(FloatIntentStore::with_root(root.clone())),
            Some(NativePreimageStore::with_root(root)),
        )
    }

    /// Test seam: selected host with stores rooted at a private directory.
    #[cfg(test)]
    #[must_use]
    pub fn with_host_and_intent_root(host: Host, root: std::path::PathBuf) -> Self {
        Self::with_stores(
            host,
            Some(FloatIntentStore::with_root(root.clone())),
            Some(NativePreimageStore::with_root(root)),
        )
    }

    /// Test seam: endpoint without an intent store (missing runtime dir).
    /// Intent and preimage calls degrade or report unavailable without
    /// touching disk. The world uses the default host.
    #[must_use]
    pub fn without_intent_store() -> Self {
        Self::with_stores(Host::default(), None, None)
    }
}

impl Default for PlannerEndpoint {
    fn default() -> Self {
        Self::new()
    }
}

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
async fn resolve_armed_namespace(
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
enum IntentAdmission<'a> {
    Admitted {
        _guard: async_lock::MutexGuard<'a, ()>,
        sender: String,
    },
    Reject,
    Fail(PlannerError),
}

async fn admit_intent_call<'a>(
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
        return Err("not-kwin-owner");
    }
    Ok(namespace)
}

impl PlannerEndpoint {
    /// Armed auth state bound to this exact serving connection, if any.
    fn armed_auth(&self, connection: &zbus::Connection) -> Option<&Arc<ServingAuth>> {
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
    async fn authorize_caller(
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
    async fn authorize_trusted_sender(
        &self,
        connection: &zbus::Connection,
        header: &Header<'_>,
        sender: &str,
    ) -> Result<IntentNamespace, &'static str> {
        let Some(auth) = self.armed_auth(connection) else {
            return authorize_intent_sender(connection, sender, self.world.host()).await;
        };
        let Some(target) = auth.claim_request(header) else {
            return Err("not-kwin-owner");
        };
        if !auth.wait_for_processed(target).await {
            return Err("not-kwin-owner");
        }
        // A request queued before acquisition must not authorize merely
        // because its barrier later polls after the boundary was processed.
        if !auth.planner_name_acquired_for(target) {
            return Err("not-kwin-owner");
        }
        let namespace = resolve_armed_namespace(auth, connection, target)
            .await
            .ok_or("namespace-unavailable")?;
        // Namespace resolution may await a missing bus id or baseline; the
        // owner read itself also fails closed when terminal loss was observed,
        // and this final check covers a loss racing the return.
        if auth.is_closed() {
            return Err("not-kwin-owner");
        }
        if !namespace.authorizes_sender(sender) {
            return Err("not-kwin-owner");
        }
        Ok(namespace)
    }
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
        if let Err(reason) = self
            .authorize_trusted_sender(emitter.connection(), &header, &caller)
            .await
        {
            log_world_rejection(&self.log, route.as_str(), BrokerReason::from_kind(reason));
            return Ok(self.world.setup_error_body(reason, reason));
        }
        let call = check_world_call(&self.log, route, self.world.discover_call(&request))?;
        log_world_call(&self.log, &call.summary);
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
        if let Err(reason) = self
            .authorize_trusted_sender(emitter.connection(), &header, &caller)
            .await
        {
            drop(guard);
            log_world_rejection(&self.log, route.as_str(), BrokerReason::from_kind(reason));
            return Ok(self.world.error_body(reason, reason));
        }
        let result = self.world.evaluate_capture_call(&request);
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
        if let Err(reason) = self
            .authorize_trusted_sender(emitter.connection(), &header, &caller)
            .await
        {
            log_world_rejection(&self.log, route.as_str(), BrokerReason::from_kind(reason));
            return Ok(self.world.error_body(reason, reason));
        }
        let (generation, lifetime, nonce, cursor) =
            match crate::world_broker::parse_wait_request(&request) {
                Ok(parsed) => parsed,
                Err((kind, message)) => {
                    log_world_rejection(&self.log, route.as_str(), BrokerReason::from_kind(kind));
                    return Ok(self.world.error_body(kind, message));
                }
            };
        let call = self
            .world
            .wait_for_wake_call(lifetime, generation, nonce, cursor)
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
            Err("not-kwin-owner") => {
                let reply = intent_rejection(&parsed.correlation, "not-kwin-owner");
                return Ok(finish(
                    guard,
                    "rejected",
                    None,
                    Some("not-kwin-owner"),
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
            Err("not-kwin-owner") => {
                let reply = intent_rejection(&parsed.correlation, "not-kwin-owner");
                return Ok(finish(
                    guard,
                    "rejected",
                    None,
                    Some("not-kwin-owner"),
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
            Err("not-kwin-owner") => {
                let reply = preimage_rejection(&parsed.correlation, "not-kwin-owner");
                return Ok(finish(
                    guard,
                    "rejected",
                    None,
                    Some("not-kwin-owner"),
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
            parse_write_preimage_request, preimage_failed_reply, preimage_rejection,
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
        let parsed = match parse_write_preimage_request(&request) {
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
            Err("not-kwin-owner") => {
                let reply = preimage_rejection(&parsed.correlation, "not-kwin-owner");
                return Ok(finish(
                    guard,
                    "rejected",
                    None,
                    Some("not-kwin-owner"),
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
}

/// Fixed description for a rejected diagnostics level.
const INVALID_LOG_LEVEL_DESCRIPTION: &str = "log level must be info or debug";

/// Diagnostics-control error. Authentication stays in the planner error
/// namespace; a bad level is the standard D-Bus invalid-argument error.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum SetLogLevelError {
    Unauthorized,
    InvalidArgs,
}

impl zbus::DBusError for SetLogLevelError {
    fn create_reply(
        &self,
        call: &zbus::message::Header<'_>,
    ) -> zbus::Result<zbus::message::Message> {
        let name = self.name();
        match self {
            Self::Unauthorized => zbus::message::Message::error(call, name)?.build(&()),
            Self::InvalidArgs => {
                zbus::message::Message::error(call, name)?.build(&INVALID_LOG_LEVEL_DESCRIPTION)
            }
        }
    }

    fn name(&self) -> zbus::names::ErrorName<'_> {
        match self {
            Self::Unauthorized => zbus::names::ErrorName::from_static_str_unchecked(
                "com.omnitiler.Planner1.Unauthorized",
            ),
            Self::InvalidArgs => zbus::names::ErrorName::from_static_str_unchecked(
                "org.freedesktop.DBus.Error.InvalidArgs",
            ),
        }
    }

    fn description(&self) -> Option<&str> {
        match self {
            Self::Unauthorized => None,
            Self::InvalidArgs => Some(INVALID_LOG_LEVEL_DESCRIPTION),
        }
    }
}

fn serving_connection_lost_error() -> zbus::Error {
    zbus::Error::Failure("planner serving connection was lost".to_owned())
}

#[derive(Debug, PartialEq, Eq)]
enum OwnerSignalDecision {
    SkippedMalformed,
    SkippedInvalidArgs,
    Handled,
}

#[cfg(test)]
fn decide_owner_signal(
    message: zbus::message::Message,
    registered_unique: &mut Option<String>,
    our_unique: Option<&str>,
    planner_name_acquired: &mut bool,
) -> zbus::Result<OwnerSignalDecision> {
    decide_owner_signal_with_world(
        message,
        registered_unique,
        our_unique,
        planner_name_acquired,
        None,
        None,
    )
}

fn decide_owner_signal_with_world(
    message: zbus::message::Message,
    registered_unique: &mut Option<String>,
    our_unique: Option<&str>,
    planner_name_acquired: &mut bool,
    world: Option<&WorldService>,
    auth: Option<&ServingAuth>,
) -> zbus::Result<OwnerSignalDecision> {
    if !message
        .header()
        .sender()
        .is_some_and(|sender| sender == "org.freedesktop.DBus")
    {
        return Ok(OwnerSignalDecision::SkippedMalformed);
    }
    let position = message.recv_position();
    let Some(signal) = NameOwnerChanged::from_message(message) else {
        return Ok(OwnerSignalDecision::SkippedMalformed);
    };
    let args = match signal.args() {
        Ok(args) => args,
        Err(_) => return Ok(OwnerSignalDecision::SkippedInvalidArgs),
    };
    let name = args.name().to_string();
    let old_owner = args.old_owner().as_ref().map(ToString::to_string);
    let new_owner = args.new_owner().as_ref().map(ToString::to_string);
    // Acquisition is identified by our first authenticated
    // `NameOwnerChanged(new_owner == serving unique)` in the ordered stream,
    // not by a method-reply position. A loss signal that arrives while a
    // startup reply is being read therefore cannot be misclassified as
    // pre-publication: the stream order still has acquisition before every
    // later loss, and the same fresh serving socket cannot have acquired the
    // planner name earlier.
    if name == SERVICE
        && !*planner_name_acquired
        && our_unique.is_some()
        && new_owner.as_deref() == our_unique
    {
        *planner_name_acquired = true;
        if let Some(auth) = auth {
            auth.mark_planner_name_acquired(position);
        }
    }
    handle_name_owner_changed(
        registered_unique,
        &name,
        new_owner.clone(),
        our_unique,
        *planner_name_acquired,
    )?;
    if let Some(auth) = auth
        && name == auth.trusted_name()
    {
        auth.note_selected_owner_change(position, new_owner.as_deref());
    }
    if name.starts_with(':') && old_owner.as_deref() == Some(name.as_str()) && new_owner.is_none() {
        if let Some(auth) = auth {
            auth.note_sender_disconnect(&name);
        }
        if let Some(world) = world {
            world.retire_bus_sender(&name);
        }
    }
    #[cfg(test)]
    if !name.starts_with(':')
        && new_owner.is_none()
        && let Some(world) = world
    {
        world.record_alias_loss_for_test(&name);
    }
    Ok(OwnerSignalDecision::Handled)
}

/// True only for daemon `NameOwnerChanged` signals. The serving stream is
/// unfiltered, so every other message (method calls, replies, unrelated
/// signals) must pass without owner-signal logging or interpretation.
fn is_name_owner_changed_signal(message: &zbus::message::Message) -> bool {
    let header = message.header();
    header.message_type() == zbus::message::Type::Signal
        && header
            .sender()
            .is_some_and(|sender| sender == "org.freedesktop.DBus")
        && header
            .interface()
            .is_some_and(|interface| interface == "org.freedesktop.DBus")
        && header
            .member()
            .is_some_and(|member| member == "NameOwnerChanged")
}

/// Object-server adapter that records each inbound method call's receive
/// position before the generated handler future starts. The registration is
/// keyed by sender and serial and removed once the handler future resolves,
/// so a handler can always claim exactly its own request; duplicate in-flight
/// keys stay ambiguous and fail closed. Every other `Interface` operation
/// delegates unchanged, so wire behaviour is the generated implementation's.
struct ServingEndpoint {
    endpoint: PlannerEndpoint,
}

#[zbus::export::async_trait::async_trait]
impl zbus::object_server::Interface for ServingEndpoint {
    fn name() -> zbus::names::InterfaceName<'static> {
        <PlannerEndpoint as zbus::object_server::Interface>::name()
    }

    fn spawn_tasks_for_methods(&self) -> bool {
        <PlannerEndpoint as zbus::object_server::Interface>::spawn_tasks_for_methods(&self.endpoint)
    }

    async fn get(
        &self,
        property_name: &str,
        server: &zbus::object_server::ObjectServer,
        connection: &zbus::Connection,
        header: Option<&zbus::message::Header<'_>>,
        emitter: &zbus::object_server::SignalEmitter<'_>,
    ) -> Option<zbus::fdo::Result<zbus::zvariant::OwnedValue>> {
        <PlannerEndpoint as zbus::object_server::Interface>::get(
            &self.endpoint,
            property_name,
            server,
            connection,
            header,
            emitter,
        )
        .await
    }

    async fn get_all(
        &self,
        object_server: &zbus::object_server::ObjectServer,
        connection: &zbus::Connection,
        header: Option<&zbus::message::Header<'_>>,
        emitter: &zbus::object_server::SignalEmitter<'_>,
    ) -> zbus::fdo::Result<std::collections::HashMap<String, zbus::zvariant::OwnedValue>> {
        <PlannerEndpoint as zbus::object_server::Interface>::get_all(
            &self.endpoint,
            object_server,
            connection,
            header,
            emitter,
        )
        .await
    }

    fn set<'call>(
        &'call self,
        property_name: &'call str,
        value: &'call zbus::zvariant::Value<'_>,
        object_server: &'call zbus::object_server::ObjectServer,
        connection: &'call zbus::Connection,
        header: Option<&'call zbus::message::Header<'_>>,
        emitter: &'call zbus::object_server::SignalEmitter<'_>,
    ) -> zbus::object_server::DispatchResult2<'call> {
        <PlannerEndpoint as zbus::object_server::Interface>::set(
            &self.endpoint,
            property_name,
            value,
            object_server,
            connection,
            header,
            emitter,
        )
    }

    async fn set_mut(
        &mut self,
        property_name: &str,
        value: &zbus::zvariant::Value<'_>,
        object_server: &zbus::object_server::ObjectServer,
        connection: &zbus::Connection,
        header: Option<&zbus::message::Header<'_>>,
        emitter: &zbus::object_server::SignalEmitter<'_>,
    ) -> Option<zbus::fdo::Result<()>> {
        <PlannerEndpoint as zbus::object_server::Interface>::set_mut(
            &mut self.endpoint,
            property_name,
            value,
            object_server,
            connection,
            header,
            emitter,
        )
        .await
    }

    fn call<'call>(
        &'call self,
        server: &'call zbus::object_server::ObjectServer,
        connection: &'call zbus::Connection,
        msg: &'call zbus::message::Message,
        name: zbus::names::MemberName<'call>,
    ) -> zbus::object_server::DispatchResult2<'call> {
        let Some(auth) = self
            .endpoint
            .serving_auth
            .as_ref()
            .filter(|auth| auth.is_bound_to(connection))
        else {
            return <PlannerEndpoint as zbus::object_server::Interface>::call(
                &self.endpoint,
                server,
                connection,
                msg,
                name,
            );
        };
        let ticket = ServingAuth::register_request(auth, msg);
        match <PlannerEndpoint as zbus::object_server::Interface>::call(
            &self.endpoint,
            server,
            connection,
            msg,
            name,
        ) {
            zbus::object_server::DispatchResult2::Async(future) => {
                zbus::object_server::DispatchResult2::Async(Box::pin(async move {
                    let result = future.await;
                    // Release only after the handler future resolves (or when
                    // cancellation drops this block).
                    drop(ticket);
                    result
                }))
            }
            other => {
                drop(ticket);
                other
            }
        }
    }

    fn call_mut<'call>(
        &'call mut self,
        server: &'call zbus::object_server::ObjectServer,
        connection: &'call zbus::Connection,
        msg: &'call zbus::message::Message,
        name: zbus::names::MemberName<'call>,
    ) -> zbus::object_server::DispatchResult2<'call> {
        <PlannerEndpoint as zbus::object_server::Interface>::call_mut(
            &mut self.endpoint,
            server,
            connection,
            msg,
            name,
        )
    }

    fn introspect_to_writer(&self, writer: &mut dyn std::fmt::Write, level: usize) {
        <PlannerEndpoint as zbus::object_server::Interface>::introspect_to_writer(
            &self.endpoint,
            writer,
            level,
        );
    }
}

fn owner_monitor_ended_error() -> zbus::Error {
    zbus::Error::Failure("planner owner monitor ended unexpectedly".to_owned())
}

fn request_planner_name(connection: &Connection) -> zbus::Result<()> {
    match connection.request_name_with_flags(SERVICE, RequestNameFlags::DoNotQueue.into())? {
        RequestNameReply::PrimaryOwner => Ok(()),
        reply => Err(zbus::Error::Failure(format!(
            "planner service name was not acquired: {reply}"
        ))),
    }
}

/// Pure name-loss decision: terminal when our planner name loses its owner.
fn planner_name_lost(name: &str, new_owner: Option<&str>, our_unique: Option<&str>) -> bool {
    if name != SERVICE {
        return false;
    }
    match (new_owner, our_unique) {
        (Some(next), Some(ours)) => next != ours,
        (None, _) => true,
        (_, None) => new_owner.is_none(),
    }
}

fn handle_name_owner_changed(
    registered_unique: &mut Option<String>,
    name: &str,
    new_owner: Option<String>,
    our_unique: Option<&str>,
    planner_name_acquired: bool,
) -> zbus::Result<()> {
    if name != SERVICE {
        return Ok(());
    }
    // Pre-acquisition transitions for the planner name are unrelated owners
    // releasing or a previous instance exiting; they must not terminate
    // startup. Once our own acquisition was observed, any later loss is
    // terminal.
    if planner_name_acquired && planner_name_lost(name, new_owner.as_deref(), our_unique) {
        *registered_unique = None;
        return Err(zbus::Error::Failure(
            "planner service name ownership was lost".to_owned(),
        ));
    }
    *registered_unique = new_owner;
    Ok(())
}

/// Retained manually invoked planner service for the selected host. Emits one
/// structured startup record (host plus selection reason, never the environment
/// value), installs the panic guard beside the broker stream, acquires the
/// planner name without queueing, and serves the world plus the narrow
/// session-scoped opaque intent and native preimage routes until the serving
/// connection or the planner name is lost. No tray coupling; the
/// opaque-intent and native-preimage stores are the sole persistence
/// exceptions.
pub fn run(selection: ServiceSelection) -> zbus::Result<()> {
    set_current_thread_role(PanicRole::Owner);
    let session = BrokerSession::start(selection, None);
    session.log().session_started(selection);
    let endpoint = PlannerEndpoint::with_host(selection.host.host).with_log(session.log());
    let result = serve(endpoint);
    session
        .log()
        .session_stopped(if result.is_ok() { "normal" } else { "closed" });
    session.finish();
    result
}

/// Handle to the single ordered-stream drainer. The same thread covers
/// startup and steady state and is never restarted; it owns the serving
/// connection clone and the stream.
struct ServingObserver {
    thread: std::thread::JoinHandle<zbus::Result<()>>,
    auth: Arc<ServingAuth>,
    connection: Connection,
    log: BrokerLog,
}

impl ServingObserver {
    /// Wait for the steady-state drainer to finish. The service has already
    /// terminated on connection or planner-name loss; terminal causes are
    /// recorded by the drainer itself.
    fn finish(self) -> zbus::Result<()> {
        let Self { thread, log, .. } = self;
        match thread.join() {
            Ok(result) => result,
            Err(_) => {
                log.broker_fault(BrokerFault::ReceiveThreadPanicked);
                Err(zbus::Error::Failure(
                    "planner serving receive thread panicked".to_owned(),
                ))
            }
        }
    }

    /// Test seam mirroring a plain join handle: only the thread's exit is
    /// observed, not the normal terminal error.
    #[cfg(test)]
    fn join(self) -> std::thread::Result<()> {
        self.thread.join().map(|_| ())
    }

    /// Startup failed: close the terminal barrier, close the serving
    /// connection so the blocking iterator wakes, and join the one drainer.
    /// No thread or match registration survives the failed publish.
    fn shutdown(self) {
        let Self {
            thread,
            auth,
            connection,
            ..
        } = self;
        auth.close();
        let _ = connection.close();
        let _ = thread.join();
    }
}

/// Publish the planner object and name behind the ordered authorization
/// observer. The unfiltered stream is created first and its drainer is
/// started before the first blocking startup RPC, so the bounded stream can
/// never block the serving socket during `AddMatch`, identity/baseline
/// capture, object publication, or `RequestName`.
fn publish_serving_endpoint(
    connection: &Connection,
    endpoint: PlannerEndpoint,
) -> zbus::Result<(Arc<ServingAuth>, ServingObserver)> {
    publish_serving_endpoint_inner(connection, endpoint, None, None)
}

/// Publication core. `startup_gate` and `drainer_exited` are test seams:
/// production passes `None`; the private-bus tests use them to hold startup
/// open for a bounded-signal flood and to prove the drainer was joined after a
/// startup failure. They never change serving behavior.
fn publish_serving_endpoint_inner(
    connection: &Connection,
    endpoint: PlannerEndpoint,
    startup_gate: Option<Box<dyn FnOnce() + Send>>,
    drainer_exited: Option<Arc<std::sync::atomic::AtomicBool>>,
) -> zbus::Result<(Arc<ServingAuth>, ServingObserver)> {
    let trusted_name = endpoint.world.host().trusted_owner_name();
    let (auth, messages) = crate::serving_auth::arm(connection, trusted_name)?;
    let our_unique = connection.unique_name().map(ToString::to_string);
    let log = endpoint.log.clone();
    let observer = spawn_serving_observer(
        connection,
        messages,
        endpoint.world.clone(),
        Arc::clone(&auth),
        our_unique,
        log,
        drainer_exited,
    )?;

    let startup = (|| -> zbus::Result<()> {
        crate::serving_auth::subscribe_owner_changes(connection)?;
        crate::serving_auth::capture_startup_state(connection, &auth);
        if let Some(gate) = startup_gate {
            gate();
        }
        let mut endpoint = endpoint;
        endpoint.serving_auth = Some(Arc::clone(&auth));
        connection
            .object_server()
            .at(OBJECT, ServingEndpoint { endpoint })?;
        // DoNotQueue is preserved: another live planner is a startup failure,
        // never a name acquisition deferred behind it.
        request_planner_name(connection)?;
        Ok(())
    })();
    if let Err(error) = startup {
        observer.shutdown();
        return Err(error);
    }
    Ok((auth, observer))
}

fn spawn_serving_observer(
    connection: &Connection,
    messages: MessageIterator,
    world: WorldService,
    auth: Arc<ServingAuth>,
    our_unique: Option<String>,
    log: BrokerLog,
    drainer_exited: Option<Arc<std::sync::atomic::AtomicBool>>,
) -> zbus::Result<ServingObserver> {
    let thread_connection = connection.clone();
    let thread_auth = Arc::clone(&auth);
    let thread_log = log.clone();
    let thread = std::thread::Builder::new()
        .name("planner-serving-receive".to_owned())
        .spawn(move || {
            set_current_thread_role(PanicRole::Worker);
            let result = run_serving_receive_loop(
                &thread_connection,
                messages,
                &world,
                &thread_auth,
                our_unique.as_deref(),
                &thread_log,
            );
            if let Some(exited) = drainer_exited {
                exited.store(true, std::sync::atomic::Ordering::SeqCst);
            }
            result
        })
        .map_err(|error| {
            zbus::Error::Failure(format!("failed to spawn planner receive thread: {error}"))
        })?;
    Ok(ServingObserver {
        thread,
        auth,
        connection: connection.clone(),
        log,
    })
}

/// Drive the serving connection's receive order: apply every
/// `NameOwnerChanged` effect before publishing the message position, so a
/// method handler waiting on its own request position can only observe
/// signals that were received before it.
///
/// The serving socket is shared because only one connection gives daemon
/// signals and incoming requests a total receive order. Continuously draining
/// this stream from before the first startup RPC keeps its bounded queue from
/// blocking that socket: zbus 5.19 uses a 64-slot default queue whose socket
/// reader awaits broadcast delivery instead of dropping messages
/// (`connection/mod.rs:121-126`, `connection/socket_reader.rs:93`), and
/// async-broadcast 0.7.2 defaults to non-overflowing `overflow: false`
/// (`lib.rs:156`). The same drainer then serves steady state; it is never
/// restarted.
///
/// Any loss of the serving connection or the planner name closes the barrier
/// (fail closed) and ends the service.
fn run_serving_receive_loop(
    connection: &Connection,
    messages: MessageIterator,
    world: &WorldService,
    auth: &ServingAuth,
    our_unique: Option<&str>,
    log: &BrokerLog,
) -> zbus::Result<()> {
    let mut registered_unique = our_unique.map(ToOwned::to_owned);
    let mut planner_name_acquired = false;
    for message in messages {
        if auth.is_closed() {
            // Startup failure closed the terminal barrier and this
            // connection; exit so the publisher can join exactly one drainer.
            return Ok(());
        }
        if connection.is_closed() {
            log.broker_fault(BrokerFault::ServingConnectionClosed);
            auth.close();
            return Err(serving_connection_lost_error());
        }
        let message = match message {
            Ok(message) => message,
            Err(_) => {
                log.broker_fault(BrokerFault::ReceiveEnded);
                auth.close();
                return Err(owner_monitor_ended_error());
            }
        };
        let position = message.recv_position();
        if is_name_owner_changed_signal(&message) {
            match decide_owner_signal_with_world(
                message,
                &mut registered_unique,
                our_unique,
                &mut planner_name_acquired,
                Some(world),
                Some(auth),
            ) {
                Ok(OwnerSignalDecision::SkippedMalformed) => {
                    log.owner_signal_skipped("malformed-signal");
                }
                Ok(OwnerSignalDecision::SkippedInvalidArgs) => {
                    log.owner_signal_skipped("invalid-args");
                }
                Ok(OwnerSignalDecision::Handled) => {}
                Err(error) => {
                    log.broker_fault(BrokerFault::NameLost);
                    auth.close();
                    return Err(error);
                }
            };
        }
        auth.mark_processed(position);
    }
    if auth.is_closed() {
        return Ok(());
    }
    log.broker_fault(BrokerFault::ReceiveEnded);
    auth.close();
    Err(owner_monitor_ended_error())
}

fn serve(endpoint: PlannerEndpoint) -> zbus::Result<()> {
    let log = endpoint.log.clone();
    let connection = match Connection::session() {
        Ok(connection) => connection,
        Err(error) => {
            log.broker_fault(BrokerFault::SessionBusUnavailable);
            return Err(error);
        }
    };
    let (_auth, observer) = match publish_serving_endpoint(&connection, endpoint) {
        Ok(published) => published,
        Err(error) => {
            log.broker_fault(BrokerFault::PublicationFailed);
            return Err(error);
        }
    };
    observer.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::test_private_bus::PrivateBus;

    fn kwin_service() -> &'static str {
        Host::default().trusted_owner_name()
    }

    #[test]
    fn contract_identity_is_exact() {
        assert_eq!(SERVICE, "com.omnitiler.Planner");
        assert_eq!(OBJECT, "/com/omnitiler/Planner");
        assert_eq!(INTERFACE, "com.omnitiler.Planner1");
    }

    #[test]
    fn planner_name_request_disallows_queueing() {
        let flags = zbus::fdo::RequestNameFlags::DoNotQueue as u32;
        assert_eq!(flags, 0x04);
        assert_eq!(flags & (0x01 | 0x02), 0);
    }

    #[test]
    fn owner_monitor_uses_fixed_dbus_contract() {
        let rule = crate::serving_auth::owner_changes_match_rule()
            .unwrap()
            .to_string();
        assert!(rule.contains("type='signal'"), "{rule}");
        assert!(rule.contains("sender='org.freedesktop.DBus'"), "{rule}");
        assert!(rule.contains("interface='org.freedesktop.DBus'"), "{rule}");
        assert!(rule.contains("member='NameOwnerChanged'"), "{rule}");
    }

    #[test]
    fn planner_name_loss_is_terminal() {
        assert!(planner_name_lost(SERVICE, None, Some(":1.7")));
        assert!(planner_name_lost(SERVICE, Some(":1.9"), Some(":1.7")));
        assert!(!planner_name_lost(SERVICE, Some(":1.7"), Some(":1.7")));
        assert!(!planner_name_lost(kwin_service(), None, Some(":1.7")));
    }

    #[test]
    fn planner_name_change_handler_exits_on_loss() {
        let mut registered = Some(":1.7".to_owned());
        let result = handle_name_owner_changed(&mut registered, SERVICE, None, Some(":1.7"), true);
        assert!(result.is_err());
        assert_eq!(registered, None);

        // A pre-acquisition transition, for example a previous owner exiting
        // while startup is still publishing, is not a terminal loss.
        let mut registered = Some(":1.7".to_owned());
        let result = handle_name_owner_changed(&mut registered, SERVICE, None, Some(":1.7"), false);
        assert!(result.is_ok());
        assert_eq!(registered, None);

        let mut registered = Some(":1.7".to_owned());
        let result =
            handle_name_owner_changed(&mut registered, kwin_service(), None, Some(":1.7"), true);
        assert!(result.is_ok());
        assert_eq!(registered, Some(":1.7".to_owned()));
    }

    #[test]
    fn same_uid_accepts() {
        let expected = rustix::process::geteuid().as_raw();
        assert!(caller_uid_authorized(Some(expected), expected));
    }

    #[test]
    fn differing_uid_rejects() {
        let expected = rustix::process::geteuid().as_raw();
        let differing = expected.wrapping_add(1);
        assert_ne!(differing, expected);
        assert!(!caller_uid_authorized(Some(differing), expected));
        assert!(!caller_uid_authorized(
            Some(expected.wrapping_add(1000)),
            expected
        ));
    }

    #[test]
    fn unavailable_uid_rejects() {
        let expected = rustix::process::geteuid().as_raw();
        assert!(!caller_uid_authorized(None, expected));
    }

    #[test]
    fn endpoint_is_single_flight_shared() {
        let endpoint = PlannerEndpoint::new();
        let cloned = endpoint.clone();
        assert!(Arc::ptr_eq(&endpoint.intent_lock, &cloned.intent_lock));
        assert!(Arc::ptr_eq(&endpoint.preimage_lock, &cloned.preimage_lock));
        assert!(
            !Arc::ptr_eq(&endpoint.intent_lock, &endpoint.preimage_lock),
            "intent and preimage slots admit on independent locks"
        );
        assert_eq!(
            endpoint.world.generation(),
            cloned.world.generation(),
            "cloned endpoints share one world backend"
        );
    }

    #[test]
    fn intent_lock_is_independent_of_world_lock() {
        // Holding the world single-flight guard must not contend the intent
        // lock: a settled-intent call overlapping a world flight is admitted
        // on its own mutex instead of surfacing busy.
        let endpoint = PlannerEndpoint::without_intent_store();
        let held = endpoint.clone();
        let _world_guard = held
            .world
            .try_acquire_guard()
            .expect("world lock idle in test");
        assert!(
            endpoint.intent_lock.try_lock().is_some(),
            "intent admission must not wait on the world lock"
        );
    }

    #[test]
    fn single_flight_is_non_queuing_bounded() {
        let endpoint = PlannerEndpoint::new();
        let guard = endpoint.intent_lock.try_lock();
        assert!(guard.is_some(), "idle endpoint must acquire");
        assert!(
            endpoint.intent_lock.try_lock().is_none(),
            "contended endpoint must fail fast instead of queueing verify work"
        );
        drop(guard);
        assert!(endpoint.intent_lock.try_lock().is_some());
    }

    #[test]
    fn connection_loss_and_monitor_end_are_errors() {
        let serving = serving_connection_lost_error();
        assert!(serving.to_string().contains("serving connection was lost"));
        let ended = owner_monitor_ended_error();
        assert!(ended.to_string().contains("monitor ended unexpectedly"));
    }

    #[test]
    fn world_method_identity_is_exact_and_distinct() {
        use crate::world_service::{
            DISCOVERY_METHOD, QUEUE_METHOD, READ_METHOD, TAKE_METHOD, WAIT_METHOD, WORLD_METHOD,
        };
        assert_eq!(WORLD_METHOD, "DescribeWorld");
        assert_eq!(DISCOVERY_METHOD, "DiscoverWorld");
        assert_eq!(QUEUE_METHOD, "QueueWorldCommand");
        assert_eq!(TAKE_METHOD, "TakeCommandResult");
        assert_eq!(READ_METHOD, "ReadWorldPresentation");
        assert_eq!(WAIT_METHOD, "WaitWorldWake");
        assert_eq!(WORLD_WAKE_SIGNAL, "WorldWake");
        let methods = [
            WORLD_METHOD,
            DISCOVERY_METHOD,
            QUEUE_METHOD,
            TAKE_METHOD,
            READ_METHOD,
            WAIT_METHOD,
        ];
        for (i, first) in methods.iter().enumerate() {
            for second in &methods[i + 1..] {
                assert_ne!(first, second);
            }
        }
        assert_eq!(SERVICE, "com.omnitiler.Planner");
        assert_eq!(OBJECT, "/com/omnitiler/Planner");
        assert_eq!(INTERFACE, "com.omnitiler.Planner1");
    }

    #[test]
    fn world_method_signature_is_json_string_to_json_string() {
        use crate::world_service::WORLD_METHOD;
        let message = zbus::message::Message::method_call(OBJECT, WORLD_METHOD)
            .unwrap()
            .destination(SERVICE)
            .unwrap()
            .interface(INTERFACE)
            .unwrap()
            .build(&("{\"v\":1}".to_owned(),))
            .unwrap();
        assert_eq!(message.body().signature().to_string(), "s");
        let body: (String,) = message.body().deserialize().unwrap();
        assert_eq!(body.0, "{\"v\":1}");
    }

    #[test]
    fn intent_method_identity_is_exact_and_json_string_shaped() {
        use crate::float_intent_store::{
            INTENT_MAX_REPLY_BYTES, INTENT_MAX_REQUEST_BYTES, MAX_INTENT_DATA_BYTES,
            MAX_INTENT_RECORDS, READ_METHOD, WRITE_METHOD,
        };
        use crate::world_service::{DISCOVERY_METHOD, WORLD_METHOD};
        assert_eq!(READ_METHOD, "ReadFloatIntent");
        assert_eq!(WRITE_METHOD, "WriteFloatIntent");
        assert_ne!(READ_METHOD, WRITE_METHOD);
        assert_ne!(READ_METHOD, WORLD_METHOD);
        assert_ne!(WRITE_METHOD, WORLD_METHOD);
        assert_ne!(READ_METHOD, DISCOVERY_METHOD);
        assert_ne!(WRITE_METHOD, DISCOVERY_METHOD);
        for method in [READ_METHOD, WRITE_METHOD] {
            let message = zbus::message::Message::method_call(OBJECT, method)
                .unwrap()
                .destination(SERVICE)
                .unwrap()
                .interface(INTERFACE)
                .unwrap()
                .build(&("{\"v\":1}".to_owned(),))
                .unwrap();
            assert_eq!(message.body().signature().to_string(), "s");
        }
        // Bounds fit a full opaque snapshot within the 4 MiB envelope.
        assert_eq!(INTENT_MAX_REQUEST_BYTES, 4 * 1024 * 1024);
        assert_eq!(INTENT_MAX_REPLY_BYTES, 4 * 1024 * 1024);
        assert_eq!(MAX_INTENT_RECORDS, 10_000);
        assert_eq!(MAX_INTENT_DATA_BYTES, 1024);
    }

    #[test]
    fn intent_constructors_scope_the_store() {
        // Construction never touches disk: the hermetic seam roots the store
        // at a private directory, and the absent seam disables persistence.
        assert!(
            PlannerEndpoint::without_intent_store()
                .intent_store
                .is_none()
        );
        assert!(
            PlannerEndpoint::without_intent_store()
                .preimage_store
                .is_none()
        );
        let root = std::path::PathBuf::from("/nonexistent-intent-root");
        assert!(
            PlannerEndpoint::with_intent_root(root.clone())
                .intent_store
                .is_some()
        );
        assert!(
            PlannerEndpoint::with_intent_root(root)
                .preimage_store
                .is_some()
        );
    }

    fn fresh_intent_root_with_nanos(nanos: u128) -> std::io::Result<std::path::PathBuf> {
        static NEXT_INTENT_ROOT_SEQ: std::sync::atomic::AtomicU64 =
            std::sync::atomic::AtomicU64::new(0);
        let seq = NEXT_INTENT_ROOT_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "omnitiler-test-intent-root-{}-{}-{}",
            std::process::id(),
            nanos,
            seq
        ));
        let mut builder = std::fs::DirBuilder::new();
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(&root)?;
        Ok(root)
    }

    fn fresh_intent_root() -> std::io::Result<std::path::PathBuf> {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or_default();
        fresh_intent_root_with_nanos(nanos)
    }

    #[test]
    fn fresh_intent_root_same_clock_is_unique_and_private() {
        use std::os::unix::fs::PermissionsExt;

        const THREADS: usize = 8;
        const PER_THREAD: usize = 200;
        let fixed_nanos: u128 = 1_700_000_000_000_000_000;
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(THREADS));
        let mut handles = Vec::with_capacity(THREADS);
        for _ in 0..THREADS {
            let b = barrier.clone();
            handles.push(std::thread::spawn(move || {
                b.wait();
                let mut created = Vec::with_capacity(PER_THREAD);
                for _ in 0..PER_THREAD {
                    let path = fresh_intent_root_with_nanos(fixed_nanos)
                        .expect("same-clock fresh_intent_root_with_nanos must succeed");
                    let mode = std::fs::metadata(&path)
                        .expect("created intent root metadata")
                        .permissions()
                        .mode()
                        & 0o777;
                    assert_eq!(
                        mode, 0o700,
                        "intent root must have private 0700 permissions"
                    );
                    created.push(path);
                }
                created
            }));
        }
        let mut seen = std::collections::HashSet::with_capacity(THREADS * PER_THREAD);
        for handle in handles {
            for path in handle.join().expect("stress worker thread panicked") {
                assert!(seen.insert(path.clone()), "duplicate intent root: {path:?}");
                let _ = std::fs::remove_dir_all(&path);
            }
        }
        assert_eq!(seen.len(), THREADS * PER_THREAD);
    }

    fn serve_intent_endpoint(server: &Connection, endpoint: PlannerEndpoint) {
        server
            .object_server()
            .at(OBJECT, endpoint)
            .expect("serve intent endpoint");
        server
            .request_name(SERVICE)
            .expect("request planner name on private bus");
    }

    fn intent_proxy(client: &Connection) -> zbus::blocking::Proxy<'_> {
        zbus::blocking::Proxy::new(client, SERVICE, OBJECT, INTERFACE).expect("intent proxy")
    }

    fn call_intent(proxy: &zbus::blocking::Proxy<'_>, method: &str, request: &str) -> String {
        let reply: (String,) = proxy
            .call(method, &(request.to_owned(),))
            .expect("intent call answers");
        reply.0
    }

    #[test]
    fn private_bus_intent_without_kwin_owner_is_unavailable() {
        use crate::float_intent_store::READ_METHOD as READ;
        use crate::float_intent_store::WRITE_METHOD as WRITE;
        let bus = PrivateBus::start();
        let server = bus.session();
        let root = match fresh_intent_root() {
            Ok(root) => root,
            Err(err) => {
                eprintln!("SKIP: temp dir unavailable for hermetic intent test: {err}");
                return;
            }
        };
        serve_intent_endpoint(&server, PlannerEndpoint::with_intent_root(root.clone()));
        let client = bus.session();
        // Nobody owns org.kde.KWin here, so the bus-derived namespace is
        // unresolvable: reads degrade empty, writes stay unavailable, and
        // nothing is persisted.
        let proxy = intent_proxy(&client);
        let read: serde_json::Value = serde_json::from_str(&call_intent(
            &proxy,
            READ,
            r#"{"v":2,"correlation_id":"intent-neg-1"}"#,
        ))
        .expect("read reply is JSON");
        assert_eq!(read["outcome"], "degraded");
        assert_eq!(read["correlation_id"], "intent-neg-1");
        assert_eq!(read["reason"], "namespace-unavailable");
        assert_eq!(read["records"].as_array().expect("array").len(), 0);
        let write: serde_json::Value = serde_json::from_str(&call_intent(
            &proxy,
            WRITE,
            r#"{"v":2,"correlation_id":"intent-neg-1","records":[{"win":"win-a","data":"x"}]}"#,
        ))
        .expect("write reply is JSON");
        assert_eq!(write["outcome"], "unavailable");
        assert_eq!(write["reason"], "namespace-unavailable");
        assert!(
            !root.join("omnitiler").exists(),
            "refused writes persist nothing"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn private_bus_kwin_owner_roundtrip_persists_opaque_snapshot() {
        use crate::float_intent_store::READ_METHOD as READ;
        use crate::float_intent_store::WRITE_METHOD as WRITE;
        let bus = PrivateBus::start();
        let server = bus.session();
        let root = match fresh_intent_root() {
            Ok(root) => root,
            Err(err) => {
                eprintln!("SKIP: temp dir unavailable for hermetic intent test: {err}");
                return;
            }
        };
        serve_intent_endpoint(&server, PlannerEndpoint::with_intent_root(root.clone()));
        let client = bus.session();
        // The caller becomes the current KWin owner on the private bus, so
        // its sender unique name authorizes the intent calls.
        client
            .request_name(kwin_service())
            .expect("claim KWin name on private bus");
        let proxy = intent_proxy(&client);
        // A stale peer that is not the KWin owner is rejected in-band.
        let outsider = bus.session();
        let outsider_proxy = intent_proxy(&outsider);
        let rejected: serde_json::Value = serde_json::from_str(&call_intent(
            &outsider_proxy,
            WRITE,
            r#"{"v":2,"correlation_id":"intent-out-1","records":[{"win":"win-a","data":"x"}]}"#,
        ))
        .expect("rejection is JSON");
        assert_eq!(rejected["outcome"], "rejected");
        assert_eq!(rejected["reason"], "not-kwin-owner");
        // Settled opaque records persist the full snapshot through the wire.
        let stored: serde_json::Value = serde_json::from_str(&call_intent(
            &proxy,
            WRITE,
            r#"{"v":2,"correlation_id":"intent-rt-1","records":[{"win":"win-a","data":"{\"v\":1,\"float\":true,\"stickyPrior\":null}"},{"win":"win-b","data":"{\"v\":1,\"float\":false,\"stickyPrior\":null}"}]}"#,
        ))
        .expect("write reply is JSON");
        assert_eq!(stored["outcome"], "stored");
        assert_eq!(stored["v"], 2);
        assert_eq!(stored["stored"], 2);
        // Reads return the opaque records unchanged with bounded counts.
        let read: serde_json::Value = serde_json::from_str(&call_intent(
            &proxy,
            READ,
            r#"{"v":2,"correlation_id":"intent-rt-2"}"#,
        ))
        .expect("read reply is JSON");
        assert_eq!(read["outcome"], "ok");
        assert_eq!(read["v"], 2);
        assert_eq!(read["stored"], 2);
        assert_eq!(read["returned"], 2);
        assert_eq!(read["records"].as_array().expect("array").len(), 2);
        assert_eq!(read["records"][0]["win"], "win-a");
        // Duplicate subjects reject without touching disk.
        let dup: serde_json::Value = serde_json::from_str(&call_intent(
            &proxy,
            WRITE,
            r#"{"v":2,"correlation_id":"intent-rt-3","records":[{"win":"win-a","data":"x"},{"win":"win-a","data":"y"}]}"#,
        ))
        .expect("rejection is JSON");
        assert_eq!(dup["outcome"], "rejected");
        assert_eq!(dup["reason"], "invalid-members");
        // Overbound data rejects without touching disk.
        let over_data = "x".repeat(1025);
        let over_body = format!(
            r#"{{"v":2,"correlation_id":"intent-rt-over","records":[{{"win":"win-a","data":"{over_data}"}}]}}"#
        );
        let over: serde_json::Value = serde_json::from_str(&call_intent(&proxy, WRITE, &over_body))
            .expect("rejection is JSON");
        assert_eq!(over["outcome"], "rejected");
        assert_eq!(over["reason"], "invalid-members");
        // Invalid subjects reject without touching disk.
        let bad: serde_json::Value = serde_json::from_str(&call_intent(
            &proxy,
            WRITE,
            r#"{"v":2,"correlation_id":"intent-rt-bad","records":[{"win":"bad id","data":"x"}]}"#,
        ))
        .expect("rejection is JSON");
        assert_eq!(bad["outcome"], "rejected");
        assert_eq!(bad["reason"], "invalid-members");
        // The rejected writes left the stored snapshot unchanged.
        let kept: serde_json::Value = serde_json::from_str(&call_intent(
            &proxy,
            READ,
            r#"{"v":2,"correlation_id":"intent-rt-kept"}"#,
        ))
        .expect("read reply is JSON");
        assert_eq!(kept["stored"], 2);
        assert_eq!(kept["records"][0]["win"], "win-a");
        // Old v1 wire bodies reject as invalid-request.
        let old_wire: serde_json::Value = serde_json::from_str(&call_intent(
            &proxy,
            READ,
            r#"{"v":1,"correlation_id":"intent-rt-old"}"#,
        ))
        .expect("rejection is JSON");
        assert_eq!(old_wire["outcome"], "rejected");
        assert_eq!(old_wire["reason"], "invalid-request");
        // Explicit replacement swaps the full snapshot; empty clears.
        let replaced: serde_json::Value = serde_json::from_str(&call_intent(
            &proxy,
            WRITE,
            r#"{"v":2,"correlation_id":"intent-rt-4","records":[{"win":"win-c","data":"z"}]}"#,
        ))
        .expect("write reply is JSON");
        assert_eq!(replaced["outcome"], "stored");
        assert_eq!(replaced["stored"], 1);
        let cleared: serde_json::Value = serde_json::from_str(&call_intent(
            &proxy,
            WRITE,
            r#"{"v":2,"correlation_id":"intent-rt-5","records":[]}"#,
        ))
        .expect("clear reply is JSON");
        assert_eq!(cleared["outcome"], "stored");
        assert_eq!(cleared["stored"], 0);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn private_bus_gnome_selected_owner_authorizes_and_fails_closed() {
        use crate::float_intent_store::WRITE_METHOD as WRITE;
        let bus = PrivateBus::start();
        let server = bus.session();
        let root = match fresh_intent_root() {
            Ok(root) => root,
            Err(err) => {
                eprintln!("SKIP: temp dir unavailable for hermetic intent test: {err}");
                return;
            }
        };
        serve_intent_endpoint(
            &server,
            PlannerEndpoint::with_host_and_intent_root(Host::Gnome, root.clone()),
        );
        // A peer owning only the KDE name is not the selected GNOME owner:
        // the namespace stays unavailable and nothing is persisted.
        let wrong_owner = bus.session();
        wrong_owner
            .request_name(Host::Kde.trusted_owner_name())
            .expect("claim KDE name on private bus");
        let owner = bus.session();
        let owner_proxy = intent_proxy(&owner);
        let unavailable: serde_json::Value = serde_json::from_str(&call_intent(
            &owner_proxy,
            WRITE,
            r#"{"v":2,"correlation_id":"gnome-neg-1","records":[{"win":"win-a","data":"x"}]}"#,
        ))
        .expect("unavailable reply is JSON");
        assert_eq!(unavailable["outcome"], "unavailable");
        assert_eq!(unavailable["reason"], "namespace-unavailable");
        assert!(
            !root.join("omnitiler").exists(),
            "refused writes persist nothing"
        );
        // Claiming the selected GNOME owner name authorizes that sender and
        // rejects the same-UID KDE-name owner.
        owner
            .request_name(Host::Gnome.trusted_owner_name())
            .expect("claim GNOME name on private bus");
        let wrong_proxy = intent_proxy(&wrong_owner);
        let rejected: serde_json::Value = serde_json::from_str(&call_intent(
            &wrong_proxy,
            WRITE,
            r#"{"v":2,"correlation_id":"gnome-out-1","records":[{"win":"win-a","data":"x"}]}"#,
        ))
        .expect("rejection is JSON");
        assert_eq!(rejected["outcome"], "rejected");
        assert_eq!(rejected["reason"], "not-kwin-owner");
        let stored: serde_json::Value = serde_json::from_str(&call_intent(
            &owner_proxy,
            WRITE,
            r#"{"v":2,"correlation_id":"gnome-rt-1","records":[{"win":"win-a","data":"x"}]}"#,
        ))
        .expect("write reply is JSON");
        assert_eq!(stored["outcome"], "stored");
        assert_eq!(stored["stored"], 1);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn private_bus_old_v1_file_degrades_and_next_write_replaces() {
        use crate::float_intent_store::READ_METHOD as READ;
        use crate::float_intent_store::WRITE_METHOD as WRITE;
        let bus = PrivateBus::start();
        let server = bus.session();
        let root = match fresh_intent_root() {
            Ok(root) => root,
            Err(err) => {
                eprintln!("SKIP: temp dir unavailable for hermetic intent test: {err}");
                return;
            }
        };
        serve_intent_endpoint(&server, PlannerEndpoint::with_intent_root(root.clone()));
        let client = bus.session();
        client
            .request_name(kwin_service())
            .expect("claim KWin name on private bus");
        let proxy = intent_proxy(&client);
        // The rejected v1 membership body is unsupported: it degrades through
        // the existing empty path with a fixed reason and no conversion.
        std::fs::create_dir_all(root.join("omnitiler")).expect("project dir");
        std::fs::write(
            root.join("omnitiler").join("float-intent.json"),
            br#"{"v":1,"bus":"x","kwin":"y","members":["win-a"],"tile":["win-t"]}"#,
        )
        .expect("plant old file");
        // Fix the planted dir/file modes to the private gates (0700/0600)
        // without touching production creation paths.
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700))
                .expect("root mode");
            std::fs::set_permissions(
                root.join("omnitiler"),
                std::fs::Permissions::from_mode(0o700),
            )
            .expect("project mode");
            std::fs::set_permissions(
                root.join("omnitiler").join("float-intent.json"),
                std::fs::Permissions::from_mode(0o600),
            )
            .expect("file mode");
        }
        // Unsupported storage shape rejects before namespace comparison;
        // the matching-namespace case is also covered by the store unit test.
        let read: serde_json::Value = serde_json::from_str(&call_intent(
            &proxy,
            READ,
            r#"{"v":2,"correlation_id":"intent-old-1"}"#,
        ))
        .expect("read reply is JSON");
        assert_eq!(read["outcome"], "degraded");
        assert_eq!(read["records"].as_array().expect("array").len(), 0);
        assert_eq!(read["reason"], "corrupt");
        // The next full v2 snapshot replaces the old file atomically.
        let stored: serde_json::Value = serde_json::from_str(&call_intent(
            &proxy,
            WRITE,
            r#"{"v":2,"correlation_id":"intent-old-2","records":[{"win":"win-b","data":"z"}]}"#,
        ))
        .expect("write reply is JSON");
        assert_eq!(stored["outcome"], "stored");
        assert_eq!(stored["stored"], 1);
        let reread: serde_json::Value = serde_json::from_str(&call_intent(
            &proxy,
            READ,
            r#"{"v":2,"correlation_id":"intent-old-3"}"#,
        ))
        .expect("read reply is JSON");
        assert_eq!(reread["outcome"], "ok");
        assert_eq!(reread["stored"], 1);
        assert_eq!(reread["records"][0]["win"], "win-b");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn private_bus_intent_proceeds_while_world_flight_held() {
        use crate::float_intent_store::WRITE_METHOD as WRITE;
        let bus = PrivateBus::start();
        let server = bus.session();
        let root = match fresh_intent_root() {
            Ok(root) => root,
            Err(err) => {
                eprintln!("SKIP: temp dir unavailable for hermetic intent test: {err}");
                return;
            }
        };
        let endpoint = PlannerEndpoint::with_intent_root(root.clone());
        // Simulate an in-flight world call holding the world single-flight
        // guard: the intent route must still be admitted on its own lock,
        // never surfacing the world's busy error. The guard is held through
        // a cloned endpoint so the serving endpoint can move into the
        // object server.
        let held = endpoint.clone();
        let _world_guard = held
            .world
            .try_acquire_guard()
            .expect("world lock idle in test");
        serve_intent_endpoint(&server, endpoint);
        let client = bus.session();
        client
            .request_name(kwin_service())
            .expect("claim KWin name on private bus");
        let stored: serde_json::Value = serde_json::from_str(&call_intent(
            &intent_proxy(&client),
            WRITE,
            r#"{"v":2,"correlation_id":"intent-lock-1","records":[{"win":"win-a","data":"x"}]}"#,
        ))
        .expect("write reply is JSON");
        assert_eq!(stored["outcome"], "stored");
        assert_eq!(stored["stored"], 1);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn private_bus_cross_store_reads_do_not_contend_same_store_stays_busy() {
        use crate::float_intent_store::READ_METHOD as INTENT_READ;
        use crate::native_preimage_store::READ_METHOD as PREIMAGE_READ;
        let bus = PrivateBus::start();
        let server = bus.session();
        let root = fresh_intent_root().unwrap_or_else(|err| {
            panic!("temp dir unavailable for hermetic cross-store test: {err}")
        });
        let endpoint = PlannerEndpoint::with_intent_root(root.clone());
        // Simulate one in-flight intent read holding its single-flight
        // guard across the endpoint authorization await: a second read on
        // the other store must still be admitted (independent locks), while
        // a second read on the same store must stay busy. The guard is held
        // through a cloned endpoint so the serving endpoint can move into
        // the object server; the follow-up calls run the real D-Bus
        // admission path including the same-UID plus KWin-owner awaits.
        let held = endpoint.clone();
        let _intent_guard = held
            .intent_lock
            .try_lock()
            .expect("intent lock idle in test");
        serve_intent_endpoint(&server, endpoint);
        let client = bus.session();
        claim_kwin_name(&client);
        let proxy = intent_proxy(&client);
        // Same store stays non-queuing busy while its guard is held.
        let busy: Result<(String,), zbus::Error> = proxy.call(
            INTENT_READ,
            &(r#"{"v":2,"correlation_id":"intent-cross-busy"}"#.to_owned(),),
        );
        let busy_error = busy.expect_err("same-store intent read must stay busy");
        assert!(
            busy_error.to_string().contains("planner is busy"),
            "same-store busy keeps the fixed message, got {busy_error}"
        );
        // Cross store must not contend the held intent guard: the real
        // preimage read runs its own admission plus authorization awaits
        // and answers ok (missing content reads plain empty).
        let cross: Result<(String,), zbus::Error> = proxy.call(
            PREIMAGE_READ,
            &(r#"{"v":1,"correlation_id":"preimage-cross-1"}"#.to_owned(),),
        );
        let (reply,) = cross.expect("preimage read must not contend the intent lock");
        let parsed: serde_json::Value =
            serde_json::from_str(&reply).expect("preimage reply is JSON");
        assert_eq!(parsed["outcome"], "ok");
        assert_eq!(parsed["correlation_id"], "preimage-cross-1");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn preimage_method_identity_is_exact_and_json_string_shaped() {
        use crate::native_preimage_store::{READ_METHOD, WRITE_METHOD};
        use crate::world_service::{DISCOVERY_METHOD, WORLD_METHOD};
        assert_eq!(READ_METHOD, "ReadNativePreimage");
        assert_eq!(WRITE_METHOD, "WriteNativePreimage");
        assert_ne!(READ_METHOD, WRITE_METHOD);
        assert_ne!(READ_METHOD, WORLD_METHOD);
        assert_ne!(WRITE_METHOD, WORLD_METHOD);
        assert_ne!(READ_METHOD, DISCOVERY_METHOD);
        assert_ne!(WRITE_METHOD, DISCOVERY_METHOD);
        for method in [READ_METHOD, WRITE_METHOD] {
            let message = zbus::message::Message::method_call(OBJECT, method)
                .unwrap()
                .destination(SERVICE)
                .unwrap()
                .interface(INTERFACE)
                .unwrap()
                .build(&("{\"v\":1}".to_owned(),))
                .unwrap();
            assert_eq!(message.body().signature().to_string(), "s");
        }
    }

    fn preimage_record_body(win: &str) -> String {
        format!(
            "{{\"win\":\"{win}\",\"maximize_mode\":3,\"fullscreen\":true,\
              \"desktops\":[\"desk-1\"],\"stacking\":{{\"above\":true,\"below\":false}}}}"
        )
    }

    fn partial_preimage_body(win: &str) -> String {
        format!(
            "{{\"win\":\"{win}\",\"maximize_mode\":1,\"fullscreen\":null,\
              \"desktops\":[],\"stacking\":null}}"
        )
    }

    /// Claim the KWin name on the private bus, waiting for a prior owner's
    /// disconnect to release it. Panics (never silently skips) when the
    /// name cannot become primary here.
    fn claim_kwin_name(connection: &Connection) {
        connection
            .request_name(kwin_service())
            .expect("request KWin name on private bus");
        let proxy = zbus::blocking::fdo::DBusProxy::new(connection).expect("bus proxy");
        let service: zbus::names::BusName<'_> = kwin_service().try_into().expect("service name");
        let ours = connection.unique_name().map(|name| name.to_string());
        let start = std::time::Instant::now();
        loop {
            match proxy.get_name_owner(service.clone()) {
                Ok(owner) if Some(owner.to_string()) == ours => return,
                _ if start.elapsed() < std::time::Duration::from_secs(5) => {
                    std::thread::sleep(std::time::Duration::from_millis(25));
                }
                _ => panic!("could not claim KWin name on private bus"),
            }
        }
    }

    #[test]
    fn private_bus_preimage_without_kwin_owner_is_unavailable() {
        use crate::native_preimage_store::READ_METHOD as READ;
        use crate::native_preimage_store::WRITE_METHOD as WRITE;
        let bus = PrivateBus::start();
        let server = bus.session();
        let root = fresh_intent_root()
            .unwrap_or_else(|err| panic!("temp dir unavailable for hermetic preimage test: {err}"));
        serve_intent_endpoint(&server, PlannerEndpoint::with_intent_root(root.clone()));
        let client = bus.session();
        // Nobody owns org.kde.KWin here, so the bus-derived namespace is
        // unresolvable: reads degrade empty, writes stay unavailable, and
        // nothing is persisted.
        let proxy = intent_proxy(&client);
        let read: serde_json::Value = serde_json::from_str(&call_intent(
            &proxy,
            READ,
            r#"{"v":1,"correlation_id":"preimage-neg-1"}"#,
        ))
        .expect("read reply is JSON");
        assert_eq!(read["outcome"], "degraded");
        assert_eq!(read["correlation_id"], "preimage-neg-1");
        assert_eq!(read["reason"], "namespace-unavailable");
        assert_eq!(read["records"].as_array().expect("array").len(), 0);
        let write: serde_json::Value = serde_json::from_str(&call_intent(
            &proxy,
            WRITE,
            &format!(
                "{{\"v\":1,\"correlation_id\":\"preimage-neg-1\",\"records\":[{}]}}",
                preimage_record_body("win-a"),
            ),
        ))
        .expect("write reply is JSON");
        assert_eq!(write["outcome"], "unavailable");
        assert_eq!(write["reason"], "namespace-unavailable");
        assert!(
            !root.join("omnitiler").exists(),
            "refused writes persist nothing"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn private_bus_kwin_owner_preimage_coupled_roundtrip() {
        use crate::float_intent_store::READ_METHOD as INTENT_READ;
        use crate::float_intent_store::WRITE_METHOD as INTENT_WRITE;
        use crate::native_preimage_store::READ_METHOD as READ;
        use crate::native_preimage_store::WRITE_METHOD as WRITE;
        let bus = PrivateBus::start();
        let server = bus.session();
        let root = fresh_intent_root()
            .unwrap_or_else(|err| panic!("temp dir unavailable for hermetic preimage test: {err}"));
        serve_intent_endpoint(&server, PlannerEndpoint::with_intent_root(root.clone()));
        let client = bus.session();
        // The caller becomes the current KWin owner on the private bus, so
        // its sender unique name authorizes the preimage calls.
        claim_kwin_name(&client);
        let proxy = intent_proxy(&client);
        // A stale peer that is not the KWin owner is rejected in-band on
        // both routes (same-UID alone never authorizes).
        let outsider = bus.session();
        let outsider_proxy = intent_proxy(&outsider);
        for method in [READ, WRITE] {
            let body = if method == WRITE {
                format!(
                    "{{\"v\":1,\"correlation_id\":\"preimage-out-1\",\"records\":[{}]}}",
                    preimage_record_body("win-a"),
                )
            } else {
                r#"{"v":1,"correlation_id":"preimage-out-1"}"#.to_owned()
            };
            let rejected: serde_json::Value =
                serde_json::from_str(&call_intent(&outsider_proxy, method, &body))
                    .expect("rejection is JSON");
            assert_eq!(rejected["outcome"], "rejected", "{method}");
            assert_eq!(rejected["reason"], "not-kwin-owner", "{method}");
            assert_eq!(rejected["v"], 1, "{method}");
        }
        // Missing content reads plain empty before any write.
        let empty: serde_json::Value = serde_json::from_str(&call_intent(
            &proxy,
            READ,
            r#"{"v":1,"correlation_id":"preimage-rt-0"}"#,
        ))
        .expect("read reply is JSON");
        assert_eq!(empty["outcome"], "ok");
        assert_eq!(empty["stored"], 0);
        assert_eq!(empty["records"].as_array().expect("array").len(), 0);
        // Settled coupled preimages persist the full snapshot through the
        // wire: exact maximize axes, fullscreen flag, sticky memberships,
        // and paired stacking, with partial records keeping null slots.
        let stored: serde_json::Value = serde_json::from_str(&call_intent(
            &proxy,
            WRITE,
            &format!(
                "{{\"v\":1,\"correlation_id\":\"preimage-rt-1\",\"records\":[{},{}]}}",
                preimage_record_body("win-a"),
                partial_preimage_body("win-b"),
            ),
        ))
        .expect("write reply is JSON");
        assert_eq!(stored["outcome"], "stored");
        assert_eq!(stored["v"], 1);
        assert_eq!(stored["stored"], 2);
        let read: serde_json::Value = serde_json::from_str(&call_intent(
            &proxy,
            READ,
            r#"{"v":1,"correlation_id":"preimage-rt-2"}"#,
        ))
        .expect("read reply is JSON");
        assert_eq!(read["outcome"], "ok");
        assert_eq!(read["v"], 1);
        assert_eq!(read["stored"], 2);
        assert_eq!(read["returned"], 2);
        assert_eq!(read["records"].as_array().expect("array").len(), 2);
        assert_eq!(read["records"][0]["win"], "win-a");
        assert_eq!(read["records"][0]["maximize_mode"], 3);
        assert_eq!(read["records"][0]["fullscreen"], true);
        assert_eq!(
            read["records"][0]["desktops"],
            serde_json::json!(["desk-1"])
        );
        assert_eq!(
            read["records"][0]["stacking"],
            serde_json::json!({"above": true, "below": false})
        );
        // Untouched slots stay null and distinguishable from set ones.
        assert_eq!(read["records"][1]["maximize_mode"], 1);
        assert_eq!(read["records"][1]["fullscreen"], serde_json::Value::Null);
        assert_eq!(read["records"][1]["desktops"], serde_json::json!([]));
        assert_eq!(read["records"][1]["stacking"], serde_json::Value::Null);
        // The separate slot leaves the opaque intent file alone: an intent
        // snapshot roundtrips unchanged beside the preimages.
        let intent_stored: serde_json::Value = serde_json::from_str(&call_intent(
            &proxy,
            INTENT_WRITE,
            r#"{"v":2,"correlation_id":"preimage-rt-intent","records":[{"win":"win-a","data":"x"}]}"#,
        ))
        .expect("write reply is JSON");
        assert_eq!(intent_stored["outcome"], "stored");
        let intent_read: serde_json::Value = serde_json::from_str(&call_intent(
            &proxy,
            INTENT_READ,
            r#"{"v":2,"correlation_id":"preimage-rt-intent-r"}"#,
        ))
        .expect("read reply is JSON");
        assert_eq!(intent_read["outcome"], "ok");
        assert_eq!(intent_read["records"][0]["data"], "x");
        let kept: serde_json::Value = serde_json::from_str(&call_intent(
            &proxy,
            READ,
            r#"{"v":1,"correlation_id":"preimage-rt-kept"}"#,
        ))
        .expect("read reply is JSON");
        assert_eq!(kept["stored"], 2);
        // Duplicate subjects reject without touching disk.
        let dup: serde_json::Value = serde_json::from_str(&call_intent(
            &proxy,
            WRITE,
            &format!(
                "{{\"v\":1,\"correlation_id\":\"preimage-rt-3\",\"records\":[{},{}]}}",
                preimage_record_body("win-a"),
                preimage_record_body("win-a"),
            ),
        ))
        .expect("rejection is JSON");
        assert_eq!(dup["outcome"], "rejected");
        assert_eq!(dup["reason"], "invalid-members");
        assert_eq!(dup["v"], 1);
        // Out-of-range maximize axes reject without touching disk.
        let bad_mode: serde_json::Value = serde_json::from_str(&call_intent(
            &proxy,
            WRITE,
            r#"{"v":1,"correlation_id":"preimage-rt-mode","records":[{"win":"win-a","maximize_mode":4,"fullscreen":null,"desktops":null,"stacking":null}]}"#,
        ))
        .expect("rejection is JSON");
        assert_eq!(bad_mode["outcome"], "rejected");
        assert_eq!(bad_mode["reason"], "invalid-members");
        assert_eq!(bad_mode["v"], 1);
        // All-null slots reject without touching disk.
        let all_null: serde_json::Value = serde_json::from_str(&call_intent(
            &proxy,
            WRITE,
            r#"{"v":1,"correlation_id":"preimage-rt-null","records":[{"win":"win-a","maximize_mode":null,"fullscreen":null,"desktops":null,"stacking":null}]}"#,
        ))
        .expect("rejection is JSON");
        assert_eq!(all_null["outcome"], "rejected");
        assert_eq!(all_null["reason"], "invalid-members");
        assert_eq!(all_null["v"], 1);
        // Both-true stacking stores as ordinary raw facts with no
        // acquisition permission implied.
        let both_true: serde_json::Value = serde_json::from_str(&call_intent(
            &proxy,
            WRITE,
            r#"{"v":1,"correlation_id":"preimage-rt-both","records":[{"win":"win-both","maximize_mode":null,"fullscreen":null,"desktops":null,"stacking":{"above":true,"below":true}}]}"#,
        ))
        .expect("write reply is JSON");
        assert_eq!(both_true["outcome"], "stored");
        assert_eq!(both_true["stored"], 1);
        assert_eq!(both_true["v"], 1);
        let both_read: serde_json::Value = serde_json::from_str(&call_intent(
            &proxy,
            READ,
            r#"{"v":1,"correlation_id":"preimage-rt-both-r"}"#,
        ))
        .expect("read reply is JSON");
        assert_eq!(both_read["stored"], 1);
        assert_eq!(
            both_read["records"][0]["stacking"],
            serde_json::json!({"above": true, "below": true})
        );
        // Restore the two-record snapshot for the checks below.
        let restored: serde_json::Value = serde_json::from_str(&call_intent(
            &proxy,
            WRITE,
            &format!(
                "{{\"v\":1,\"correlation_id\":\"preimage-rt-restore\",\"records\":[{},{}]}}",
                preimage_record_body("win-a"),
                partial_preimage_body("win-b"),
            ),
        ))
        .expect("write reply is JSON");
        assert_eq!(restored["outcome"], "stored");
        assert_eq!(restored["stored"], 2);
        // Wrong-typed members reject as invalid-request in v1 shape.
        let bad_type: serde_json::Value = serde_json::from_str(&call_intent(
            &proxy,
            WRITE,
            r#"{"v":1,"correlation_id":"preimage-rt-type","records":[{"win":"win-a","maximize_mode":"3","fullscreen":null,"desktops":null,"stacking":null}]}"#,
        ))
        .expect("rejection is JSON");
        assert_eq!(bad_type["outcome"], "rejected");
        assert_eq!(bad_type["reason"], "invalid-request");
        assert_eq!(bad_type["v"], 1);
        // Old opaque-intent wire version is not accepted here, in v1 shape.
        let old_wire: serde_json::Value = serde_json::from_str(&call_intent(
            &proxy,
            READ,
            r#"{"v":2,"correlation_id":"preimage-rt-old"}"#,
        ))
        .expect("rejection is JSON");
        assert_eq!(old_wire["outcome"], "rejected");
        assert_eq!(old_wire["reason"], "invalid-request");
        assert_eq!(old_wire["v"], 1);
        // The rejected writes left the stored snapshot unchanged.
        let reread: serde_json::Value = serde_json::from_str(&call_intent(
            &proxy,
            READ,
            r#"{"v":1,"correlation_id":"preimage-rt-reread"}"#,
        ))
        .expect("read reply is JSON");
        assert_eq!(reread["stored"], 2);
        assert_eq!(reread["records"][0]["win"], "win-a");
        // Explicit replacement swaps the full snapshot; empty clears.
        let replaced: serde_json::Value = serde_json::from_str(&call_intent(
            &proxy,
            WRITE,
            &format!(
                "{{\"v\":1,\"correlation_id\":\"preimage-rt-4\",\"records\":[{}]}}",
                preimage_record_body("win-c"),
            ),
        ))
        .expect("write reply is JSON");
        assert_eq!(replaced["outcome"], "stored");
        assert_eq!(replaced["stored"], 1);
        let cleared: serde_json::Value = serde_json::from_str(&call_intent(
            &proxy,
            WRITE,
            r#"{"v":1,"correlation_id":"preimage-rt-5","records":[]}"#,
        ))
        .expect("clear reply is JSON");
        assert_eq!(cleared["outcome"], "stored");
        assert_eq!(cleared["stored"], 0);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn private_bus_preimage_namespace_mismatch_reads_empty() {
        use crate::native_preimage_store::READ_METHOD as READ;
        use crate::native_preimage_store::WRITE_METHOD as WRITE;
        let bus = PrivateBus::start();
        let server = bus.session();
        let root = fresh_intent_root()
            .unwrap_or_else(|err| panic!("temp dir unavailable for hermetic preimage test: {err}"));
        serve_intent_endpoint(&server, PlannerEndpoint::with_intent_root(root.clone()));
        let first = bus.session();
        claim_kwin_name(&first);
        {
            let proxy = intent_proxy(&first);
            let stored: serde_json::Value = serde_json::from_str(&call_intent(
                &proxy,
                WRITE,
                &format!(
                    "{{\"v\":1,\"correlation_id\":\"preimage-ns-1\",\"records\":[{}]}}",
                    preimage_record_body("win-a"),
                ),
            ))
            .expect("write reply is JSON");
            assert_eq!(stored["outcome"], "stored");
        }
        // A KWin restart invalidates the namespace: the new owner reads
        // usable empty (ok, zero counts) instead of stale preimages, and
        // its next write atomically replaces the stale file.
        drop(first);
        let second = bus.session();
        claim_kwin_name(&second);
        let proxy = intent_proxy(&second);
        let read: serde_json::Value = serde_json::from_str(&call_intent(
            &proxy,
            READ,
            r#"{"v":1,"correlation_id":"preimage-ns-2"}"#,
        ))
        .expect("read reply is JSON");
        assert_eq!(read["outcome"], "ok");
        assert_eq!(read["records"].as_array().expect("array").len(), 0);
        assert_eq!(read["stored"], 0);
        assert_eq!(read["returned"], 0);
        let replaced: serde_json::Value = serde_json::from_str(&call_intent(
            &proxy,
            WRITE,
            &format!(
                "{{\"v\":1,\"correlation_id\":\"preimage-ns-3\",\"records\":[{}]}}",
                preimage_record_body("win-b"),
            ),
        ))
        .expect("write reply is JSON");
        assert_eq!(replaced["outcome"], "stored");
        assert_eq!(replaced["stored"], 1);
        let reread: serde_json::Value = serde_json::from_str(&call_intent(
            &proxy,
            READ,
            r#"{"v":1,"correlation_id":"preimage-ns-4"}"#,
        ))
        .expect("read reply is JSON");
        assert_eq!(reread["outcome"], "ok");
        assert_eq!(reread["stored"], 1);
        assert_eq!(reread["records"][0]["win"], "win-b");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn private_bus_preimage_symlinked_slot_fails_closed() {
        use crate::native_preimage_store::READ_METHOD as READ;
        use crate::native_preimage_store::WRITE_METHOD as WRITE;
        let bus = PrivateBus::start();
        let server = bus.session();
        let root = fresh_intent_root()
            .unwrap_or_else(|err| panic!("temp dir unavailable for hermetic preimage test: {err}"));
        serve_intent_endpoint(&server, PlannerEndpoint::with_intent_root(root.clone()));
        let client = bus.session();
        claim_kwin_name(&client);
        let proxy = intent_proxy(&client);
        // Plant a linked slot file plus foreign bytes through paths (test
        // setup only): the anchored service path must refuse both routes
        // and leave the foreign bytes untouched.
        let foreign = root.join("foreign-preimage.json");
        let sentinel = br#"{"v":1,"bus":"x","kwin":"y","records":[]}"#;
        std::fs::write(&foreign, sentinel).expect("foreign");
        std::fs::create_dir_all(root.join("omnitiler")).expect("project dir");
        std::os::unix::fs::symlink(
            &foreign,
            root.join("omnitiler").join("native-preimage.json"),
        )
        .expect("slot link");
        let read: serde_json::Value = serde_json::from_str(&call_intent(
            &proxy,
            READ,
            r#"{"v":1,"correlation_id":"preimage-link-1"}"#,
        ))
        .expect("read reply is JSON");
        assert_eq!(read["outcome"], "degraded");
        assert_eq!(read["reason"], "unreadable");
        assert_eq!(read["records"].as_array().expect("array").len(), 0);
        let write: serde_json::Value = serde_json::from_str(&call_intent(
            &proxy,
            WRITE,
            &format!(
                "{{\"v\":1,\"correlation_id\":\"preimage-link-2\",\"records\":[{}]}}",
                preimage_record_body("win-a"),
            ),
        ))
        .expect("write reply is JSON");
        assert_eq!(write["outcome"], "unavailable");
        assert_eq!(write["reason"], "store-unavailable");
        assert_eq!(std::fs::read(&foreign).expect("foreign"), sentinel);
        let _ = std::fs::remove_dir_all(&root);
    }

    fn handshake_request(adapter: &str, req: &str) -> String {
        format!(
            "{{\"type\":\"handshake\",\"v\":4,\"adapter\":\"{adapter}\",\"req\":\"{req}\",\
              \"applicationIdentity\":{{\"appId\":null,\"executable\":\"/usr/bin/kwin\",\
              \"processId\":\"pid-own-1\"}},\
              \"capabilities\":{{\"hostOwned\":false,\"equalCount\":false,\"sharedNativeRoster\":false,\"birthClear\":false,\
              \"nativeSelectorScope\":\"per-output\",\"windowSuppression\":false,\
              \"maximize\":false,\"fullscreen\":false,\"nativeSticky\":false,\"above\":false,\
              \"warp\":false,\"tiledFloatTransfer\":false,\"unavailableFacts\":[],\"detachedFullscreenView\":false,\"nonOverlayPager\":false}}}}"
        )
    }

    fn settings_request(adapter: &str, generation: &str, req: &str) -> String {
        format!(
            "{{\"type\":\"settings\",\"v\":4,\"adapter\":\"{adapter}\",\"gen\":\"{generation}\",\
              \"req\":\"{req}\",\"rev\":\"1\",\"values\":{{}}}}"
        )
    }

    // Reports wait for initial settings: handshake binds the producer
    // lifetime, settings unlock readiness, and only then do captures
    // evaluate. Returns the serving generation.
    fn discover_full(proxy: &zbus::blocking::Proxy<'_>, adapter: &str, req: &str) -> String {
        use crate::world_service::DISCOVERY_METHOD;
        let discovery: serde_json::Value = serde_json::from_str(&call_intent(
            proxy,
            DISCOVERY_METHOD,
            &handshake_request(adapter, req),
        ))
        .expect("discovery reply is JSON");
        assert_eq!(discovery["ready"], false);
        let generation = discovery["gen"].as_str().expect("gen").to_owned();
        let settings: serde_json::Value = serde_json::from_str(&call_intent(
            proxy,
            DISCOVERY_METHOD,
            &settings_request(adapter, &generation, "settings-1"),
        ))
        .expect("settings reply is JSON");
        assert_eq!(settings["status"], "accepted");
        generation
    }

    // Genuine v4 capture facts: one complete screen, no inventory, the
    // strict v4 presentation ingress plus `rendererInput`, no `views` or
    // settings keys. The broker stamps the sequencing namespace.
    fn capture_inner() -> String {
        "{\
          \"screens\":[{\"out\":\"DP-1\",\"full\":[0,0,1920,1080],\
          \"work\":[0,0,1920,1040],\"complete\":true,\"scale\":1,\
          \"identity\":{\"manufacturer\":null,\"model\":null,\"serial\":null,\
          \"connector\":null}}],\
          \"windows\":[],\"closed\":[],\"native\":[],\
          \"focused\":\"\",\"foregroundKnown\":false,\
          \"complete\":true,\"gesture\":false,\"cursor\":null,\
          \"pointerActivity\":null,\"warpSpent\":null,\"actionForeground\":null,\"actionCached\":null,\
          \"actionOutputs\":[\"DP-1\"],\
          \"presentation\":{\"foreground\":\"\",\"minimized\":false,\"maximized\":false,\
          \"fullscreen\":false,\"hostHidden\":false,\"hiddenWorkspace\":false,\
          \"frame\":null,\"chordHeld\":false,\"moveWindow\":\"\",\
          \"pagerOrder\":[],\"pagerFrames\":[],\"witness\":null,\
          \"foregroundOut\":null},\
          \"intentRecords\":[],\"propertyAttempts\":[],\"focusFeedback\":[],\"focusChanges\":null,\
          \"rendererInput\":null}"
            .to_owned()
    }

    fn capture_envelope(adapter: &str, generation: &str, source: &str, seq: u64) -> String {
        format!(
            "{{\"v\":4,\"adapter\":\"{adapter}\",\"gen\":\"{generation}\",\
              \"source\":\"{source}\",\"sourceSeq\":\"{seq}\",\
              \"nativeInvalid\":\"{seq}\",\"report\":{}}}",
            capture_inner(),
        )
    }

    #[test]
    fn private_bus_world_broker_splits_capture_and_query_roles() {
        use crate::world_service::WORLD_METHOD;
        use crate::world_service::{DISCOVERY_METHOD, QUEUE_METHOD, READ_METHOD, TAKE_METHOD};
        let bus = PrivateBus::start();
        let server = bus.session();
        serve_intent_endpoint(&server, PlannerEndpoint::new());
        let owner = bus.session();
        // The actuator holds the live KWin name; the outsider shares only
        // the UID.
        owner
            .request_name(kwin_service())
            .expect("claim KWin name on private bus");
        let outsider = bus.session();
        let owner_proxy = intent_proxy(&owner);
        let outsider_proxy = intent_proxy(&outsider);
        let generation = discover_full(&owner_proxy, "test-adapter", "d-1");
        let lifetime = "test-adapter";
        assert!(!lifetime.is_empty());
        // The outsider is not the KWin owner: capture and discovery reject
        // in-band without touching broker state.
        let denied: serde_json::Value = serde_json::from_str(&call_intent(
            &outsider_proxy,
            WORLD_METHOD,
            &capture_envelope("test-adapter", &generation, "outsider-1", 1),
        ))
        .expect("rejection is JSON");
        assert_eq!(denied["outcome"], "rejected");
        assert_eq!(denied["kind"], "not-kwin-owner");
        let denied: serde_json::Value = serde_json::from_str(&call_intent(
            &outsider_proxy,
            DISCOVERY_METHOD,
            &handshake_request("outsider", "d-9"),
        ))
        .expect("rejection is JSON");
        assert_eq!(denied["outcome"], "rejected");
        assert_eq!(denied["kind"], "not-kwin-owner");
        // The independent query/command role needs no KWin ownership:
        // reads report not-ready, queues file.
        let not_ready: serde_json::Value = serde_json::from_str(&call_intent(
            &outsider_proxy,
            READ_METHOD,
            r#"{"v":4,"req":"r-0"}"#,
        ))
        .expect("rejection is JSON");
        assert_eq!(not_ready["outcome"], "rejected");
        assert_eq!(not_ready["kind"], "not-ready");
        assert_eq!(not_ready["gen"], generation.as_str());
        let queued: serde_json::Value = serde_json::from_str(&call_intent(
            &outsider_proxy,
            QUEUE_METHOD,
            &format!(
                "{{\"v\":4,\"gen\":\"{generation}\",\"client\":\"panel-1\",\"clientCmd\":\"1\",\
                 \"command\":{{\"op\":\"select-numbered\",\"out\":null,\"index\":1}}}}"
            ),
        ))
        .expect("queue reply is JSON");
        assert_eq!(queued["outcome"], "queued");
        // The owner's fresh capture drains the outsider's queued command.
        let envelope = capture_envelope("test-adapter", &generation, "actuator-1", 1);
        let accepted_text = call_intent(&owner_proxy, WORLD_METHOD, &envelope);
        let accepted: serde_json::Value =
            serde_json::from_str(&accepted_text).expect("capture reply is JSON");
        assert_eq!(accepted["ready"], true);
        assert_eq!(accepted["adapter"], lifetime);
        assert_eq!(accepted["source"], "actuator-1");
        assert_eq!(accepted["nativeInvalid"], "1");
        // The outsider's command settled for the issuer only: the owner's
        // sender cannot collect it, and the presentation cache carries no
        // terminal lanes.
        let theft: serde_json::Value = serde_json::from_str(&call_intent(
            &owner_proxy,
            TAKE_METHOD,
            &format!(
                "{{\"v\":4,\"gen\":\"{generation}\",\"client\":\"panel-1\",\"clientCmd\":\"1\"}}"
            ),
        ))
        .expect("take reply is JSON");
        assert_eq!(theft["outcome"], "rejected");
        assert_eq!(theft["kind"], "unknown-command");
        // The outsider's command settled exactly once for the issuer; the
        // owner's presentation cache carries no terminal lanes.
        let ready: serde_json::Value = serde_json::from_str(&call_intent(
            &outsider_proxy,
            TAKE_METHOD,
            &format!(
                "{{\"v\":4,\"gen\":\"{generation}\",\"client\":\"panel-1\",\"clientCmd\":\"1\"}}"
            ),
        ))
        .expect("take reply is JSON");
        assert_eq!(ready["outcome"], "ready");
        let projection: serde_json::Value = serde_json::from_str(&call_intent(
            &owner_proxy,
            READ_METHOD,
            r#"{"v":4,"req":"pager-1"}"#,
        ))
        .expect("presentation reply is JSON");
        assert_eq!(projection["outcome"], "presentation");
        assert!(projection.get("effects").is_none());
        assert!(projection.get("result").is_none());
        // Byte-identical redelivery replays without progress.
        let replay = call_intent(&owner_proxy, WORLD_METHOD, &envelope);
        assert_eq!(
            replay, accepted_text,
            "redelivery replays the bound response"
        );
    }

    #[test]
    fn private_bus_wait_wake_end_to_end_does_not_block_queue() {
        use crate::world_service::{QUEUE_METHOD, TAKE_METHOD, WAIT_METHOD, WORLD_METHOD};
        let bus = PrivateBus::start();
        let server = bus.session();
        serve_intent_endpoint(&server, PlannerEndpoint::new());
        let owner = bus.session();
        owner
            .request_name(kwin_service())
            .expect("claim KWin name on private bus");
        let outsider = bus.session();
        let owner_proxy = intent_proxy(&owner);
        let outsider_proxy = intent_proxy(&outsider);
        let generation = discover_full(&owner_proxy, "test-adapter", "d-wait-e2e");
        let wait_req = format!(
            "{{\"v\":4,\"gen\":\"{generation}\",\"adapter\":\"test-adapter\",\
              \"nonce\":\"wait-e2e-1\",\"cursor\":\"0\"}}"
        );
        // Park the KWin-owner waiter on its own thread: the blocking proxy
        // holds the long-lived D-Bus call open until queued work wakes it.
        let waiter_conn = owner.clone();
        let waiter_req = wait_req.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let proxy = intent_proxy(&waiter_conn);
            let reply: (String,) = proxy
                .call(WAIT_METHOD, &(waiter_req,))
                .expect("wait answers");
            let _ = tx.send(reply.0);
        });
        std::thread::sleep(std::time::Duration::from_millis(200));
        // A same-UID non-owner waiter rejects in-band without displacing the
        // parked KWin waiter.
        let rejected: serde_json::Value = serde_json::from_str(&call_intent(
            &outsider_proxy,
            WAIT_METHOD,
            &format!(
                "{{\"v\":4,\"gen\":\"{generation}\",\"adapter\":\"test-adapter\",\
                  \"nonce\":\"wait-outsider\",\"cursor\":\"0\"}}"
            ),
        ))
        .expect("rejection is JSON");
        assert_eq!(rejected["outcome"], "rejected");
        assert_eq!(rejected["kind"], "not-kwin-owner");
        // Queue from the independent command role while the wait is parked:
        // the parked call must complete on the wake event, never by sleeping
        // out the production lease.
        let queued: serde_json::Value = serde_json::from_str(&call_intent(
            &outsider_proxy,
            QUEUE_METHOD,
            &format!(
                "{{\"v\":4,\"gen\":\"{generation}\",\"client\":\"panel-1\",\
                  \"clientCmd\":\"1\",\
                  \"command\":{{\"op\":\"select-numbered\",\"out\":null,\"index\":1}}}}"
            ),
        ))
        .expect("queue reply is JSON");
        assert_eq!(queued["outcome"], "queued");
        let wake: serde_json::Value = serde_json::from_str(
            &rx.recv_timeout(std::time::Duration::from_secs(10))
                .expect("wait wakes promptly on queued command, never sleeps the lease"),
        )
        .expect("wake reply is JSON");
        assert_eq!(wake["outcome"], "wake");
        assert_eq!(wake["gen"], serde_json::Value::String(generation.clone()));
        assert_eq!(wake["cursor"], "1");
        // The wake precedes the drain: the issuer still sees pending until
        // the follow-up capture runs.
        let pending: serde_json::Value = serde_json::from_str(&call_intent(
            &outsider_proxy,
            TAKE_METHOD,
            &format!(
                "{{\"v\":4,\"gen\":\"{generation}\",\"client\":\"panel-1\",\
                  \"clientCmd\":\"1\"}}"
            ),
        ))
        .expect("take reply is JSON");
        assert_eq!(pending["outcome"], "pending");
        // The follow-up capture drains exactly once for the issuer.
        let envelope = capture_envelope("test-adapter", &generation, "actuator-1", 1);
        let accepted: serde_json::Value =
            serde_json::from_str(&call_intent(&owner_proxy, WORLD_METHOD, &envelope))
                .expect("capture reply is JSON");
        assert_eq!(accepted["ready"], true);
        let ready: serde_json::Value = serde_json::from_str(&call_intent(
            &outsider_proxy,
            TAKE_METHOD,
            &format!(
                "{{\"v\":4,\"gen\":\"{generation}\",\"client\":\"panel-1\",\
                  \"clientCmd\":\"1\"}}"
            ),
        ))
        .expect("take reply is JSON");
        assert_eq!(ready["outcome"], "ready");
        assert_eq!(ready["globalCmd"], "1");
    }

    #[test]
    fn private_bus_sanitized_summary_is_read_only_and_same_uid() {
        use crate::world_service::{DISCOVERY_METHOD, WORLD_METHOD};

        let bus = PrivateBus::start();
        let owner = bus.session();
        owner.request_name(kwin_service()).expect("KWin owner");
        let client = bus.session();
        let root = fresh_intent_root().expect("private log directory");
        let session = super::BrokerSession::start_test(super::Level::Debug, &root, false);
        let (server, auth, observer) = serve_world_armed(
            &bus,
            PlannerEndpoint::without_intent_store().with_log(session.log()),
        );
        let proxy = intent_proxy(&client);
        let owner_proxy = intent_proxy(&owner);
        let handshake =
            include_str!("../../../test-fixtures/kde-v4-active/migration/handshake.request.json");
        let accepted: serde_json::Value =
            serde_json::from_str(&call_intent(&owner_proxy, DISCOVERY_METHOD, handshake)).unwrap();
        let generation = accepted["gen"].as_str().expect("serving generation");
        let read = || proxy.call::<_, _, String>("GetSanitizedWorldSummary", &());
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&read().expect("empty summary")).unwrap(),
            serde_json::json!({"schema_version":1,"outputs":[],"windows":[]})
        );

        let settings =
            include_str!("../../../test-fixtures/kde-v4-active/migration/settings.request.json")
                .replace("world-eval-0", generation);
        let _ = call_intent(&owner_proxy, DISCOVERY_METHOD, &settings);
        let seed = include_str!(
            "../../../test-fixtures/kde-v4-active/migration/capture-seed-1.envelope.json"
        )
        .replace("world-eval-0", generation)
        .replace("Window win-a", "https://private.example/secret-document")
        .replace("Window win-b", "/home/private/host-title")
        .replace("win-a", "native-private-handle");
        let mut hostile: serde_json::Value = serde_json::from_str(&seed).unwrap();
        hostile["report"]["windows"][0]["appId"] = serde_json::json!(":1.9191");
        hostile["report"]["windows"][0]["class"] = serde_json::json!("/private/nonclass");
        let seed = hostile.to_string();
        let accepted: serde_json::Value =
            serde_json::from_str(&call_intent(&owner_proxy, WORLD_METHOD, &seed)).unwrap();
        assert_eq!(accepted["ready"], true, "{accepted}");
        let summary = read().expect("same-UID client need not own the compositor name");
        assert_eq!(read().expect("second summary"), summary);
        let parsed: serde_json::Value = serde_json::from_str(&summary).unwrap();
        assert_eq!(parsed["outputs"].as_array().unwrap().len(), 2);
        assert_eq!(parsed["windows"].as_array().unwrap().len(), 2);
        assert_eq!(parsed["outputs"][0]["opaque_id"], "out-0");
        assert_eq!(parsed["windows"][0]["opaque_id"], "w-0");
        let labels: Vec<_> = parsed["windows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|window| &window["app_class_or_hash"])
            .collect();
        assert!(labels.contains(&&serde_json::Value::Null));
        assert!(labels.contains(&&serde_json::json!("Example")));
        let forbidden = [
            "private.example",
            "host-title",
            "native-private-handle",
            "out-a",
            "wa1",
            "nonclass",
            ":1.9191",
        ];
        for private in forbidden.into_iter().chain([generation]) {
            assert!(!summary.contains(private), "{private} in {summary}");
        }

        // UID cache entries are immutable; inject before the first request
        // from this separate sender, not over the authorized client's entry.
        let denied = bus.session();
        let unique_name = denied.unique_name().expect("denied client name");
        auth.store_uid(
            unique_name.as_str(),
            rustix::process::geteuid().as_raw().wrapping_add(1),
            auth.uid_epoch(),
        );
        let error = intent_proxy(&denied)
            .call::<_, _, String>("GetSanitizedWorldSummary", &())
            .expect_err("mismatched UID cannot inspect snapshot");
        assert!(matches!(error, zbus::Error::MethodError(name, _, _)
            if name.as_str() == "com.omnitiler.Planner1.Unauthorized"));
        server.close().expect("close private serving connection");
        let _ = observer.finish();
        session.finish();
        let log = std::fs::read_to_string(root.join("broker.log")).unwrap();
        assert!(log.contains("| broker | world-call | op=capture outcome=accepted"));
        assert!(log.contains("| broker | world-call | op=get-sanitized-world-summary outcome=rejected reason=unauthorized"));
        for private in forbidden.into_iter().chain([unique_name.as_str()]) {
            assert!(!log.contains(private), "{private} in {log}");
        }
        std::fs::remove_dir_all(root).expect("remove private logs");
    }

    fn malformed_owner_message() -> zbus::message::Message {
        use crate::world_service::WORLD_METHOD;
        zbus::message::Message::method_call(OBJECT, WORLD_METHOD)
            .unwrap()
            .destination(SERVICE)
            .unwrap()
            .interface(INTERFACE)
            .unwrap()
            .build(&("arg",))
            .unwrap()
    }

    fn owner_signal_message(
        name: &str,
        old_owner: &str,
        new_owner: &str,
    ) -> zbus::message::Message {
        zbus::message::Message::signal(
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "NameOwnerChanged",
        )
        .unwrap()
        .sender("org.freedesktop.DBus")
        .unwrap()
        .build(&(name, old_owner, new_owner))
        .unwrap()
    }

    fn invalid_owner_args_message() -> zbus::message::Message {
        zbus::message::Message::signal(
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "NameOwnerChanged",
        )
        .unwrap()
        .sender("org.freedesktop.DBus")
        .unwrap()
        .build(&("only-one-field",))
        .unwrap()
    }

    #[test]
    fn malformed_owner_signal_skips_and_later_valid_signal_applies() {
        let our = ":1.7";
        let mut registered = Some(our.to_owned());
        let mut acquired = false;
        let decision = super::decide_owner_signal(
            malformed_owner_message(),
            &mut registered,
            Some(our),
            &mut acquired,
        )
        .expect("malformed signal never fails");
        assert_eq!(decision, super::OwnerSignalDecision::SkippedMalformed);
        assert_eq!(registered, Some(our.to_owned()), "skip preserves owner pin");

        let decision = super::decide_owner_signal(
            owner_signal_message(kwin_service(), "", ":1.9"),
            &mut registered,
            Some(our),
            &mut acquired,
        )
        .expect("unrelated valid signal never fails");
        assert_eq!(decision, super::OwnerSignalDecision::Handled);
        assert_eq!(
            registered,
            Some(our.to_owned()),
            "unrelated signal keeps pin"
        );
        assert!(!acquired, "unrelated name never activates the planner name");
    }

    #[test]
    fn invalid_owner_args_skip_and_later_valid_signal_applies() {
        let our = ":1.7";
        let mut registered = Some(our.to_owned());
        let mut acquired = false;
        let decision = super::decide_owner_signal(
            invalid_owner_args_message(),
            &mut registered,
            Some(our),
            &mut acquired,
        )
        .expect("invalid args never fail");
        assert_eq!(decision, super::OwnerSignalDecision::SkippedInvalidArgs);
        assert_eq!(registered, Some(our.to_owned()), "skip preserves owner pin");

        // A planner-name transition before our own acquisition, such as a
        // previous instance exiting while startup is still running, is not a
        // terminal loss.
        let pre_acquisition = super::decide_owner_signal(
            owner_signal_message(SERVICE, our, ""),
            &mut registered,
            Some(our),
            &mut acquired,
        );
        assert!(
            pre_acquisition.is_ok(),
            "pre-acquisition planner transitions must not terminate startup"
        );
        assert!(!acquired);
        assert_eq!(registered, None);

        let decision = super::decide_owner_signal(
            owner_signal_message(SERVICE, our, our),
            &mut registered,
            Some(our),
            &mut acquired,
        )
        .expect("later valid signal never fails");
        assert_eq!(decision, super::OwnerSignalDecision::Handled);
        assert_eq!(registered, Some(our.to_owned()));
        assert!(acquired, "first own-owner signal confirms acquisition");

        let loss = super::decide_owner_signal(
            owner_signal_message(SERVICE, our, ""),
            &mut registered,
            Some(our),
            &mut acquired,
        );
        assert!(loss.is_err(), "real name loss stays terminal");
        assert_eq!(registered, None);
    }

    fn wait_until_retired_sender(world: &WorldService, sender: &str) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while !world.has_retired_sender(sender) {
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for retired sender {sender}"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    fn wait_until_alias_loss(world: &WorldService, alias: &str) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while !world.has_observed_alias_loss(alias) {
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for alias loss {alias}"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    fn two_window_capture_envelope(
        adapter: &str,
        generation: &str,
        source: &str,
        seq: u64,
        focused: &str,
    ) -> String {
        let win_row = |win: &str, x: i32| {
            format!(
                "{{\"win\":\"{win}\",\"out\":\"DP-1\",\"rect\":[{x},0,960,1040],\"minimized\":false,\"maximized\":false,\"fullscreen\":false,\"sticky\":false,\
                \"hints\":{{\"minW\":null,\"minH\":null,\"maxW\":null,\"maxH\":null}},\"hostHidden\":false,\"privileged\":false,\"managed\":true,\"acceptsInput\":true,\
                \"activationInhibited\":false,\"toolWindow\":false,\"owned\":false,\"transient\":false,\"modal\":false,\"resizable\":true,\"above\":false,\"below\":false,\
                \"owner\":null,\"parent\":null,\"role\":null,\"appId\":null,\"executable\":null,\"processId\":\"pid-foreign-1\",\
                \"class\":\"Synthetic\",\"title\":null,\"type\":\"normal\",\"activationPolicy\":\"regular\",\"layer\":0,\"fullscreenOwner\":null,\
                \"fullscreenExitable\":null,\"suppressionAvailable\":false,\"visibility\":{{\"visible\":true,\"suppressionOwned\":false}},\"detachedSurface\":null}}"
            )
        };
        format!(
            "{{\"v\":4,\"adapter\":\"{adapter}\",\"gen\":\"{generation}\",\"source\":\"{source}\",\"sourceSeq\":\"{seq}\",\"nativeInvalid\":\"{seq}\",\
            \"report\":{{\"screens\":[{{\"out\":\"DP-1\",\"full\":[0,0,1920,1080],\"work\":[0,0,1920,1040],\"complete\":true,\"scale\":1,\
            \"identity\":{{\"manufacturer\":\"Synthetic\",\"model\":\"Panel\",\"serial\":\"s-1\",\"connector\":\"DP-1\"}}}}],\
            \"windows\":[{},{}],\"closed\":[],\"native\":[],\"focused\":\"{focused}\",\"foregroundKnown\":true,\"complete\":true,\"gesture\":false,\"cursor\":null,\
            \"pointerActivity\":null,\"warpSpent\":null,\"actionForeground\":null,\"actionCached\":null,\"actionOutputs\":[\"DP-1\"],\"presentation\":{{\"foreground\":\"\",\"minimized\":false,\
            \"maximized\":false,\"fullscreen\":false,\"hostHidden\":false,\"hiddenWorkspace\":false,\"frame\":null,\"chordHeld\":false,\"moveWindow\":\"\",\
            \"pagerOrder\":[],\"pagerFrames\":[],\"witness\":null,\"foregroundOut\":null}},\"intentRecords\":[],\"propertyAttempts\":[],\"focusFeedback\":[],\"focusChanges\":null,\"rendererInput\":null,\
            \"gestureIngress\":null,\"nativeGesture\":null,\"cursorWindow\":null,\"nativeInvalidWitness\":null}}}}",
            win_row("win-a", 0),
            win_row("win-b", 960),
        )
    }

    fn serve_world_armed(
        bus: &PrivateBus,
        endpoint: PlannerEndpoint,
    ) -> (Connection, Arc<ServingAuth>, super::ServingObserver) {
        let server = bus.session();
        let (auth, observer) =
            super::publish_serving_endpoint(&server, endpoint).expect("publish planner endpoint");
        (server, auth, observer)
    }

    fn serve_world_with_owner_monitor(
        bus: &PrivateBus,
        endpoint: PlannerEndpoint,
    ) -> (Connection, super::ServingObserver) {
        let (server, _auth, handle) = serve_world_armed(bus, endpoint);
        (server, handle)
    }

    const INLINE_FOCUS_A: &str = r#"{"op":"focus","win":"win-a"}"#;
    const INLINE_FOCUS_B: &str = r#"{"op":"focus","win":"win-b"}"#;
    const INLINE_FOCUS_MISSING: &str = r#"{"op":"focus","win":"win-missing"}"#;
    const INLINE_TOGGLE_MAX_CURRENT: &str =
        r#"{"op":"toggle-maximize","win":{"currentFocus":true}}"#;

    /// Insert the optional inline lane just before the capture envelope's
    /// closing brace. Tests derive absent, empty, invalid, and batched
    /// variants from the same binding bytes.
    fn with_inline_commands(envelope: &str, inline_commands: &str) -> String {
        let body = envelope
            .strip_suffix('}')
            .expect("capture envelope ends with a closing brace");
        format!("{body},\"inlineCommands\":{inline_commands}}}")
    }

    /// A ready two-window capture, optionally carrying the inline lane.
    fn window_capture(
        adapter: &str,
        generation: &str,
        source: &str,
        seq: u64,
        focused: &str,
        inline_commands: Option<&str>,
    ) -> String {
        let base = two_window_capture_envelope(adapter, generation, source, seq, focused);
        match inline_commands {
            Some(commands) => with_inline_commands(&base, commands),
            None => base,
        }
    }

    /// A ready no-window capture, optionally carrying the inline lane.
    fn empty_capture(
        adapter: &str,
        generation: &str,
        source: &str,
        seq: u64,
        inline_commands: Option<&str>,
    ) -> String {
        let base = capture_envelope(adapter, generation, source, seq);
        match inline_commands {
            Some(commands) => with_inline_commands(&base, commands),
            None => base,
        }
    }

    fn parse_json(reply: &str) -> serde_json::Value {
        serde_json::from_str(reply).expect("intent reply is JSON")
    }

    fn call_json(
        proxy: &zbus::blocking::Proxy<'_>,
        method: &str,
        request: &str,
    ) -> serde_json::Value {
        parse_json(&call_intent(proxy, method, request))
    }

    fn call_world_text(proxy: &zbus::blocking::Proxy<'_>, request: &str) -> String {
        call_intent(proxy, crate::world_service::WORLD_METHOD, request)
    }

    fn call_world(proxy: &zbus::blocking::Proxy<'_>, request: &str) -> serde_json::Value {
        parse_json(&call_world_text(proxy, request))
    }

    /// The two-window fixture carries native state facts, so the adapter must
    /// advertise the properties its rows exercise or the core holds each
    /// window as a `conflicting-fact` before commands can target it.
    fn handshake_with_window_capabilities(adapter: &str, request: &str) -> String {
        handshake_request(adapter, request)
            .replacen("\"maximize\":false", "\"maximize\":true", 1)
            .replacen("\"fullscreen\":false", "\"fullscreen\":true", 1)
            .replacen("\"nativeSticky\":false", "\"nativeSticky\":true", 1)
    }

    fn discover_inline(proxy: &zbus::blocking::Proxy<'_>, adapter: &str) -> String {
        let handshake = call_json(
            proxy,
            crate::world_service::DISCOVERY_METHOD,
            &handshake_with_window_capabilities(adapter, &format!("d-{adapter}")),
        );
        assert_eq!(handshake["ready"], false, "{handshake}");
        let generation = handshake["gen"].as_str().expect("generation").to_owned();
        let settings = call_json(
            proxy,
            crate::world_service::DISCOVERY_METHOD,
            &settings_request(adapter, &generation, "settings-1"),
        );
        assert_eq!(settings["status"], "accepted", "{settings}");
        generation
    }

    /// Private-bus serving fixture shared by the inline batch tests. Field
    /// order drops the connections before the daemon.
    struct InlineBus {
        _server: Connection,
        owner: Connection,
        bus: PrivateBus,
    }

    impl InlineBus {
        fn start() -> Self {
            Self::start_endpoint(PlannerEndpoint::without_intent_store())
        }

        fn start_with_world() -> (Self, WorldService) {
            let endpoint = PlannerEndpoint::without_intent_store();
            let world = endpoint.world.clone();
            (Self::start_endpoint(endpoint), world)
        }

        fn start_endpoint(endpoint: PlannerEndpoint) -> Self {
            let bus = PrivateBus::start();
            let server = bus.session();
            serve_intent_endpoint(&server, endpoint);
            let owner = bus.session();
            owner
                .request_name(kwin_service())
                .expect("claim KWin name on private bus");
            Self {
                _server: server,
                owner,
                bus,
            }
        }

        fn discover(&self, adapter: &str) -> (zbus::blocking::Proxy<'_>, String) {
            let proxy = intent_proxy(&self.owner);
            let generation = discover_inline(&proxy, adapter);
            (proxy, generation)
        }

        fn monitor(&self) -> crate::test_private_bus::BusMonitor {
            crate::test_private_bus::BusMonitor::start(&self.bus)
        }
    }

    /// Seed a ready two-window world with both fixture windows incorporated.
    fn seed_two_windows(
        proxy: &zbus::blocking::Proxy<'_>,
        adapter: &str,
        generation: &str,
        source: &str,
    ) -> serde_json::Value {
        let seed = window_capture(adapter, generation, source, 1, "win-a", None);
        let reply = call_world(proxy, &seed);
        assert_eq!(reply["ready"], true, "{reply}");
        assert_eq!(reply["rev"], "1", "{reply}");
        assert_eq!(
            reply["windows"].as_array().map(Vec::len),
            Some(2),
            "the fixture windows must incorporate, not hold as conflicting facts: {reply}"
        );
        reply
    }

    fn inline_rows(reply: &serde_json::Value) -> &[serde_json::Value] {
        reply
            .get("inlineResults")
            .and_then(serde_json::Value::as_array)
            .map(Vec::as_slice)
            .expect("capture reply carries inlineResults")
    }

    fn assert_closed_inline_row(row: &serde_json::Value, expected: &[&str]) {
        let object = row
            .as_object()
            .unwrap_or_else(|| panic!("inline result row must be an object: {row}"));
        let mut actual: Vec<&str> = object.keys().map(String::as_str).collect();
        actual.sort_unstable();
        let mut expected = expected.to_vec();
        expected.sort_unstable();
        assert_eq!(
            actual, expected,
            "inline result row must carry only its closed fields: {row}"
        );
    }

    fn window_is_maximized(reply: &serde_json::Value, window: &str) -> bool {
        reply
            .get("windows")
            .and_then(serde_json::Value::as_array)
            .and_then(|windows| {
                windows
                    .iter()
                    .find(|row| row.get("win").and_then(serde_json::Value::as_str) == Some(window))
            })
            .and_then(|row| row.get("state").and_then(serde_json::Value::as_array))
            .is_some_and(|states| {
                states.iter().any(|state| {
                    state.get("property").and_then(serde_json::Value::as_str) == Some("maximized")
                        && state.get("value").and_then(serde_json::Value::as_bool) == Some(true)
                })
            })
    }

    fn focus_target(reply: &serde_json::Value) -> Option<&str> {
        reply.get("focusRequest")?.get("target")?.as_str()
    }

    fn queue_focus(
        proxy: &zbus::blocking::Proxy<'_>,
        generation: &str,
        client: &str,
        client_cmd: &str,
        window: &str,
    ) -> serde_json::Value {
        let request = format!(
            "{{\"v\":4,\"gen\":\"{generation}\",\"client\":\"{client}\",\
              \"clientCmd\":\"{client_cmd}\",\
              \"command\":{{\"op\":\"focus\",\"win\":\"{window}\"}}}}"
        );
        call_json(proxy, crate::world_service::QUEUE_METHOD, &request)
    }

    fn take_reply(
        proxy: &zbus::blocking::Proxy<'_>,
        generation: &str,
        client: &str,
        client_cmd: &str,
    ) -> serde_json::Value {
        let request = format!(
            "{{\"v\":4,\"gen\":\"{generation}\",\"client\":\"{client}\",\
              \"clientCmd\":\"{client_cmd}\"}}"
        );
        call_json(proxy, crate::world_service::TAKE_METHOD, &request)
    }

    fn read_presentation_reply(
        proxy: &zbus::blocking::Proxy<'_>,
        request: &str,
    ) -> serde_json::Value {
        call_json(proxy, crate::world_service::READ_METHOD, request)
    }

    fn inline_focus_commands(window: &str, count: usize) -> String {
        let command = format!("{{\"op\":\"focus\",\"win\":\"{window}\"}}");
        format!("[{}]", vec![command; count].join(","))
    }

    fn inline_toggle_maximize_commands(window: &str, count: usize) -> String {
        let command = format!("{{\"op\":\"toggle-maximize\",\"win\":\"{window}\"}}");
        format!("[{}]", vec![command; count].join(","))
    }

    fn discovered_service(adapter: &str) -> (WorldService, String) {
        let service = WorldService::new();
        let discovery = parse_json(
            &service
                .discover(&handshake_with_window_capabilities(
                    adapter,
                    "inline-bound-handshake",
                ))
                .expect("handshake routes"),
        );
        assert_eq!(discovery["ready"], false, "{discovery}");
        let generation = discovery["gen"].as_str().expect("generation").to_owned();
        let settings = parse_json(
            &service
                .discover(&settings_request(
                    adapter,
                    &generation,
                    "inline-bound-settings",
                ))
                .expect("settings routes"),
        );
        assert_eq!(settings["status"], "accepted", "{settings}");
        (service, generation)
    }

    /// Measure the serialized capture reply with and without the nonempty
    /// inline lane under identical seed and parked-work bindings. The bound
    /// test picks a limit between the two, so a nonempty batch alone pushes
    /// the reply over the seam.
    fn inline_bound_probe(inline_commands: Option<&str>) -> (usize, serde_json::Value) {
        let adapter = "inline-bound-probe";
        let (service, generation) = discovered_service(adapter);
        let seed = two_window_capture_envelope(adapter, &generation, "src-bound-seed", 1, "win-a");
        let seed_reply = parse_json(
            &service
                .evaluate_capture(&seed)
                .expect("bound probe seed routes"),
        );
        assert_eq!(seed_reply["ready"], true, "{seed_reply}");
        let queue = format!(
            "{{\"v\":4,\"gen\":\"{generation}\",\"client\":\"bound-client\",\
              \"clientCmd\":\"1\",\
              \"command\":{{\"op\":\"focus\",\"win\":\"win-b\"}}}}"
        );
        let queued = parse_json(
            &service
                .queue_command(":1.42", &queue)
                .expect("bound probe queue routes"),
        );
        assert_eq!(queued["outcome"], "queued", "{queued}");
        let capture = window_capture(
            adapter,
            &generation,
            "src-bound-capture",
            2,
            "win-a",
            inline_commands,
        );
        let reply = service
            .evaluate_capture(&capture)
            .expect("bound probe capture routes");
        let parsed = parse_json(&reply);
        assert_eq!(parsed["ready"], true, "{parsed}");
        assert_eq!(parsed["rev"], "2", "{parsed}");
        (reply.len(), parsed)
    }

    fn strip_capture_bindings(reply: &str, generation: &str) -> String {
        let parsed: serde_json::Value = serde_json::from_str(reply).expect("capture reply is JSON");
        let clock = parsed["clock"]
            .as_str()
            .expect("capture reply carries a clock binding");
        reply
            .replace(
                &format!("\"gen\":\"{generation}\""),
                "\"gen\":\"<generation>\"",
            )
            .replace(&format!("\"clock\":\"{clock}\""), "\"clock\":\"<clock>\"")
    }

    #[test]
    fn private_bus_inline_batch_is_one_rtt_orders_fifo_before_input_and_isolates_failure() {
        let harness = InlineBus::start();
        let (owner_proxy, generation) = harness.discover("inline-order");
        let _seed = seed_two_windows(&owner_proxy, "inline-order", &generation, "src-order-seed");

        // Parked FIFO focus win-b makes the order discriminating: running the
        // inline batch first would leave currentFocus on win-b.
        let queued = queue_focus(&owner_proxy, &generation, "inline-order", "1", "win-b");
        assert_eq!(queued["outcome"], "queued", "{queued}");

        let monitor = harness.monitor();
        let _ = monitor.segment_calls(&harness.owner, 1);

        // The first inline entry fails semantically; later siblings must still
        // execute in input order over the parked FIFO.
        let inline =
            format!("[{INLINE_FOCUS_MISSING},{INLINE_FOCUS_A},{INLINE_TOGGLE_MAX_CURRENT}]");
        let capture = window_capture(
            "inline-order",
            &generation,
            "src-order-batch",
            2,
            "win-a",
            Some(&inline),
        );
        let reply = call_world(&owner_proxy, &capture);
        assert_eq!(reply["ready"], true, "{reply}");
        assert_eq!(reply["gen"], generation.as_str(), "{reply}");
        assert_eq!(
            reply["rev"], "2",
            "the whole batch rides one prepared capture: {reply}"
        );
        assert!(
            reply.get("result").is_none(),
            "capture replies carry no top-level result: {reply}"
        );
        let rows = inline_rows(&reply);
        assert_eq!(rows.len(), 3, "{reply}");
        assert_eq!(rows[0]["outcome"], "failed", "{reply}");
        assert_closed_inline_row(&rows[0], &["outcome", "kind", "message"]);
        assert_eq!(rows[0]["kind"], "focus-unknown", "{reply}");
        assert!(
            rows[0]["message"]
                .as_str()
                .is_some_and(|message| !message.is_empty()),
            "a semantic refusal carries its message: {reply}"
        );
        assert_eq!(rows[1]["outcome"], "ready", "{reply}");
        assert_closed_inline_row(&rows[1], &["outcome", "result"]);
        assert!(
            rows[1]["result"].is_null(),
            "focus has no correlated result: {reply}"
        );
        assert_eq!(rows[2]["outcome"], "ready", "{reply}");
        assert_closed_inline_row(&rows[2], &["outcome", "result"]);
        assert!(
            rows[2]["result"].is_object(),
            "the sibling after the refusal still executes: {reply}"
        );
        assert_eq!(
            focus_target(&reply),
            Some("win-a"),
            "inline input order must leave win-a focused: {reply}"
        );
        assert!(
            window_is_maximized(&reply, "win-a"),
            "FIFO focus win-b, then inline focus win-a and toggle currentFocus must maximize win-a: {reply}"
        );
        assert!(!window_is_maximized(&reply, "win-b"), "{reply}");

        let calls = monitor.segment_calls(&harness.owner, 2);
        assert_eq!(
            calls
                .iter()
                .filter(|call| call.as_str() == "DescribeWorld")
                .count(),
            1,
            "the batch must cross one planner round trip: {calls:?}"
        );
        assert!(
            !calls
                .iter()
                .any(|call| matches!(call.as_str(), "QueueWorldCommand" | "TakeCommandResult")),
            "the batch must not use the queue/take lanes: {calls:?}"
        );

        let taken = take_reply(&owner_proxy, &generation, "inline-order", "1");
        assert_eq!(
            taken["outcome"], "ready",
            "the parked FIFO entry settles exactly once: {taken}"
        );

        // The semantic refusal never rotates the serving generation.
        let follow = window_capture(
            "inline-order",
            &generation,
            "src-order-follow",
            3,
            "win-a",
            None,
        );
        let follow_reply = call_world(&owner_proxy, &follow);
        assert_eq!(follow_reply["ready"], true, "{follow_reply}");
        assert_eq!(follow_reply["rev"], "3", "{follow_reply}");
    }

    #[test]
    fn private_bus_inline_bootstrap_returns_not_run_and_never_parks() {
        use crate::world_service::{DISCOVERY_METHOD, TAKE_METHOD};

        let harness = InlineBus::start();
        let owner_proxy = intent_proxy(&harness.owner);

        // Handshake only: no settings, so capturing is still pre-ready.
        let discovery = call_json(
            &owner_proxy,
            DISCOVERY_METHOD,
            &handshake_with_window_capabilities("inline-bootstrap", "d-inline-bootstrap"),
        );
        assert_eq!(discovery["ready"], false, "{discovery}");
        let generation = discovery["gen"].as_str().expect("generation").to_owned();

        let inline = format!(
            "[{},{}]",
            r#"{"op":"toggle-maximize","win":"win-b"}"#, INLINE_FOCUS_B
        );
        let bootstrap = window_capture(
            "inline-bootstrap",
            &generation,
            "src-bootstrap",
            1,
            "win-a",
            Some(&inline),
        );
        let reply = call_world(&owner_proxy, &bootstrap);
        assert_eq!(
            reply["ready"], false,
            "bootstrap incorporates but stays pre-ready: {reply}"
        );
        let rows = inline_rows(&reply);
        assert_eq!(rows.len(), 2, "{reply}");
        for row in rows {
            assert_eq!(row["outcome"], "not-run", "{reply}");
            assert_closed_inline_row(row, &["outcome"]);
        }
        assert!(
            reply.get("result").is_none(),
            "bootstrap replies carry no top-level result: {reply}"
        );

        let settings = call_json(
            &owner_proxy,
            DISCOVERY_METHOD,
            &settings_request("inline-bootstrap", &generation, "settings-1"),
        );
        assert_eq!(settings["status"], "accepted", "{settings}");

        // The not-run entries were never parked: a fresh commandless capture
        // publishes the bootstrap state without executing them.
        let follow = window_capture(
            "inline-bootstrap",
            &generation,
            "src-bootstrap-ready",
            2,
            "win-a",
            None,
        );
        let follow_reply = call_world(&owner_proxy, &follow);
        assert_eq!(follow_reply["ready"], true, "{follow_reply}");
        assert!(
            !window_is_maximized(&follow_reply, "win-b"),
            "bootstrap inline commands must never execute: {follow_reply}"
        );
        assert_ne!(
            focus_target(&follow_reply),
            Some("win-b"),
            "bootstrap inline focus must never execute: {follow_reply}"
        );
        let take = call_json(
            &owner_proxy,
            TAKE_METHOD,
            &format!(
                "{{\"v\":4,\"gen\":\"{generation}\",\"client\":\"inline-bootstrap\",\
                  \"clientCmd\":\"1\"}}"
            ),
        );
        assert_eq!(
            take["outcome"], "rejected",
            "bootstrap inline entries never create queue results: {take}"
        );
        assert_eq!(take["kind"], "unknown-command", "{take}");
    }

    #[test]
    fn private_bus_inline_cap_and_invalid_refusals_keep_floor_queue_and_generation() {
        let harness = InlineBus::start();
        let (owner_proxy, generation) = harness.discover("inline-refuse");
        let _seed = seed_two_windows(
            &owner_proxy,
            "inline-refuse",
            &generation,
            "src-refuse-seed",
        );

        // Exactly 128 total entries (1 parked + 127 inline) is admitted.
        let queued = queue_focus(&owner_proxy, &generation, "refuse-client", "1", "win-b");
        assert_eq!(queued["outcome"], "queued", "{queued}");
        let boundary = window_capture(
            "inline-refuse",
            &generation,
            "src-refuse-boundary",
            2,
            "win-a",
            Some(&inline_focus_commands("win-a", 127)),
        );
        let boundary_reply = call_world(&owner_proxy, &boundary);
        assert_eq!(boundary_reply["ready"], true, "{boundary_reply}");
        assert_eq!(boundary_reply["rev"], "2", "{boundary_reply}");
        let boundary_rows = inline_rows(&boundary_reply);
        assert_eq!(boundary_rows.len(), 127, "{boundary_reply}");
        assert!(
            boundary_rows.iter().all(|row| row["outcome"] == "ready"),
            "{boundary_reply}"
        );
        let taken = take_reply(&owner_proxy, &generation, "refuse-client", "1");
        assert_eq!(taken["outcome"], "ready", "{taken}");

        // 129 total entries (1 parked + 128 inline) refuses the whole capture.
        let queued = queue_focus(&owner_proxy, &generation, "refuse-client", "2", "win-b");
        assert_eq!(queued["outcome"], "queued", "{queued}");
        let over = window_capture(
            "inline-refuse",
            &generation,
            "src-refuse-over",
            3,
            "win-a",
            Some(&inline_focus_commands("win-a", 128)),
        );
        let over_reply = call_world(&owner_proxy, &over);
        assert_eq!(over_reply["outcome"], "rejected", "{over_reply}");
        assert_eq!(over_reply["kind"], "queue-full", "{over_reply}");

        // Structural and decoded refusals are in-band too, and none of the
        // three advances the source floor or drains the parked FIFO.
        let structural = empty_capture(
            "inline-refuse",
            &generation,
            "src-refuse-structural",
            3,
            Some("{}"),
        );
        let structural_reply = call_world(&owner_proxy, &structural);
        assert_eq!(
            structural_reply["outcome"], "rejected",
            "{structural_reply}"
        );
        assert_eq!(
            structural_reply["gen"],
            generation.as_str(),
            "a refusal must not rotate the generation: {structural_reply}"
        );
        assert!(
            structural_reply["kind"]
                .as_str()
                .is_some_and(|kind| !kind.is_empty()),
            "an in-band refusal carries its kind: {structural_reply}"
        );
        let decoded = empty_capture(
            "inline-refuse",
            &generation,
            "src-refuse-decoded",
            3,
            Some(r#"[{"op":"not-a-command"}]"#),
        );
        let decoded_reply = call_world(&owner_proxy, &decoded);
        assert_eq!(decoded_reply["outcome"], "rejected", "{decoded_reply}");
        assert_eq!(decoded_reply["kind"], "snapshot-invalid", "{decoded_reply}");

        let pending = take_reply(&owner_proxy, &generation, "refuse-client", "2");
        assert_eq!(
            pending["outcome"], "pending",
            "refusals must leave the parked FIFO intact: {pending}"
        );
        let presentation = read_presentation_reply(&owner_proxy, r#"{"v":4,"req":"refuse-after"}"#);
        assert_eq!(
            presentation["rev"], "2",
            "refusals must not publish: {presentation}"
        );

        // Reusing the refused captures' sourceSeq proves the floor did not
        // advance; the surviving FIFO entry drains on this fresh capture.
        let recover = window_capture(
            "inline-refuse",
            &generation,
            "src-refuse-recover",
            3,
            "win-a",
            None,
        );
        let recovered = call_world(&owner_proxy, &recover);
        assert_eq!(recovered["ready"], true, "{recovered}");
        assert_eq!(recovered["rev"], "3", "{recovered}");
        assert_eq!(
            focus_target(&recovered),
            Some("win-b"),
            "the parked FIFO entry must survive every refusal: {recovered}"
        );
        let taken = take_reply(&owner_proxy, &generation, "refuse-client", "2");
        assert_eq!(taken["outcome"], "ready", "{taken}");
    }

    #[test]
    fn private_bus_inline_exact_replay_and_source_reuse_do_not_reexecute() {
        let harness = InlineBus::start();
        let (owner_proxy, generation) = harness.discover("inline-replay");

        let inline = r#"[{"op":"toggle-maximize","win":"win-a"}]"#;
        let capture = window_capture(
            "inline-replay",
            &generation,
            "src-replay",
            1,
            "win-a",
            Some(inline),
        );
        let first_text = call_world_text(&owner_proxy, &capture);
        let first = parse_json(&first_text);
        assert_eq!(first["ready"], true, "{first}");
        assert_eq!(first["rev"], "1", "{first}");
        assert!(
            window_is_maximized(&first, "win-a"),
            "the first batch must execute its inline toggle: {first}"
        );

        // Byte-identical replay returns the bound bytes and never re-executes
        // the inline toggle.
        let replay_text = call_world_text(&owner_proxy, &capture);
        assert_eq!(
            replay_text, first_text,
            "exact source replay must return the same bound bytes"
        );
        let replay = parse_json(&replay_text);
        assert!(
            window_is_maximized(&replay, "win-a"),
            "replay must not toggle win-a back: {replay}"
        );
        assert_eq!(
            inline_rows(&replay),
            inline_rows(&first),
            "replay carries the remembered inline outcomes: {replay}"
        );

        // Replay never drains the queue, even when work is parked.
        let queued = queue_focus(&owner_proxy, &generation, "replay-client", "1", "win-b");
        assert_eq!(queued["outcome"], "queued", "{queued}");
        let replay_text = call_world_text(&owner_proxy, &capture);
        assert_eq!(replay_text, first_text, "{replay_text}");
        let pending = take_reply(&owner_proxy, &generation, "replay-client", "1");
        assert_eq!(
            pending["outcome"], "pending",
            "replay must not drain parked work: {pending}"
        );
        let fresh = window_capture(
            "inline-replay",
            &generation,
            "src-replay-fresh",
            2,
            "win-a",
            None,
        );
        let fresh_reply = call_world(&owner_proxy, &fresh);
        assert_eq!(fresh_reply["ready"], true, "{fresh_reply}");
        assert_eq!(focus_target(&fresh_reply), Some("win-b"), "{fresh_reply}");
        let taken = take_reply(&owner_proxy, &generation, "replay-client", "1");
        assert_eq!(taken["outcome"], "ready", "{taken}");

        // The same source with different bytes is source-reused: it neither
        // re-executes inline work nor drains the queue.
        let queued = queue_focus(&owner_proxy, &generation, "replay-client", "2", "win-a");
        assert_eq!(queued["outcome"], "queued", "{queued}");
        let changed = window_capture(
            "inline-replay",
            &generation,
            "src-replay",
            3,
            "win-a",
            Some(inline),
        );
        let changed_reply = call_world(&owner_proxy, &changed);
        assert_eq!(changed_reply["outcome"], "rejected", "{changed_reply}");
        assert_eq!(changed_reply["kind"], "source-reused", "{changed_reply}");
        assert_eq!(changed_reply["gen"], generation.as_str(), "{changed_reply}");
        let pending = take_reply(&owner_proxy, &generation, "replay-client", "2");
        assert_eq!(
            pending["outcome"], "pending",
            "a reused source must not drain parked work: {pending}"
        );

        let recover = window_capture(
            "inline-replay",
            &generation,
            "src-replay-recover",
            3,
            "win-a",
            None,
        );
        let recovered = call_world(&owner_proxy, &recover);
        assert_eq!(recovered["ready"], true, "{recovered}");
        assert!(
            window_is_maximized(&recovered, "win-a"),
            "the reused-source refusal must not re-execute the toggle: {recovered}"
        );
        assert_eq!(focus_target(&recovered), Some("win-a"), "{recovered}");
        let taken = take_reply(&owner_proxy, &generation, "replay-client", "2");
        assert_eq!(taken["outcome"], "ready", "{taken}");
    }

    #[test]
    fn private_bus_inline_untrusted_same_uid_cannot_send() {
        let harness = InlineBus::start();
        let (owner_proxy, generation) = harness.discover("inline-untrusted");
        let _seed = seed_two_windows(
            &owner_proxy,
            "inline-untrusted",
            &generation,
            "src-untrusted-seed",
        );
        let outsider = harness.bus.session();
        let outsider_proxy = intent_proxy(&outsider);

        // Same UID, but not the selected compositor owner: the batch is
        // refused before touching broker state.
        let inline = r#"[{"op":"toggle-maximize","win":"win-a"}]"#;
        let denied_capture = window_capture(
            "inline-untrusted",
            &generation,
            "src-untrusted",
            2,
            "win-a",
            Some(inline),
        );
        let denied = call_world(&outsider_proxy, &denied_capture);
        assert_eq!(denied["outcome"], "rejected", "{denied}");
        assert_eq!(denied["kind"], "not-kwin-owner", "{denied}");

        // The refused call did not advance the source floor, rotate, or
        // execute anything: the owner's same-sequence capture is admitted and
        // still sees an unmaximized window.
        let owner_capture = window_capture(
            "inline-untrusted",
            &generation,
            "src-untrusted-owner",
            2,
            "win-a",
            None,
        );
        let accepted = call_world(&owner_proxy, &owner_capture);
        assert_eq!(accepted["ready"], true, "{accepted}");
        assert_eq!(accepted["rev"], "2", "{accepted}");
        assert!(
            !window_is_maximized(&accepted, "win-a"),
            "an untrusted same-UID sender must never execute inline work: {accepted}"
        );
        assert!(
            accepted.get("inlineResults").is_none(),
            "an inline-free capture keeps the existing reply shape: {accepted}"
        );
    }

    #[test]
    fn private_bus_inline_bound_oversize_rolls_back_publication_and_keeps_queue() {
        let inline = inline_toggle_maximize_commands("win-a", 15);
        let (base_len, _) = inline_bound_probe(None);
        let (inline_len, probe_reply) = inline_bound_probe(Some(&inline));
        assert_eq!(
            probe_reply["inlineResults"]
                .as_array()
                .map(|rows| rows.len()),
            Some(15),
            "the bound probe must carry every inline outcome: {probe_reply}"
        );
        let gap = inline_len.saturating_sub(base_len);
        assert!(
            gap > 1024,
            "the nonempty inline results must open a measurable overrun window: \
             base={base_len} inline={inline_len}"
        );
        let limit = base_len + gap / 4;
        assert!(
            limit > base_len && limit < inline_len,
            "limit {limit} must sit between the fitting base {base_len} and the \
             overflowing inline reply {inline_len}"
        );

        let (harness, world) = InlineBus::start_with_world();
        let (owner_proxy, generation) = harness.discover("inline-bound");
        let _seed = seed_two_windows(&owner_proxy, "inline-bound", &generation, "src-bound-seed");
        let queued = queue_focus(&owner_proxy, &generation, "bound-client", "1", "win-b");
        assert_eq!(queued["outcome"], "queued", "{queued}");
        let before = read_presentation_reply(&owner_proxy, r#"{"v":4,"req":"bound-before"}"#);
        assert_eq!(before["rev"], "1", "{before}");

        world.set_max_reply_bytes_for_test(limit);
        let over = window_capture(
            "inline-bound",
            &generation,
            "src-bound-over",
            2,
            "win-a",
            Some(&inline),
        );
        let err = owner_proxy
            .call::<_, _, (String,)>(crate::world_service::WORLD_METHOD, &(over,))
            .expect_err("a nonempty inline reply past the seam must fail closed");
        assert!(
            err.to_string().contains("reply exceeds size bound"),
            "the seam reports a reply-size failure: {err}"
        );

        let after = read_presentation_reply(&owner_proxy, r#"{"v":4,"req":"bound-after"}"#);
        assert_eq!(
            after["rev"], before["rev"],
            "an over-bound inline capture must not publish: {after}"
        );
        assert_eq!(
            after["windows"], before["windows"],
            "an over-bound inline capture must not adopt inline effects: {after}"
        );
        assert!(
            !window_is_maximized(&after, "win-a"),
            "15 toggles would leave win-a maximized if any were adopted: {after}"
        );
        let pending = take_reply(&owner_proxy, &generation, "bound-client", "1");
        assert_eq!(
            pending["outcome"], "pending",
            "the parked FIFO entry must survive the over-bound reply: {pending}"
        );

        world.set_max_reply_bytes_for_test(WORLD_SERVICE_MAX_REPLY);
        let recover = window_capture(
            "inline-bound",
            &generation,
            "src-bound-recover",
            3,
            "win-a",
            None,
        );
        let recovered = call_world(&owner_proxy, &recover);
        assert_eq!(recovered["ready"], true, "{recovered}");
        assert_eq!(recovered["rev"], "2", "{recovered}");
        assert_eq!(
            focus_target(&recovered),
            Some("win-b"),
            "queued work must survive the over-bound rollback: {recovered}"
        );
        let taken = take_reply(&owner_proxy, &generation, "bound-client", "1");
        assert_eq!(taken["outcome"], "ready", "{taken}");
    }

    #[test]
    fn private_bus_inline_absent_and_empty_replies_are_byte_equivalent() {
        let normalized = |inline_commands: Option<&str>| {
            let harness = InlineBus::start();
            let (owner_proxy, generation) = harness.discover("inline-equivalence");
            let capture = empty_capture(
                "inline-equivalence",
                &generation,
                "src-equivalence",
                1,
                inline_commands,
            );
            let reply = call_world_text(&owner_proxy, &capture);
            let parsed = parse_json(&reply);
            assert_eq!(parsed["ready"], true, "{parsed}");
            assert!(
                parsed.get("inlineResults").is_none(),
                "an absent or empty lane must not appear in the reply: {parsed}"
            );
            strip_capture_bindings(&reply, &generation)
        };
        let absent = normalized(None);
        let empty = normalized(Some("[]"));

        // Both captures use the same adapter, source, sourceSeq, watermark,
        // and report facts. The only per-serving bindings are the generation
        // and dispatch clock, which are stripped before the raw comparison:
        // an empty inline array must not change any other reply byte.
        assert_eq!(
            absent, empty,
            "an empty inline array must leave every non-binding reply byte unchanged"
        );
    }

    #[test]
    fn private_bus_issuer_loss_retires_namespace_preserves_fifo_and_closes_auth_race() {
        use crate::world_broker::{MAX_COMMAND_CLIENTS, MAX_SETTLED_RESULTS};
        use crate::world_service::{QUEUE_METHOD, TAKE_METHOD, WORLD_METHOD};

        let bus = PrivateBus::start();
        let endpoint = PlannerEndpoint::without_intent_store();
        let world = endpoint.world.clone();
        let auth_gate_slot = endpoint.queue_auth_gate.clone();
        let auth_calls_counter = endpoint.queue_auth_calls.clone();
        let (server, monitor_thread) = serve_world_with_owner_monitor(&bus, endpoint);

        let actuator = bus.session();
        actuator
            .request_name(kwin_service())
            .expect("claim KWin name on private bus");
        let actuator_proxy = intent_proxy(&actuator);
        let hs_req = handshake_request("b5-adapter", "hs-1")
            .replacen("\"maximize\":false", "\"maximize\":true", 1)
            .replacen("\"fullscreen\":false", "\"fullscreen\":true", 1)
            .replacen("\"nativeSticky\":false", "\"nativeSticky\":true", 1);
        let discovery: serde_json::Value = serde_json::from_str(&call_intent(
            &actuator_proxy,
            crate::world_service::DISCOVERY_METHOD,
            &hs_req,
        ))
        .expect("discovery JSON");
        let generation = discovery["gen"].as_str().expect("gen").to_owned();
        let settings: serde_json::Value = serde_json::from_str(&call_intent(
            &actuator_proxy,
            crate::world_service::DISCOVERY_METHOD,
            &settings_request("b5-adapter", &generation, "settings-1"),
        ))
        .expect("settings JSON");
        assert_eq!(settings["status"], "accepted");
        let mut capture_seq = 1_u64;

        let queue_op = |proxy: &zbus::blocking::Proxy<'_>,
                        client: &str,
                        cmd_id: u64,
                        op_json: &str| {
            let req = format!(
                "{{\"v\":4,\"gen\":\"{generation}\",\"client\":\"{client}\",\"clientCmd\":\"{cmd_id}\",\
                    \"command\":{op_json}}}"
            );
            serde_json::from_str::<serde_json::Value>(&call_intent(proxy, QUEUE_METHOD, &req))
                .expect("queue JSON")
        };
        let queue_cmd = |proxy: &zbus::blocking::Proxy<'_>, client: &str, cmd_id: u64| {
            queue_op(
                proxy,
                client,
                cmd_id,
                "{\"op\":\"select-numbered\",\"out\":null,\"index\":1}",
            )
        };
        let take_cmd = |proxy: &zbus::blocking::Proxy<'_>, client: &str, cmd_id: u64| {
            let req = format!(
                "{{\"v\":4,\"gen\":\"{generation}\",\"client\":\"{client}\",\"clientCmd\":\"{cmd_id}\"}}"
            );
            serde_json::from_str::<serde_json::Value>(&call_intent(proxy, TAKE_METHOD, &req))
                .expect("take JSON")
        };
        let drain_capture = |seq: &mut u64| {
            let env = capture_envelope("b5-adapter", &generation, &format!("src-{seq}"), *seq);
            *seq += 1;
            let rep: serde_json::Value =
                serde_json::from_str(&call_intent(&actuator_proxy, WORLD_METHOD, &env))
                    .expect("capture JSON");
            assert_eq!(rep["ready"], true, "{rep}");
        };

        // 1. Live dedup after result eviction: live sender settles > MAX_SETTLED_RESULTS
        //    commands so cmd_id=1 evicts from settled, yet Queue and Take still dedup.
        let s_live = bus.session();
        let s_live_proxy = intent_proxy(&s_live);
        assert_eq!(queue_cmd(&s_live_proxy, "live-c", 1)["outcome"], "queued");
        drain_capture(&mut capture_seq);
        for batch_start in (2..=(MAX_SETTLED_RESULTS as u64 + 10)).step_by(100) {
            let batch_end = (batch_start + 99).min(MAX_SETTLED_RESULTS as u64 + 10);
            for id in batch_start..=batch_end {
                assert_eq!(queue_cmd(&s_live_proxy, "live-c", id)["outcome"], "queued");
            }
            drain_capture(&mut capture_seq);
        }
        assert_eq!(
            queue_cmd(&s_live_proxy, "live-c", 1)["outcome"],
            "duplicate"
        );
        assert_eq!(take_cmd(&s_live_proxy, "live-c", 1)["outcome"], "duplicate");

        // 2. Well-known alias loss does NOT retire unique-name namespace;
        //    synchronize with monitor delivery before asserting.
        let alias = "org.omnitiler.TestAlias";
        s_live.request_name(alias).expect("acquire alias");
        s_live.release_name(alias).expect("release alias");
        wait_until_alias_loss(&world, alias);
        assert_eq!(
            queue_cmd(&s_live_proxy, "live-c", 1)["outcome"],
            "duplicate"
        );

        // 3. Loss frees bounded namespace space (MAX_COMMAND_CLIENTS).
        let s_filler = bus.session();
        let s_filler_unique = s_filler.unique_name().expect("filler unique").to_string();
        let s_filler_proxy = intent_proxy(&s_filler);
        for idx in 0..(MAX_COMMAND_CLIENTS - 1) {
            let client = format!("fill-{idx}");
            assert_eq!(queue_cmd(&s_filler_proxy, &client, 1)["outcome"], "queued");
            if idx % 100 == 99 {
                drain_capture(&mut capture_seq);
            }
        }
        drain_capture(&mut capture_seq);

        let s_other = bus.session();
        let s_other_proxy = intent_proxy(&s_other);
        let full_rep = queue_cmd(&s_other_proxy, "other-c", 1);
        assert_eq!(full_rep["kind"], "queue-full", "{full_rep}");

        drop(s_filler_proxy);
        s_filler.close().expect("close s_filler");
        wait_until_retired_sender(&world, &s_filler_unique);
        assert_eq!(queue_cmd(&s_other_proxy, "other-c", 1)["outcome"], "queued");
        drain_capture(&mut capture_seq);
        assert_eq!(take_cmd(&s_other_proxy, "other-c", 1)["outcome"], "ready");

        // 4. Loss removes existing settled/retired victim results, preserves
        //    already-filed noncommuting FIFO work (focus win-b, then
        //    toggle-maximize currentFocus) with checked actuator state oracle,
        //    suppresses post-loss orphan result, leaves other live sender with
        //    same (client, cmd) unaffected, and prevents new unique sender from
        //    inheriting/replaying retired scope.
        let seed_two_env = two_window_capture_envelope(
            "b5-adapter",
            &generation,
            &format!("src-{capture_seq}"),
            capture_seq,
            "win-a",
        );
        capture_seq += 1;
        let seed_two: serde_json::Value =
            serde_json::from_str(&call_intent(&actuator_proxy, WORLD_METHOD, &seed_two_env))
                .expect("seed two windows");
        assert_eq!(seed_two["ready"], true, "{seed_two}");

        let s_victim = bus.session();
        let s_victim_unique = s_victim.unique_name().expect("victim unique").to_string();
        let s_victim_proxy = intent_proxy(&s_victim);
        assert_eq!(
            queue_cmd(&s_victim_proxy, "victim-hist", 1)["outcome"],
            "queued"
        );
        assert_eq!(
            queue_cmd(&s_victim_proxy, "victim-hist", 2)["outcome"],
            "queued"
        );
        let hist_env = two_window_capture_envelope(
            "b5-adapter",
            &generation,
            &format!("src-{capture_seq}"),
            capture_seq,
            "win-a",
        );
        capture_seq += 1;
        let hist_rep: serde_json::Value =
            serde_json::from_str(&call_intent(&actuator_proxy, WORLD_METHOD, &hist_env))
                .expect("hist capture JSON");
        assert_eq!(hist_rep["ready"], true, "{hist_rep}");
        assert_eq!(
            take_cmd(&s_victim_proxy, "victim-hist", 1)["outcome"],
            "ready"
        );
        assert_eq!(
            world.settled_and_retired_counts_for_sender(&s_victim_unique),
            (1, 1),
            "victim must have 1 settled and 1 retired result before loss"
        );

        assert_eq!(
            queue_op(
                &s_victim_proxy,
                "shared-client",
                1,
                "{\"op\":\"focus\",\"win\":\"win-b\"}",
            )["outcome"],
            "queued"
        );
        assert_eq!(
            queue_op(
                &s_other_proxy,
                "shared-client",
                1,
                "{\"op\":\"toggle-maximize\",\"win\":{\"currentFocus\":true}}",
            )["outcome"],
            "queued"
        );

        drop(s_victim_proxy);
        s_victim.close().expect("close s_victim");
        wait_until_retired_sender(&world, &s_victim_unique);
        assert_eq!(
            world.settled_and_retired_counts_for_sender(&s_victim_unique),
            (0, 0),
            "settled and retired victim results must be removed on loss"
        );

        let fifo_env = two_window_capture_envelope(
            "b5-adapter",
            &generation,
            &format!("src-{capture_seq}"),
            capture_seq,
            "win-a",
        );
        capture_seq += 1;
        let fifo_rep: serde_json::Value =
            serde_json::from_str(&call_intent(&actuator_proxy, WORLD_METHOD, &fifo_env))
                .expect("fifo capture JSON");
        assert_eq!(fifo_rep["ready"], true, "{fifo_rep}");
        assert_eq!(fifo_rep["focusRequest"]["target"], "win-b", "{fifo_rep}");
        let windows = fifo_rep["windows"].as_array().expect("windows array");
        let win_a = windows.iter().find(|w| w["win"] == "win-a").expect("win-a");
        let win_b = windows.iter().find(|w| w["win"] == "win-b").expect("win-b");
        assert_eq!(
            win_a["state"],
            serde_json::json!([]),
            "win-a must remain unmaximized: {win_a}"
        );
        assert_eq!(
            win_b["state"][0]["property"], "maximized",
            "focus win-b then toggle-maximize currentFocus must maximize win-b: {win_b}"
        );
        assert_eq!(
            win_b["state"][0]["value"], true,
            "focus win-b then toggle-maximize currentFocus must maximize win-b: {win_b}"
        );
        assert_eq!(
            world.settled_and_retired_counts_for_sender(&s_victim_unique),
            (0, 0),
            "post-loss orphan result must be suppressed"
        );
        let other_take = take_cmd(&s_other_proxy, "shared-client", 1);
        assert_eq!(other_take["outcome"], "ready", "{other_take}");
        assert_eq!(other_take["result"]["win"], "win-b", "{other_take}");

        let s_fresh = bus.session();
        let s_fresh_proxy = intent_proxy(&s_fresh);
        assert_eq!(
            take_cmd(&s_fresh_proxy, "shared-client", 1)["kind"],
            "unknown-command"
        );
        assert_eq!(
            queue_cmd(&s_fresh_proxy, "shared-client", 1)["outcome"],
            "queued"
        );
        drain_capture(&mut capture_seq);
        assert_eq!(
            take_cmd(&s_fresh_proxy, "shared-client", 1)["outcome"],
            "ready"
        );

        // 5. Positive-auth barrier: unrelated unique-sender loss does NOT
        //    reauthorize or refuse a live caller, while exact-sender loss
        //    invalidates only that sender's in-flight commit.
        let s_unrelated = bus.session();
        let s_unrelated_unique = s_unrelated
            .unique_name()
            .expect("unrelated unique")
            .to_string();
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let release_lock = Arc::new(async_lock::Mutex::new(()));
        let held_release = release_lock.lock_blocking();
        auth_calls_counter.store(0, std::sync::atomic::Ordering::SeqCst);
        *auth_gate_slot
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) =
            Some(Arc::new(super::TestQueueAuthGate {
                entered_tx,
                release_lock: release_lock.clone(),
                result_tx: None,
            }));

        let s_other_for_thread = s_other.clone();
        let live_barrier_req = format!(
            "{{\"v\":4,\"gen\":\"{generation}\",\"client\":\"other-c\",\"clientCmd\":\"2\",\
            \"command\":{{\"op\":\"select-numbered\",\"out\":null,\"index\":1}}}}"
        );
        let live_thread = std::thread::spawn(move || {
            let p = intent_proxy(&s_other_for_thread);
            serde_json::from_str::<serde_json::Value>(&call_intent(
                &p,
                QUEUE_METHOD,
                &live_barrier_req,
            ))
            .expect("live barrier JSON")
        });
        entered_rx
            .recv_timeout(std::time::Duration::from_secs(3))
            .expect("live QueueWorldCommand reached post-auth barrier");
        s_unrelated.close().expect("close s_unrelated connection");
        wait_until_retired_sender(&world, &s_unrelated_unique);
        drop(held_release);
        let live_rep = live_thread.join().expect("join live barrier thread");
        assert_eq!(live_rep["outcome"], "queued", "{live_rep}");
        assert_eq!(
            auth_calls_counter.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "unrelated peer loss must not cause reauthorization"
        );
        drain_capture(&mut capture_seq);
        assert_eq!(take_cmd(&s_other_proxy, "other-c", 2)["outcome"], "ready");

        // Exact-sender loss at the positive-auth barrier refuses unauthorized
        // without recreating the retired scope.
        let s_race = bus.session();
        let s_race_unique = s_race.unique_name().expect("race unique").to_string();
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (result_tx, result_rx) = std::sync::mpsc::channel();
        let release_lock = Arc::new(async_lock::Mutex::new(()));
        let held_release = release_lock.lock_blocking();
        *auth_gate_slot
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) =
            Some(Arc::new(super::TestQueueAuthGate {
                entered_tx,
                release_lock: release_lock.clone(),
                result_tx: Some(result_tx),
            }));

        let s_race_for_thread = s_race.clone();
        let race_req = format!(
            "{{\"v\":4,\"gen\":\"{generation}\",\"client\":\"race-client\",\"clientCmd\":\"1\",\
            \"command\":{{\"op\":\"select-numbered\",\"out\":null,\"index\":1}}}}"
        );
        let race_thread = std::thread::spawn(move || {
            let p = intent_proxy(&s_race_for_thread);
            let _ = p.call_method(QUEUE_METHOD, &(&race_req,));
        });
        entered_rx
            .recv_timeout(std::time::Duration::from_secs(3))
            .expect("QueueWorldCommand reached post-auth barrier");
        s_race.close().expect("close s_race connection");
        wait_until_retired_sender(&world, &s_race_unique);
        drop(held_release);
        let race_reply: serde_json::Value = serde_json::from_str(
            &result_rx
                .recv_timeout(std::time::Duration::from_secs(3))
                .expect("handler must complete and report exact-sender refusal"),
        )
        .expect("race reply JSON");
        assert_eq!(race_reply["outcome"], "rejected", "{race_reply}");
        assert_eq!(race_reply["kind"], "unauthorized", "{race_reply}");
        race_thread.join().expect("join race thread");
        assert!(
            !world.has_highwater_for_sender(&s_race_unique),
            "post-loss QueueWorldCommand must not recreate highwater namespace"
        );
        drain_capture(&mut capture_seq);
        assert_eq!(
            world.settled_and_retired_counts_for_sender(&s_race_unique),
            (0, 0),
            "post-loss QueueWorldCommand must not recreate retired scope"
        );

        drop(s_live_proxy);
        drop(s_live);
        drop(s_other_proxy);
        drop(s_other);
        drop(s_fresh_proxy);
        drop(s_fresh);
        drop(actuator_proxy);
        drop(actuator);
        server.close().expect("close server connection");
        drop(bus);
        monitor_thread
            .join()
            .expect("owned monitor thread must exit cleanly");
    }

    #[test]
    fn private_bus_b6_strict_ingress_precedence_and_no_state_effects() {
        use crate::world_service::{
            QUEUE_METHOD, READ_METHOD, TAKE_METHOD, WAIT_METHOD, WORLD_METHOD,
            WORLD_SERVICE_MAX_REQUEST,
        };
        let bus = PrivateBus::start();
        let server = bus.session();
        serve_intent_endpoint(&server, PlannerEndpoint::new());
        let owner = bus.session();
        owner
            .request_name(kwin_service())
            .expect("claim KWin name on private bus");
        let outsider = bus.session();
        let owner_proxy = intent_proxy(&owner);
        let outsider_proxy = intent_proxy(&outsider);

        let generation = discover_full(&owner_proxy, "test-adapter", "d-b6-1");
        let stale_gen = "stale-gen-0";

        let call_rejected_kind = |proxy: &zbus::blocking::Proxy<'_>, method: &str, body: &str| {
            let reply: serde_json::Value =
                serde_json::from_str(&call_intent(proxy, method, body)).expect("json reply");
            assert_eq!(reply["outcome"], "rejected", "{method}: {reply}");
            reply["kind"].as_str().expect("kind").to_owned()
        };

        // Oversize beats auth and malformed/duplicate JSON on all four endpoints.
        let oversize = format!(
            "{{\"v\":3,\"v\":4,\"pad\":\"{}\"}}",
            "x".repeat(WORLD_SERVICE_MAX_REQUEST)
        );
        for (proxy, method) in [
            (&outsider_proxy, QUEUE_METHOD),
            (&outsider_proxy, TAKE_METHOD),
            (&outsider_proxy, READ_METHOD),
            (&outsider_proxy, WAIT_METHOD),
        ] {
            let err = proxy
                .call::<_, _, (String,)>(method, &(oversize.clone(),))
                .expect_err("oversize request must fail closed");
            assert!(
                err.to_string().contains("request exceeds size bound"),
                "{method}: {err}"
            );
        }

        // Observed authorization on WaitWorldWake beats duplicate/malformed JSON.
        let dup_wait = format!(
            "{{\"v\":3,\"v\":4,\"gen\":\"{generation}\",\"adapter\":\"test-adapter\",\
              \"nonce\":\"w-dup\",\"cursor\":\"0\"}}"
        );
        assert_eq!(
            call_rejected_kind(&outsider_proxy, WAIT_METHOD, &dup_wait),
            "not-kwin-owner"
        );

        // Authorized top-level duplicates on all four endpoints -> malformed.
        let dup_queue = format!(
            "{{\"v\":3,\"v\":4,\"gen\":\"{generation}\",\"client\":\"panel-1\",\
              \"clientCmd\":\"1\",\"command\":{{\"op\":\"select-numbered\",\"out\":null,\"index\":1}}}}"
        );
        assert_eq!(
            call_rejected_kind(&outsider_proxy, QUEUE_METHOD, &dup_queue),
            "malformed"
        );
        let dup_take = format!(
            "{{\"v\":3,\"v\":4,\"gen\":\"{generation}\",\"client\":\"panel-1\",\"clientCmd\":\"1\"}}"
        );
        assert_eq!(
            call_rejected_kind(&outsider_proxy, TAKE_METHOD, &dup_take),
            "malformed"
        );
        assert_eq!(
            call_rejected_kind(&owner_proxy, WAIT_METHOD, &dup_wait),
            "malformed"
        );
        let dup_read = r#"{"v":3,"v":4,"req":"r-dup"}"#;
        assert_eq!(
            call_rejected_kind(&outsider_proxy, READ_METHOD, dup_read),
            "malformed"
        );

        // Nested and escaped-equivalent duplicate keys on QueueWorldCommand.
        let nested_escaped_queue = format!(
            "{{\"v\":4,\"gen\":\"{generation}\",\"client\":\"panel-1\",\"clientCmd\":\"1\",\
              \"command\":{{\"op\":\"select-numbered\",\"\\u006fp\":\"focus\",\"out\":null,\"index\":1}}}}"
        );
        assert_eq!(
            call_rejected_kind(&outsider_proxy, QUEUE_METHOD, &nested_escaped_queue),
            "malformed"
        );

        // WaitWorldWake precedence: duplicate > unknown-field > unsupported-version > unknown-value > generation-mismatch.
        assert_eq!(
            call_rejected_kind(
                &owner_proxy,
                WAIT_METHOD,
                &format!(
                    "{{\"v\":3,\"v\":4,\"extra\":1,\"gen\":\"{stale_gen}\",\"adapter\":\"\",\
                      \"nonce\":\"\",\"cursor\":\"01\"}}"
                ),
            ),
            "malformed"
        );
        assert_eq!(
            call_rejected_kind(
                &owner_proxy,
                WAIT_METHOD,
                &format!(
                    "{{\"v\":3,\"extra\":1,\"gen\":\"{stale_gen}\",\"adapter\":\"\",\
                      \"nonce\":\"\",\"cursor\":\"01\"}}"
                ),
            ),
            "unknown-field"
        );
        assert_eq!(
            call_rejected_kind(
                &owner_proxy,
                WAIT_METHOD,
                &format!(
                    "{{\"v\":3,\"gen\":\"{stale_gen}\",\"adapter\":\"\",\
                      \"nonce\":\"\",\"cursor\":\"01\"}}"
                ),
            ),
            "unsupported-version"
        );
        assert_eq!(
            call_rejected_kind(
                &owner_proxy,
                WAIT_METHOD,
                &format!(
                    "{{\"v\":4,\"gen\":\"{stale_gen}\",\"adapter\":\"test-adapter\",\
                      \"nonce\":\"w-bad\",\"cursor\":\"01\"}}"
                ),
            ),
            "unknown-value"
        );
        assert_eq!(
            call_rejected_kind(
                &owner_proxy,
                WAIT_METHOD,
                &format!(
                    "{{\"v\":4,\"gen\":\"{stale_gen}\",\"adapter\":\"test-adapter\",\
                      \"nonce\":\"w-stale\",\"cursor\":\"0\"}}"
                ),
            ),
            "generation-mismatch"
        );

        // Refusals did not park a waiter or queue work: a clean WaitWorldWake parks and wakes on valid QueueWorldCommand.
        let waiter_conn = owner.clone();
        let waiter_req = format!(
            "{{\"v\":4,\"gen\":\"{generation}\",\"adapter\":\"test-adapter\",\
              \"nonce\":\"w-ok\",\"cursor\":\"0\"}}"
        );
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let proxy = intent_proxy(&waiter_conn);
            let reply: (String,) = proxy
                .call(WAIT_METHOD, &(waiter_req,))
                .expect("wait answers");
            let _ = tx.send(reply.0);
        });
        std::thread::sleep(std::time::Duration::from_millis(150));
        assert!(
            rx.try_recv().is_err(),
            "refusals must not cause immediate phantom wake"
        );

        let queued: serde_json::Value = serde_json::from_str(&call_intent(
            &outsider_proxy,
            QUEUE_METHOD,
            &format!(
                "{{\"v\":4,\"gen\":\"{generation}\",\"client\":\"panel-1\",\"clientCmd\":\"1\",\
                  \"command\":{{\"op\":\"select-numbered\",\"out\":null,\"index\":1}}}}"
            ),
        ))
        .expect("queue reply");
        assert_eq!(queued["outcome"], "queued");
        assert_eq!(queued["globalCmd"], "1");

        let wake: serde_json::Value = serde_json::from_str(
            &rx.recv_timeout(std::time::Duration::from_secs(10))
                .expect("parked wait wakes on valid queue"),
        )
        .expect("wake json");
        assert_eq!(wake["outcome"], "wake");
        assert_eq!(wake["cursor"], "1");

        // Capture drains the single valid command; Take refusal does not consume; Read refusal does not disturb presentation.
        let envelope = capture_envelope("test-adapter", &generation, "actuator-1", 1);
        let accepted: serde_json::Value =
            serde_json::from_str(&call_intent(&owner_proxy, WORLD_METHOD, &envelope))
                .expect("capture reply");
        assert_eq!(accepted["ready"], true);

        assert_eq!(
            call_rejected_kind(&outsider_proxy, TAKE_METHOD, &dup_take),
            "malformed"
        );
        let take_ok: serde_json::Value = serde_json::from_str(&call_intent(
            &outsider_proxy,
            TAKE_METHOD,
            &format!(
                "{{\"v\":4,\"gen\":\"{generation}\",\"client\":\"panel-1\",\"clientCmd\":\"1\"}}"
            ),
        ))
        .expect("take reply");
        assert_eq!(take_ok["outcome"], "ready");

        assert_eq!(
            call_rejected_kind(&outsider_proxy, READ_METHOD, dup_read),
            "malformed"
        );
        let read_ok: serde_json::Value = serde_json::from_str(&call_intent(
            &outsider_proxy,
            READ_METHOD,
            r#"{"v":4,"req":"r-ok"}"#,
        ))
        .expect("read reply");
        assert_eq!(read_ok["outcome"], "presentation");
        assert_eq!(read_ok["rev"], "1");

        drop(outsider_proxy);
        drop(outsider);
        drop(owner_proxy);
        drop(owner);
        server.close().expect("close server connection");
        drop(bus);
    }

    fn daemon_call_count(calls: &[String], member: &str) -> usize {
        calls.iter().filter(|call| call.as_str() == member).count()
    }

    fn assert_no_auth_queries(calls: &[String], context: &str) {
        for member in ["GetId", "GetNameOwner", "GetConnectionUnixUser"] {
            assert_eq!(
                daemon_call_count(calls, member),
                0,
                "{context}: expected no {member} after warmup, observed {calls:?}"
            );
        }
    }

    fn discovery_accepted(
        proxy: &zbus::blocking::Proxy<'_>,
        adapter: &str,
        sequence: u64,
    ) -> serde_json::Value {
        use crate::world_service::DISCOVERY_METHOD;
        let reply: serde_json::Value = serde_json::from_str(&call_intent(
            proxy,
            DISCOVERY_METHOD,
            &handshake_request(adapter, &format!("auth-cache-{sequence}")),
        ))
        .expect("discovery reply is JSON");
        assert_eq!(reply["type"], "handshake-reply", "{reply}");
        assert_eq!(reply["kind"], "", "{reply}");
        assert_eq!(reply["ready"], false, "{reply}");
        assert!(
            reply["gen"]
                .as_str()
                .is_some_and(|generation| !generation.is_empty()),
            "successful discovery must carry the serving generation: {reply}"
        );
        reply
    }

    fn discovery_rejected(
        proxy: &zbus::blocking::Proxy<'_>,
        adapter: &str,
        sequence: u64,
        kind: &str,
    ) -> serde_json::Value {
        use crate::world_service::DISCOVERY_METHOD;
        let reply: serde_json::Value = serde_json::from_str(&call_intent(
            proxy,
            DISCOVERY_METHOD,
            &handshake_request(adapter, &format!("auth-cache-{sequence}")),
        ))
        .expect("discovery reply is JSON");
        assert_eq!(reply["outcome"], "rejected", "{reply}");
        assert_eq!(reply["kind"], kind, "{reply}");
        reply
    }

    #[test]
    fn armed_namespace_prefers_observed_owner_over_later_baseline_reply() {
        let bus = PrivateBus::start();
        let caller = bus.session();
        let caller_unique = caller
            .unique_name()
            .expect("caller connection has a unique name")
            .to_string();
        let connection = bus.session();
        let (auth, _messages) =
            crate::serving_auth::arm(&connection, kwin_service()).expect("arm observer");
        assert!(
            auth.baseline_unknown(),
            "arming no longer blocks for the baseline; recovery must not mask signals"
        );

        // Real receive positions capture the reviewed sequence: the owner
        // change is received at `signal_position` and the request arrives
        // later at `target`, while the initial arm baseline is unknown.
        let read_position = |()| {
            connection
                .call_method(
                    Some("org.freedesktop.DBus"),
                    "/org/freedesktop/DBus",
                    Some("org.freedesktop.DBus"),
                    "GetId",
                    &(),
                )
                .expect("daemon reply carries a receive position")
                .recv_position()
        };
        let signal_position = read_position(());
        let target = read_position(());
        assert!(
            target > signal_position,
            "the request must be received after the owner change"
        );
        auth.note_selected_owner_change(signal_position, Some(&caller_unique));

        let namespace = async_io::block_on(super::resolve_armed_namespace(
            &auth,
            connection.inner(),
            target,
        ))
        .expect("an observed owner must authorize without a live lookup");
        assert!(
            namespace.authorizes_sender(&caller_unique),
            "the owner observed before the request must authorize it"
        );
        assert!(
            auth.baseline_unknown(),
            "a live GetNameOwner reply would land after the request and must not run when \
             the observed owner already covers it"
        );
    }

    #[test]
    fn startup_drains_signal_flood_and_keeps_trusted_owner_change() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::mpsc;
        use std::time::Duration;

        let bus = PrivateBus::start();
        let original_owner = bus.session();
        original_owner
            .request_name(kwin_service())
            .expect("claim KWin name on private bus");
        let server = bus.session();
        let endpoint = PlannerEndpoint::without_intent_store();

        let (gate_reached, gate_wait) = mpsc::channel();
        let (gate_release, gate_resume) = mpsc::channel();
        let drainer_exited = Arc::new(AtomicBool::new(false));
        let publish_connection = server.clone();
        let publish_exited = Arc::clone(&drainer_exited);
        let (published, publish_result) = mpsc::channel();
        let publisher = std::thread::spawn(move || {
            let result = super::publish_serving_endpoint_inner(
                &publish_connection,
                endpoint,
                Some(Box::new(move || {
                    gate_reached.send(()).expect("signal startup gate");
                    gate_resume.recv().expect("wait for the signal flood");
                })),
                Some(publish_exited),
            );
            let _ = published.send(result);
        });

        gate_wait
            .recv_timeout(Duration::from_secs(10))
            .expect("startup must reach the drain gate");
        // Each live connection emits its own unrelated NameOwnerChanged at
        // Hello. More than the 64-slot unfiltered queue, held while startup is
        // paused between blocking daemon calls, would block the socket reader
        // if the single drainer were not already consuming the same stream.
        let burst: Vec<Connection> = (0..96).map(|_| bus.session()).collect();

        // Replace the trusted owner after the startup baseline was captured
        // but before publication. The ordered stream must retain these
        // signals, not just the later baseline.
        original_owner
            .release_name(kwin_service())
            .expect("release KWin name");
        let new_owner = bus.session();
        new_owner
            .request_name(kwin_service())
            .expect("new owner claims KWin name");
        let new_owner_unique = new_owner
            .unique_name()
            .expect("new owner has a unique name")
            .to_string();

        gate_release.send(()).expect("release startup gate");
        let (auth, observer) = publish_result
            .recv_timeout(Duration::from_secs(20))
            .expect("startup must complete while the bounded stream is flooded")
            .expect("startup must succeed");
        publisher.join().expect("publisher thread must exit");

        let probe_position = server
            .call_method(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                Some("org.freedesktop.DBus"),
                "GetId",
                &(),
            )
            .expect("read a post-publication position")
            .recv_position();
        assert!(
            async_io::block_on(auth.wait_for_processed(probe_position)),
            "the drainer must process every message before the probe position"
        );
        assert_eq!(
            auth.owner_at(probe_position),
            Some(Some(new_owner_unique)),
            "the trusted-owner change received during startup must not be lost"
        );
        assert!(
            auth.planner_name_acquired_for(probe_position),
            "the ordered stream must confirm activation at or before the probe"
        );

        server.close().expect("close serving connection");
        observer.join().expect("the single drainer must exit");
        assert!(
            drainer_exited.load(Ordering::SeqCst),
            "the startup drainer must be joined, not leaked"
        );
        drop(burst);
        drop(new_owner);
        drop(original_owner);
    }

    #[test]
    fn startup_failure_joins_the_single_drainer() {
        use std::sync::atomic::{AtomicBool, Ordering};

        let bus = PrivateBus::start();
        let existing = bus.session();
        existing
            .request_name(SERVICE)
            .expect("another planner owns the service name");
        let server = bus.session();
        let drainer_exited = Arc::new(AtomicBool::new(false));

        let result = super::publish_serving_endpoint_inner(
            &server,
            PlannerEndpoint::without_intent_store(),
            None,
            Some(Arc::clone(&drainer_exited)),
        );
        result
            .err()
            .expect("DoNotQueue acquisition against a live owner must fail");
        assert!(
            drainer_exited.load(Ordering::SeqCst),
            "a failed startup must join the drainer instead of leaking its thread"
        );
        assert!(
            server.is_closed(),
            "a failed startup must close the serving connection so no iterator or match leaks"
        );
        drop(existing);
    }

    /// Startup cleanup closes the terminal barrier first and then the serving
    /// connection. When the drainer wakes on the stream's own end instead of a
    /// queued transport error, that coordinated close must remain silent:
    /// `receive-ended` is reserved for an ordered monitor that ended without an
    /// owner-initiated shutdown.
    #[test]
    fn startup_closed_barrier_eof_does_not_log_receive_ended() {
        let bus = PrivateBus::start();
        let root = fresh_intent_root().expect("create an isolated broker log directory");
        let session = BrokerSession::start_test(Level::Info, &root, false);
        let log = session.log();
        let endpoint = PlannerEndpoint::without_intent_store().with_log(log.clone());
        let server = bus.session();
        let our_unique = server
            .unique_name()
            .expect("serving connection has a unique name")
            .to_string();
        let (auth, messages) =
            crate::serving_auth::arm(&server, kwin_service()).expect("arm serving stream");

        // Mirror `ServingObserver::shutdown`'s order: close the terminal
        // barrier, close the serving connection, then join. Exhausting the
        // iterator first removes the transport race and hands the drainer the
        // closed-barrier EOF edge directly; that path previously exited the
        // loop without the `auth.is_closed()` check and logged `receive-ended`.
        auth.close();
        let closed = server.clone();
        server.close().expect("close the serving connection");
        let mut messages = messages;
        messages.by_ref().for_each(drop);

        let _ = super::run_serving_receive_loop(
            &closed,
            messages,
            &endpoint.world,
            &auth,
            Some(&our_unique),
            &log,
        );

        // `serve` records the failed publication after joining the drainer;
        // emitting the same record proves this isolated writer is live, so the
        // negative assertion below cannot pass vacuously.
        log.broker_fault(BrokerFault::PublicationFailed);
        session.finish();

        let text = std::fs::read_to_string(root.join("broker.log"));
        let _ = std::fs::remove_dir_all(root);
        let text = text.expect("read the flushed broker log");
        assert!(
            text.contains(" | ERROR | broker | broker-fault | reason=publication-failed"),
            "the isolated broker log must capture the startup failure: {text}"
        );
        assert!(
            !text.contains("reason=receive-ended"),
            "a coordinated startup shutdown must not log receive-ended: {text}"
        );
    }

    #[test]
    fn private_bus_set_log_level_authorizes_before_validating_and_filters_live() {
        let bus = PrivateBus::start();
        let owner = bus.session();
        owner
            .request_name(kwin_service())
            .expect("claim KWin name on private bus");
        let root = match fresh_intent_root() {
            Ok(root) => root,
            Err(err) => {
                eprintln!("SKIP: temp dir unavailable for hermetic log-level test: {err}");
                return;
            }
        };
        let session =
            crate::broker_log::BrokerSession::start_test(tiler_log::Level::Info, &root, false);
        let log = session.log();
        let (server, auth, receive_thread) = serve_world_armed(
            &bus,
            PlannerEndpoint::without_intent_store().with_log(log.clone()),
        );
        let owner_proxy = intent_proxy(&owner);
        // Warm the armed stream so every later request sits after our own
        // planner-name acquisition.
        discovery_accepted(&owner_proxy, "set-log-level", 0);

        let call =
            |proxy: &zbus::blocking::Proxy<'_>, level: &str| -> Result<(String,), zbus::Error> {
                proxy.call("SetLogLevel", &(level.to_owned(),))
            };
        let error_name = |error: zbus::Error| -> String {
            match error {
                zbus::Error::MethodError(name, _, _) => name.to_string(),
                other => panic!("expected a D-Bus method error, got {other:?}"),
            }
        };

        // A same-UID non-owner is authorized: diagnostics do not require
        // compositor ownership.
        let outsider = bus.session();
        let outsider_proxy = intent_proxy(&outsider);
        assert_eq!(
            call(&outsider_proxy, "debug").expect("authorized debug").0,
            "debug"
        );
        assert_eq!(log.level(), tiler_log::Level::Debug);
        log.log(
            tiler_log::Level::Debug,
            tiler_log::Event::WorldCall,
            &[tiler_log::Field::text(
                tiler_log::FieldKey::Mode,
                "probe-before",
            )],
        );

        // An authorized caller sending an unknown level gets the standard
        // invalid-argument error.
        assert_eq!(
            error_name(call(&outsider_proxy, "bogus").expect_err("bogus level must refuse")),
            "org.freedesktop.DBus.Error.InvalidArgs"
        );
        assert_eq!(log.level(), tiler_log::Level::Debug);
        assert_eq!(
            call(&outsider_proxy, "info").expect("authorized info").0,
            "info"
        );
        assert_eq!(log.level(), tiler_log::Level::Info);
        log.log(
            tiler_log::Level::Debug,
            tiler_log::Event::WorldCall,
            &[tiler_log::Field::text(
                tiler_log::FieldKey::Mode,
                "probe-after",
            )],
        );

        // Inject a mismatched effective UID into this caller's real cache
        // slot: authorization must fail before the bogus level is validated.
        let denied = bus.session();
        let denied_unique = denied
            .unique_name()
            .expect("denied connection has a unique name")
            .to_string();
        auth.store_uid(
            &denied_unique,
            rustix::process::geteuid().as_raw().wrapping_add(1),
            auth.uid_epoch(),
        );
        let denied_proxy = intent_proxy(&denied);
        assert_eq!(
            error_name(call(&denied_proxy, "bogus").expect_err("mismatched UID must refuse")),
            "com.omnitiler.Planner1.Unauthorized"
        );

        drop(denied_proxy);
        drop(denied);
        drop(outsider_proxy);
        drop(outsider);
        drop(owner_proxy);
        drop(owner);
        server.close().expect("close serving connection");
        receive_thread
            .join()
            .expect("owned serving receive thread must exit cleanly");
        session.finish();

        let text = std::fs::read_to_string(root.join("broker.log")).unwrap_or_default();
        assert!(
            text.contains("| DEBUG | broker | world-call | mode=probe-before"),
            "the live debug opt-in must emit: {text}"
        );
        assert!(
            !text.contains("mode=probe-after"),
            "the live info opt-in must filter debug records: {text}"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn private_bus_auth_cache_typed_queries_stop_after_warmup() {
        use crate::test_private_bus::BusMonitor;
        let bus = PrivateBus::start();
        let owner = bus.session();
        owner
            .request_name(kwin_service())
            .expect("claim KWin name on private bus");
        let owner_unique = owner
            .unique_name()
            .expect("owner connection has a unique name")
            .to_string();
        let monitor = BusMonitor::start(&bus);
        let (server, auth, receive_thread) =
            serve_world_armed(&bus, PlannerEndpoint::without_intent_store());
        let owner_proxy = intent_proxy(&owner);

        // Publication arms the immutable identity once; nothing per request.
        let published = monitor.segment(&server, 1);
        assert_eq!(daemon_call_count(&published, "GetId"), 1, "{published:?}");
        assert_eq!(
            daemon_call_count(&published, "GetNameOwner"),
            1,
            "{published:?}"
        );
        assert_eq!(
            daemon_call_count(&published, "GetConnectionUnixUser"),
            0,
            "{published:?}"
        );

        // First authorized request warms the caller UID cache.
        discovery_accepted(&owner_proxy, "auth-cache", 0);
        let warmup = monitor.segment(&server, 2);
        assert_eq!(
            daemon_call_count(&warmup, "GetConnectionUnixUser"),
            1,
            "{warmup:?}"
        );
        assert_eq!(daemon_call_count(&warmup, "GetId"), 0, "{warmup:?}");
        assert_eq!(daemon_call_count(&warmup, "GetNameOwner"), 0, "{warmup:?}");
        assert_eq!(
            auth.cached_uid(&owner_unique),
            Some(rustix::process::geteuid().as_raw()),
            "the warmup request must have populated the caller cache"
        );

        const STEADY_CALLS: u64 = 8;
        for sequence in 1..=STEADY_CALLS {
            discovery_accepted(&owner_proxy, "auth-cache", sequence);
        }
        let steady = monitor.segment(&server, 3);
        assert_no_auth_queries(&steady, "steady state");

        drop(owner_proxy);
        drop(owner);
        server.close().expect("close serving connection");
        receive_thread
            .join()
            .expect("owned serving receive thread must exit cleanly");
        drop(monitor);
        drop(bus);
    }

    #[test]
    fn private_bus_auth_cache_owner_transfer_and_loss_decisions() {
        use crate::test_private_bus::BusMonitor;
        let bus = PrivateBus::start();
        let owner_a = bus.session();
        owner_a
            .request_name(kwin_service())
            .expect("claim KWin name on private bus");
        let monitor = BusMonitor::start(&bus);
        let (server, _auth, receive_thread) =
            serve_world_armed(&bus, PlannerEndpoint::without_intent_store());
        let owner_b = bus.session();
        let proxy_a = intent_proxy(&owner_a);
        let proxy_b = intent_proxy(&owner_b);

        let published = monitor.segment(&server, 1);
        assert_eq!(daemon_call_count(&published, "GetId"), 1, "{published:?}");
        assert_eq!(
            daemon_call_count(&published, "GetNameOwner"),
            1,
            "{published:?}"
        );
        assert_eq!(
            daemon_call_count(&published, "GetConnectionUnixUser"),
            0,
            "{published:?}"
        );

        discovery_accepted(&proxy_a, "auth-cache", 0);
        // The future owner is same-UID but not the selected compositor yet.
        discovery_rejected(&proxy_b, "auth-cache", 1, "not-kwin-owner");
        let warmup = monitor.segment(&server, 2);
        assert_eq!(
            daemon_call_count(&warmup, "GetConnectionUnixUser"),
            2,
            "{warmup:?}"
        );
        assert_eq!(daemon_call_count(&warmup, "GetId"), 0, "{warmup:?}");
        assert_eq!(daemon_call_count(&warmup, "GetNameOwner"), 0, "{warmup:?}");

        // Loss without a successor is observed before the caller's request.
        owner_a
            .release_name(kwin_service())
            .expect("release KWin name");
        discovery_rejected(&proxy_a, "auth-cache", 2, "namespace-unavailable");
        // The superseded owner stays rejected immediately after transfer.
        owner_b
            .request_name(kwin_service())
            .expect("new owner claims KWin name");
        discovery_rejected(&proxy_a, "auth-cache", 3, "not-kwin-owner");
        // The new owner authorizes only after its claim became visible.
        discovery_accepted(&proxy_b, "auth-cache", 4);
        // Final loss with no successor keeps every caller unauthorized.
        owner_b
            .release_name(kwin_service())
            .expect("release KWin name");
        discovery_rejected(&proxy_b, "auth-cache", 5, "namespace-unavailable");
        discovery_rejected(&proxy_a, "auth-cache", 6, "namespace-unavailable");

        let transferred = monitor.segment(&server, 3);
        assert_no_auth_queries(&transferred, "owner transfer and loss");

        drop(proxy_a);
        drop(proxy_b);
        drop(owner_a);
        drop(owner_b);
        server.close().expect("close serving connection");
        receive_thread
            .join()
            .expect("owned serving receive thread must exit cleanly");
        drop(monitor);
        drop(bus);
    }

    #[test]
    fn private_bus_auth_cache_caller_disconnect_evicts_uid() {
        let bus = PrivateBus::start();
        let caller = bus.session();
        caller
            .request_name(kwin_service())
            .expect("claim KWin name on private bus");
        let caller_unique = caller
            .unique_name()
            .expect("caller connection has a unique name")
            .to_string();
        let (server, auth, receive_thread) =
            serve_world_armed(&bus, PlannerEndpoint::without_intent_store());
        {
            let caller_proxy = intent_proxy(&caller);
            discovery_accepted(&caller_proxy, "auth-cache", 0);
        }
        let expected_uid = rustix::process::geteuid().as_raw();
        assert_eq!(
            auth.cached_uid(&caller_unique),
            Some(expected_uid),
            "the authorized request must have cached the caller UID"
        );

        drop(caller);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while auth.cached_uid(&caller_unique).is_some() {
            assert!(
                std::time::Instant::now() < deadline,
                "caller disconnect must evict the cached UID"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(
            auth.cached_uid(&caller_unique),
            None,
            "the evicted caller UID must stay removed"
        );

        server.close().expect("close serving connection");
        receive_thread
            .join()
            .expect("owned serving receive thread must exit cleanly");
        drop(bus);
    }

    #[test]
    fn private_bus_auth_cache_unarmed_path_keeps_live_queries() {
        use crate::test_private_bus::BusMonitor;
        let bus = PrivateBus::start();
        let monitor = BusMonitor::start(&bus);
        let server = bus.session();
        let owner = bus.session();
        owner
            .request_name(kwin_service())
            .expect("claim KWin name on private bus");
        serve_intent_endpoint(&server, PlannerEndpoint::without_intent_store());
        let owner_proxy = intent_proxy(&owner);
        let outsider = bus.session();
        let outsider_proxy = intent_proxy(&outsider);
        let _setup = monitor.segment(&server, 1);

        // Without the ordered cache every authorized route call performs the
        // same live queries, and the owner decision is re-evaluated.
        discovery_accepted(&owner_proxy, "auth-cache", 0);
        let first_owner = monitor.segment(&server, 2);
        assert_eq!(
            daemon_call_count(&first_owner, "GetConnectionUnixUser"),
            1,
            "{first_owner:?}"
        );
        assert_eq!(
            daemon_call_count(&first_owner, "GetId"),
            1,
            "{first_owner:?}"
        );
        assert_eq!(
            daemon_call_count(&first_owner, "GetNameOwner"),
            1,
            "{first_owner:?}"
        );

        discovery_rejected(&outsider_proxy, "auth-cache", 1, "not-kwin-owner");
        let outsider_calls = monitor.segment(&server, 3);
        assert_eq!(
            daemon_call_count(&outsider_calls, "GetConnectionUnixUser"),
            1,
            "{outsider_calls:?}"
        );
        assert_eq!(
            daemon_call_count(&outsider_calls, "GetId"),
            1,
            "{outsider_calls:?}"
        );
        assert_eq!(
            daemon_call_count(&outsider_calls, "GetNameOwner"),
            1,
            "{outsider_calls:?}"
        );

        discovery_accepted(&owner_proxy, "auth-cache", 2);
        let second_owner = monitor.segment(&server, 4);
        assert_eq!(
            daemon_call_count(&second_owner, "GetConnectionUnixUser"),
            1,
            "{second_owner:?}"
        );
        assert_eq!(
            daemon_call_count(&second_owner, "GetId"),
            1,
            "{second_owner:?}"
        );
        assert_eq!(
            daemon_call_count(&second_owner, "GetNameOwner"),
            1,
            "{second_owner:?}"
        );

        owner
            .release_name(kwin_service())
            .expect("release KWin name");
        discovery_rejected(&owner_proxy, "auth-cache", 3, "namespace-unavailable");
        let loss_calls = monitor.segment(&server, 5);
        assert_eq!(
            daemon_call_count(&loss_calls, "GetConnectionUnixUser"),
            1,
            "{loss_calls:?}"
        );
        assert_eq!(daemon_call_count(&loss_calls, "GetId"), 1, "{loss_calls:?}");
        assert_eq!(
            daemon_call_count(&loss_calls, "GetNameOwner"),
            1,
            "{loss_calls:?}"
        );

        drop(outsider_proxy);
        drop(outsider);
        drop(owner_proxy);
        drop(owner);
        server.close().expect("close serving connection");
        drop(monitor);
        drop(bus);
    }
}
