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
//! Boundary rules: no Rust-to-KWin calls except `org.freedesktop.DBus`
//! identity/owner queries (`GetConnectionUnixUser` for same-UID caller
//! verification, `GetId` plus `GetNameOwner(org.kde.KWin)` for opaque-intent
//! and native-preimage namespace derivation and live-KWin-owner authorization), no other
//! persistence beyond the session-scoped opaque intent snapshot plus the
//! separate native preimage snapshot, no
//! tray coupling, no autostart, no native mutation. Bounded single-flight
//! endpoint handling via independent world-capture, intent, and preimage
//! non-queuing async locks (the query/command routes are short broker
//! critical sections under the backend mutex and never take the capture
//! lock, so they stay responsive during a capture flight; the intent and
//! preimage slots persist to different files and never exclude each other,
//! so back-to-back seed reads admit together). Name acquisition uses `DoNotQueue`;
//! name loss is terminal. Capture/discovery calls authorize fail-closed: the
//! caller unique name's Unix UID must equal the Planner geteuid AND the
//! caller must be the current KWin unique owner (single live sender). The
//! query/command routes authorize same-UID only (independent role):
//! presenting, queueing, and collecting never actuate. WorldWake signals
//! (`WorldWake(gen, rev, kind)`) wake the actuator after queued commands and
//! subscribers after accepted captures; both are best-effort.
//!
//! Rust returns domain rejections in-band; the KWin adapter journals the
//! bounded command and rejection lines after it receives each reply.

use std::io::Write;
use std::sync::Arc;

use zbus::blocking::{Connection, MessageIterator};
use zbus::fdo::{RequestNameFlags, RequestNameReply};
use zbus::message::Type;
use zbus::{MatchRule, fdo::NameOwnerChanged};

use crate::float_intent_store::{
    FloatIntentStore, INTENT_MAX_REPLY_BYTES, INTENT_MAX_REQUEST_BYTES, IntentNamespace,
};
use crate::native_preimage_store::NativePreimageStore;
use crate::world_service::{
    WORLD_SERVICE_MAX_REPLY, WORLD_SERVICE_MAX_REQUEST, WorldService, world_egress_summary,
    world_ingress_summary,
};

pub const SERVICE: &str = "com.omnitiler.Planner";
pub const OBJECT: &str = "/com/omnitiler/Planner";
pub const INTERFACE: &str = "com.omnitiler.Planner1";
/// Best-effort wake signal: `WorldWake(gen, rev, kind)` with kind
/// `presentation-updated` (accepted capture, subscribers re-read) or
/// `command-queued` (new queued command, actuator sends a fresh capture).
pub const WORLD_WAKE_SIGNAL: &str = "WorldWake";
/// Well-known KWin service name for intent caller authorization and
/// namespace derivation. Never accepted from the caller.
pub const KWIN_SERVICE: &str = "org.kde.KWin";

/// Pure same-UID decision. Accepts iff `caller_uid` is present and equals
/// `expected_uid`; missing or differing UIDs reject fail-closed.
#[must_use]
pub fn caller_uid_authorized(caller_uid: Option<u32>, expected_uid: u32) -> bool {
    matches!(caller_uid, Some(uid) if uid == expected_uid)
}

// No nested-KWin manifest binding, nested mode, manifest parsing,
// forensics, or ambient environment authority in this service.

#[derive(Clone, Copy)]
enum PlanEarlyExit {
    Busy,
    Closed,
    Oversize,
    Unauthorized,
}

fn plan_early_exit_summary(exit: PlanEarlyExit) -> &'static str {
    match exit {
        PlanEarlyExit::Busy => {
            "omnitiler:plan-summary direction=egress op=unknown correlation=- outcome=unavailable kind=busy base_revision=- detail=early-exit"
        }
        PlanEarlyExit::Closed => {
            "omnitiler:plan-summary direction=egress op=unknown correlation=- outcome=unavailable kind=connection-closed base_revision=- detail=early-exit"
        }
        PlanEarlyExit::Oversize => {
            "omnitiler:plan-summary direction=egress op=unknown correlation=- outcome=unavailable kind=request-oversize base_revision=- detail=early-exit"
        }
        PlanEarlyExit::Unauthorized => {
            "omnitiler:plan-summary direction=egress op=unknown correlation=- outcome=rejected kind=unauthorized base_revision=- detail=early-exit"
        }
    }
}

fn emit_plan_early_exit(exit: PlanEarlyExit) {
    eprintln!("{}", plan_early_exit_summary(exit));
}

/// True when a broker reply carries the named outcome token.
fn is_outcome(reply: &str, outcome: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(reply)
        .ok()
        .and_then(|v| v.get("outcome").cloned())
        .and_then(|v| v.as_str().map(ToOwned::to_owned))
        .is_some_and(|got| got == outcome)
}

/// Best-effort `WorldWake` emission for replies carrying a generation plus a
/// decimal revision (`rev` on accepted captures, `globalCmd` on queued
/// commands). Emission failure never fails the call: the wake is a latency
/// hint, and both sides re-sync on their next poll.
async fn emit_world_wake_if_ready(connection: &zbus::Connection, reply: &str, kind: &str) {
    let parsed: Option<serde_json::Value> = serde_json::from_str(reply).ok();
    let generation = parsed
        .as_ref()
        .and_then(|v| v.get("gen"))
        .and_then(serde_json::Value::as_str);
    let revision = parsed.as_ref().and_then(|v| {
        v.get("rev")
            .or_else(|| v.get("globalCmd"))
            .and_then(serde_json::Value::as_str)
    });
    let (Some(generation), Some(revision)) = (generation, revision) else {
        return;
    };
    if revision == "null" {
        return;
    }
    let _ = connection
        .emit_signal(
            None::<&str>,
            OBJECT,
            INTERFACE,
            WORLD_WAKE_SIGNAL,
            &(generation, revision, kind),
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
    #[cfg(test)]
    queue_auth_gate: Arc<std::sync::Mutex<Option<Arc<TestQueueAuthGate>>>>,
    #[cfg(test)]
    queue_auth_calls: Arc<std::sync::atomic::AtomicUsize>,
}

impl PlannerEndpoint {
    #[must_use]
    pub fn new() -> Self {
        Self {
            world: WorldService::new(),
            intent_store: FloatIntentStore::from_runtime_dir(),
            preimage_store: NativePreimageStore::from_runtime_dir(),
            intent_lock: Arc::new(async_lock::Mutex::new(())),
            preimage_lock: Arc::new(async_lock::Mutex::new(())),
            #[cfg(test)]
            queue_auth_gate: Arc::new(std::sync::Mutex::new(None)),
            #[cfg(test)]
            queue_auth_calls: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        }
    }

    /// Test seam: endpoint with the intent store rooted at a private
    /// directory. Production always uses [`Self::new`] (runtime dir).
    #[must_use]
    pub fn with_intent_root(root: std::path::PathBuf) -> Self {
        Self {
            world: WorldService::new(),
            intent_store: Some(FloatIntentStore::with_root(root.clone())),
            preimage_store: Some(NativePreimageStore::with_root(root)),
            intent_lock: Arc::new(async_lock::Mutex::new(())),
            preimage_lock: Arc::new(async_lock::Mutex::new(())),
            #[cfg(test)]
            queue_auth_gate: Arc::new(std::sync::Mutex::new(None)),
            #[cfg(test)]
            queue_auth_calls: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        }
    }

    /// Test seam: endpoint without an intent store (missing runtime dir).
    /// Intent and preimage calls degrade or report unavailable without
    /// touching disk.
    #[must_use]
    pub fn without_intent_store() -> Self {
        Self {
            world: WorldService::new(),
            intent_store: None,
            preimage_store: None,
            intent_lock: Arc::new(async_lock::Mutex::new(())),
            preimage_lock: Arc::new(async_lock::Mutex::new(())),
            #[cfg(test)]
            queue_auth_gate: Arc::new(std::sync::Mutex::new(None)),
            #[cfg(test)]
            queue_auth_calls: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        }
    }
}

impl Default for PlannerEndpoint {
    fn default() -> Self {
        Self::new()
    }
}

/// Fail-closed same-UID caller verification. Converts `caller` to a unique D-Bus name, queries
/// `org.freedesktop.DBus.GetConnectionUnixUser` for the caller UID through
/// the existing `DBusProxy`, and accepts iff that UID equals the Planner
/// geteuid. Any name conversion, proxy, UID lookup, or mismatch failure
/// rejects.
async fn verify_same_uid_caller(connection: &zbus::Connection, caller: &str) -> bool {
    let Ok(unique_name) = zbus::names::UniqueName::try_from(caller) else {
        return false;
    };
    let Ok(dbus) = zbus::fdo::DBusProxy::new(connection).await else {
        return false;
    };
    let Ok(caller_uid) = dbus.get_connection_unix_user(unique_name.into()).await else {
        return false;
    };
    caller_uid_authorized(Some(caller_uid), rustix::process::geteuid().as_raw())
}

async fn verify_planner_caller(connection: &zbus::Connection, caller: &str) -> bool {
    verify_same_uid_caller(connection, caller).await
}

/// Derive the float-intent namespace from the serving bus: the session bus
/// id plus the current `org.kde.KWin` unique owner. `None` when either query
/// fails or the bus values fail validation (missing KWin owner included).
/// Never logs: callers carry only fixed reasons, never the queried values.
async fn resolve_intent_namespace(connection: &zbus::Connection) -> Option<IntentNamespace> {
    let dbus = zbus::fdo::DBusProxy::new(connection).await.ok()?;
    let bus_id = dbus.get_id().await.ok()?.to_string();
    let service: zbus::names::BusName<'_> = KWIN_SERVICE.try_into().ok()?;
    let owner = dbus.get_name_owner(service).await.ok()?.to_string();
    IntentNamespace::parse(&bus_id, &owner)
}

/// Shared admission gate for the intent and preimage methods: bounded
/// non-queuing single-flight on the caller-supplied per-store lock (never
/// the plan lock, so a settled call awaiting credential/namespace queries
/// cannot make the regular plan route go busy) with same-UID verification
/// and connection-loss checks. Intent routes pass the intent lock,
/// preimage routes the preimage lock; the two slots persist to different
/// files and never exclude each other. Returns the held guard plus the
/// verified sender on admission, an in-band-rejection marker for
/// authorization failures (each method re-emits it in its own wire
/// version), or a terminal D-Bus error for busy/closed/oversize. Early
/// exits reuse the fixed uncorrelated summaries.
enum IntentAdmission<'a> {
    Admitted {
        _guard: async_lock::MutexGuard<'a, ()>,
        sender: String,
    },
    Reject,
    Fail(PlannerError),
}

async fn admit_intent_call<'a>(
    store_lock: &'a Arc<async_lock::Mutex<()>>,
    request_len: usize,
    caller: Option<&str>,
    connection: &zbus::Connection,
) -> IntentAdmission<'a> {
    use crate::float_intent_store::emit_intent_diag;
    if request_len > INTENT_MAX_REQUEST_BYTES {
        let Some(_guard) = store_lock.try_lock() else {
            emit_intent_diag(plan_early_exit_summary(PlanEarlyExit::Busy));
            return IntentAdmission::Fail(PlannerError::Unavailable("planner is busy".to_owned()));
        };
        drop(_guard);
        emit_intent_diag(plan_early_exit_summary(PlanEarlyExit::Oversize));
        return IntentAdmission::Fail(PlannerError::Unavailable(
            "request exceeds size bound".to_owned(),
        ));
    }
    let Some(_guard) = store_lock.try_lock() else {
        emit_intent_diag(plan_early_exit_summary(PlanEarlyExit::Busy));
        return IntentAdmission::Fail(PlannerError::Unavailable("planner is busy".to_owned()));
    };
    if connection.is_closed() {
        drop(_guard);
        emit_intent_diag(plan_early_exit_summary(PlanEarlyExit::Closed));
        return IntentAdmission::Fail(PlannerError::Unavailable(
            "planner serving connection was lost".to_owned(),
        ));
    }
    let Some(caller) = caller else {
        drop(_guard);
        emit_intent_diag(plan_early_exit_summary(PlanEarlyExit::Unauthorized));
        return IntentAdmission::Reject;
    };
    if !verify_planner_caller(connection, caller).await {
        drop(_guard);
        emit_intent_diag(plan_early_exit_summary(PlanEarlyExit::Unauthorized));
        return IntentAdmission::Reject;
    }
    IntentAdmission::Admitted {
        _guard,
        sender: caller.to_owned(),
    }
}

/// Shared namespace-plus-sender authorization for both intent methods:
/// derives the namespace from the serving bus and checks the verified sender
/// against its live KWin owner. `Err` is the fixed in-band reason.
async fn authorize_intent_sender(
    connection: &zbus::Connection,
    sender: &str,
) -> Result<IntentNamespace, &'static str> {
    let Some(namespace) = resolve_intent_namespace(connection).await else {
        return Err("namespace-unavailable");
    };
    if !namespace.authorizes_sender(sender) {
        return Err("not-kwin-owner");
    }
    Ok(namespace)
}

#[zbus::interface(name = "com.omnitiler.Planner1")]
impl PlannerEndpoint {
    /// World discovery/bootstrap route. Authenticated same-UID caller that
    /// must also be the current KWin unique owner (single active adapter,
    /// resolved live per call through the intent namespace seam, never from
    /// the caller); alternating same-UID non-KWin senders are rejected
    /// before touching backend state, so they can neither read generations
    /// nor reset ordering. Returns the serving generation plus capabilities
    /// with `ready=false` and no applicable desired state. Malformed
    /// discovery requests and authorization failures return bounded in-band
    /// errors bound to the serving generation; only oversize/closed surface
    /// as D-Bus errors. Lock-free: the backend mutex serializes against
    /// world flights, and poison replacement mints a fresh generation
    /// rather than serving partial state. A new producer lifetime (KWin
    /// restart) re-handshakes onto a fresh generation and re-observes
    /// from rev 0; a service restart does the same and
    /// rejects stale reports until re-discovery.
    #[zbus(name = "DiscoverWorld")]
    async fn discover_world(
        &self,
        request: String,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(signal_emitter)] emitter: zbus::object_server::SignalEmitter<'_>,
    ) -> Result<String, PlannerError> {
        if request.len() > WORLD_SERVICE_MAX_REQUEST {
            emit_plan_early_exit(PlanEarlyExit::Oversize);
            return Err(PlannerError::Unavailable(
                "request exceeds size bound".to_owned(),
            ));
        }
        if emitter.connection().is_closed() {
            emit_plan_early_exit(PlanEarlyExit::Closed);
            return Err(PlannerError::Unavailable(
                "planner serving connection was lost".to_owned(),
            ));
        }
        let caller = header.sender().map(ToString::to_string);
        let Some(caller) = caller.as_deref() else {
            emit_plan_early_exit(PlanEarlyExit::Unauthorized);
            return Ok(self.world.setup_error_body("unauthorized", "unauthorized"));
        };
        if !verify_planner_caller(emitter.connection(), caller).await {
            emit_plan_early_exit(PlanEarlyExit::Unauthorized);
            return Ok(self.world.setup_error_body("unauthorized", "unauthorized"));
        }
        if let Err(reason) = authorize_intent_sender(emitter.connection(), caller).await {
            emit_plan_early_exit(PlanEarlyExit::Unauthorized);
            return Ok(self.world.setup_error_body(reason, reason));
        }
        let reply = match self.world.discover(&request) {
            Ok(reply) => reply,
            Err(crate::world_service::WorldServiceError::Oversized) => {
                return Err(PlannerError::Unavailable(
                    "request exceeds size bound".to_owned(),
                ));
            }
            Err(crate::world_service::WorldServiceError::ReplyOversize) => {
                return Err(PlannerError::Unavailable(
                    "reply exceeds size bound".to_owned(),
                ));
            }
            Err(crate::world_service::WorldServiceError::InvalidReply(_)) => {
                return Err(PlannerError::InvalidReply("reply-invalid".to_owned()));
            }
            Err(crate::world_service::WorldServiceError::Unavailable(message)) => {
                return Err(PlannerError::Unavailable(message));
            }
        };
        if reply.len() > WORLD_SERVICE_MAX_REPLY {
            return Err(PlannerError::Unavailable(
                "reply exceeds size bound".to_owned(),
            ));
        }
        eprintln!("{}", world_ingress_summary(&request));
        eprintln!("{}", world_egress_summary(&request, &reply));
        Ok(reply)
    }

    /// World capture/actuator route. Bounded non-queuing single-flight with
    /// same-UID verification plus the current-KWin-owner check (single live
    /// sender; see [`PlannerEndpoint::discover_world`]), connection-loss,
    /// and reply-size checks. A delayed reply or request from a superseded
    /// generation or a non-owner sender can never reset ordering: generation
    /// binding rejects before evaluation and the owner check rejects before
    /// any state access. Authorized calls evaluate one broker capture
    /// envelope against the sole broker: watermark binding, redelivery
    /// replay, broker-owned sequencing, and at most one drained command.
    /// Accepted/duplicate/consumed outcomes return the bound reply, core
    /// rejections return bounded in-band errors, and only oversize replies
    /// fail closed as `Unavailable`. One bounded ingress plus one bounded
    /// egress summary line each; diagnostics never echo payload bytes. An
    /// accepted capture best-effort emits `WorldWake`/`presentation-updated`.
    #[zbus(name = "DescribeWorld")]
    async fn describe_world(
        &self,
        request: String,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(signal_emitter)] emitter: zbus::object_server::SignalEmitter<'_>,
    ) -> Result<String, PlannerError> {
        use crate::world_service::WorldServiceError;
        if request.len() > WORLD_SERVICE_MAX_REQUEST {
            let Some(_guard) = self.world.try_acquire_guard() else {
                emit_plan_early_exit(PlanEarlyExit::Busy);
                return Err(PlannerError::Unavailable("planner is busy".to_owned()));
            };
            drop(_guard);
            emit_plan_early_exit(PlanEarlyExit::Oversize);
            return Err(PlannerError::Unavailable(
                "request exceeds size bound".to_owned(),
            ));
        }
        let Some(_guard) = self.world.try_acquire_guard() else {
            emit_plan_early_exit(PlanEarlyExit::Busy);
            return Err(PlannerError::Unavailable("planner is busy".to_owned()));
        };
        if emitter.connection().is_closed() {
            drop(_guard);
            emit_plan_early_exit(PlanEarlyExit::Closed);
            return Err(PlannerError::Unavailable(
                "planner serving connection was lost".to_owned(),
            ));
        }
        let caller = header.sender().map(ToString::to_string);
        let Some(caller) = caller.as_deref() else {
            drop(_guard);
            emit_plan_early_exit(PlanEarlyExit::Unauthorized);
            return Ok(self.world.error_body("unauthorized", "unauthorized"));
        };
        if !verify_planner_caller(emitter.connection(), caller).await {
            drop(_guard);
            emit_plan_early_exit(PlanEarlyExit::Unauthorized);
            return Ok(self.world.error_body("unauthorized", "unauthorized"));
        }
        if let Err(reason) = authorize_intent_sender(emitter.connection(), caller).await {
            drop(_guard);
            emit_plan_early_exit(PlanEarlyExit::Unauthorized);
            return Ok(self.world.error_body(reason, reason));
        }
        let reply = match self.world.evaluate_capture(&request) {
            Ok(reply) => reply,
            Err(WorldServiceError::Oversized) => {
                drop(_guard);
                emit_plan_early_exit(PlanEarlyExit::Oversize);
                return Err(PlannerError::Unavailable(
                    "request exceeds size bound".to_owned(),
                ));
            }
            Err(WorldServiceError::ReplyOversize) => {
                drop(_guard);
                eprintln!(
                    "{}",
                    world_egress_summary(
                        &request,
                        &self
                            .world
                            .error_body("reply-oversize", "reply exceeds size bound")
                    )
                );
                return Err(PlannerError::Unavailable(
                    "reply exceeds size bound".to_owned(),
                ));
            }
            Err(WorldServiceError::InvalidReply(rule)) => {
                drop(_guard);
                eprintln!("omnitiler:world-fault kind=reply-invalid rule={rule}");
                eprintln!(
                    "{}",
                    world_egress_summary(&request, &self.world.error_body("reply-invalid", rule))
                );
                return Err(PlannerError::InvalidReply("reply-invalid".to_owned()));
            }
            Err(WorldServiceError::Unavailable(message)) => {
                drop(_guard);
                return Err(PlannerError::Unavailable(message));
            }
        };
        if reply.len() > WORLD_SERVICE_MAX_REPLY {
            drop(_guard);
            return Err(PlannerError::Unavailable(
                "reply exceeds size bound".to_owned(),
            ));
        }
        drop(_guard);
        eprintln!("{}", world_ingress_summary(&request));
        eprintln!("{}", world_egress_summary(&request, &reply));
        emit_world_wake_if_ready(emitter.connection(), &reply, "presentation-updated").await;
        Ok(reply)
    }

    /// External command queue route. Same-UID only (independent
    /// query/command role): presenting clients file commands here without
    /// actuating anything themselves. The client namespace binds the
    /// authenticated sender. No KWin-owner gate, no capture-lock
    /// contention: short broker critical section only. The command waits for
    /// the next fresh actuator capture, which drains at most one queued
    /// command per call; duplicates at or below the per-sender per-client
    /// high-water never re-execute. Malformed requests and authorization
    /// failures return bounded in-band errors; only oversize/closed surface
    /// as D-Bus errors. A newly queued command best-effort emits
    /// `WorldWake`/`command-queued` so the actuator sends a fresh capture.
    #[zbus(name = "QueueWorldCommand")]
    async fn queue_world_command(
        &self,
        request: String,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(signal_emitter)] emitter: zbus::object_server::SignalEmitter<'_>,
    ) -> Result<String, PlannerError> {
        use crate::world_service::WorldServiceError;
        if request.len() > WORLD_SERVICE_MAX_REQUEST {
            emit_plan_early_exit(PlanEarlyExit::Oversize);
            return Err(PlannerError::Unavailable(
                "request exceeds size bound".to_owned(),
            ));
        }
        if emitter.connection().is_closed() {
            emit_plan_early_exit(PlanEarlyExit::Closed);
            return Err(PlannerError::Unavailable(
                "planner serving connection was lost".to_owned(),
            ));
        }
        let caller = header.sender().map(ToString::to_string);
        let Some(caller) = caller.as_deref() else {
            emit_plan_early_exit(PlanEarlyExit::Unauthorized);
            return Ok(self.world.error_body("unauthorized", "unauthorized"));
        };
        let in_flight = self.world.begin_in_flight_queue(caller);
        #[cfg(test)]
        self.queue_auth_calls
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if !verify_planner_caller(emitter.connection(), caller).await {
            drop(in_flight);
            emit_plan_early_exit(PlanEarlyExit::Unauthorized);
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
        let reply = match self.world.commit_in_flight_queue(in_flight, &request) {
            Ok(Some(reply)) => reply,
            Ok(None) => {
                emit_plan_early_exit(PlanEarlyExit::Unauthorized);
                let body = self.world.error_body("unauthorized", "unauthorized");
                #[cfg(test)]
                if let Some(tx) = test_result_tx {
                    let _ = tx.send(body.clone());
                }
                return Ok(body);
            }
            Err(WorldServiceError::Oversized) => {
                emit_plan_early_exit(PlanEarlyExit::Oversize);
                return Err(PlannerError::Unavailable(
                    "request exceeds size bound".to_owned(),
                ));
            }
            Err(WorldServiceError::ReplyOversize) => {
                return Err(PlannerError::Unavailable(
                    "reply exceeds size bound".to_owned(),
                ));
            }
            Err(WorldServiceError::InvalidReply(_)) => {
                return Err(PlannerError::InvalidReply("reply-invalid".to_owned()));
            }
            Err(WorldServiceError::Unavailable(message)) => {
                return Err(PlannerError::Unavailable(message));
            }
        };
        #[cfg(test)]
        if let Some(tx) = test_result_tx {
            let _ = tx.send(reply.clone());
        }
        if reply.len() > WORLD_SERVICE_MAX_REPLY {
            return Err(PlannerError::Unavailable(
                "reply exceeds size bound".to_owned(),
            ));
        }
        eprintln!("{}", world_ingress_summary(&request));
        eprintln!("{}", world_egress_summary(&request, &reply));
        if is_outcome(&reply, "queued") {
            emit_world_wake_if_ready(emitter.connection(), &reply, "command-queued").await;
        }
        Ok(reply)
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
        use crate::world_service::WorldServiceError;
        if request.len() > WORLD_SERVICE_MAX_REQUEST {
            emit_plan_early_exit(PlanEarlyExit::Oversize);
            return Err(PlannerError::Unavailable(
                "request exceeds size bound".to_owned(),
            ));
        }
        if emitter.connection().is_closed() {
            emit_plan_early_exit(PlanEarlyExit::Closed);
            return Err(PlannerError::Unavailable(
                "planner serving connection was lost".to_owned(),
            ));
        }
        let caller = header.sender().map(ToString::to_string);
        let Some(caller) = caller.as_deref() else {
            emit_plan_early_exit(PlanEarlyExit::Unauthorized);
            return Ok(self.world.error_body("unauthorized", "unauthorized"));
        };
        if !verify_planner_caller(emitter.connection(), caller).await {
            emit_plan_early_exit(PlanEarlyExit::Unauthorized);
            return Ok(self.world.error_body("unauthorized", "unauthorized"));
        }
        let reply = match self.world.take_result(caller, &request) {
            Ok(reply) => reply,
            Err(WorldServiceError::Oversized) => {
                emit_plan_early_exit(PlanEarlyExit::Oversize);
                return Err(PlannerError::Unavailable(
                    "request exceeds size bound".to_owned(),
                ));
            }
            Err(WorldServiceError::ReplyOversize) => {
                return Err(PlannerError::Unavailable(
                    "reply exceeds size bound".to_owned(),
                ));
            }
            Err(WorldServiceError::InvalidReply(_)) => {
                return Err(PlannerError::InvalidReply("reply-invalid".to_owned()));
            }
            Err(WorldServiceError::Unavailable(message)) => {
                return Err(PlannerError::Unavailable(message));
            }
        };
        if reply.len() > WORLD_SERVICE_MAX_REPLY {
            return Err(PlannerError::Unavailable(
                "reply exceeds size bound".to_owned(),
            ));
        }
        eprintln!("{}", world_ingress_summary(&request));
        eprintln!("{}", world_egress_summary(&request, &reply));
        Ok(reply)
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
        use crate::world_service::WorldServiceError;
        if request.len() > WORLD_SERVICE_MAX_REQUEST {
            emit_plan_early_exit(PlanEarlyExit::Oversize);
            return Err(PlannerError::Unavailable(
                "request exceeds size bound".to_owned(),
            ));
        }
        if emitter.connection().is_closed() {
            emit_plan_early_exit(PlanEarlyExit::Closed);
            return Err(PlannerError::Unavailable(
                "planner serving connection was lost".to_owned(),
            ));
        }
        let caller = header.sender().map(ToString::to_string);
        let Some(caller) = caller.as_deref() else {
            emit_plan_early_exit(PlanEarlyExit::Unauthorized);
            return Ok(self.world.error_body("unauthorized", "unauthorized"));
        };
        if !verify_planner_caller(emitter.connection(), caller).await {
            emit_plan_early_exit(PlanEarlyExit::Unauthorized);
            return Ok(self.world.error_body("unauthorized", "unauthorized"));
        }
        let reply = match self.world.read_presentation(&request) {
            Ok(reply) => reply,
            Err(WorldServiceError::Oversized) => {
                emit_plan_early_exit(PlanEarlyExit::Oversize);
                return Err(PlannerError::Unavailable(
                    "request exceeds size bound".to_owned(),
                ));
            }
            Err(WorldServiceError::ReplyOversize) => {
                return Err(PlannerError::Unavailable(
                    "reply exceeds size bound".to_owned(),
                ));
            }
            Err(WorldServiceError::InvalidReply(_)) => {
                return Err(PlannerError::InvalidReply("reply-invalid".to_owned()));
            }
            Err(WorldServiceError::Unavailable(message)) => {
                return Err(PlannerError::Unavailable(message));
            }
        };
        if reply.len() > WORLD_SERVICE_MAX_REPLY {
            return Err(PlannerError::Unavailable(
                "reply exceeds size bound".to_owned(),
            ));
        }
        eprintln!("{}", world_ingress_summary(&request));
        eprintln!("{}", world_egress_summary(&request, &reply));
        Ok(reply)
    }

    /// External wait route. Same authentication as the capture/discovery
    /// routes (same-UID plus the current live KWin owner as the single
    /// active adapter); the generation and producer lifetime additionally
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
        if request.len() > WORLD_SERVICE_MAX_REQUEST {
            emit_plan_early_exit(PlanEarlyExit::Oversize);
            return Err(PlannerError::Unavailable(
                "request exceeds size bound".to_owned(),
            ));
        }
        if emitter.connection().is_closed() {
            emit_plan_early_exit(PlanEarlyExit::Closed);
            return Err(PlannerError::Unavailable(
                "planner serving connection was lost".to_owned(),
            ));
        }
        let caller = header.sender().map(ToString::to_string);
        let Some(caller) = caller.as_deref() else {
            emit_plan_early_exit(PlanEarlyExit::Unauthorized);
            return Ok(self.world.error_body("unauthorized", "unauthorized"));
        };
        if !verify_planner_caller(emitter.connection(), caller).await {
            emit_plan_early_exit(PlanEarlyExit::Unauthorized);
            return Ok(self.world.error_body("unauthorized", "unauthorized"));
        }
        if let Err(reason) = authorize_intent_sender(emitter.connection(), caller).await {
            emit_plan_early_exit(PlanEarlyExit::Unauthorized);
            return Ok(self.world.error_body(reason, reason));
        }
        let (generation, lifetime, nonce, cursor) =
            match crate::world_broker::parse_wait_request(&request) {
                Ok(parsed) => parsed,
                Err((kind, message)) => return Ok(self.world.error_body(kind, message)),
            };
        let reply = self
            .world
            .wait_for_wake(lifetime, generation, nonce, cursor)
            .await;
        if reply.len() > WORLD_SERVICE_MAX_REPLY {
            return Err(PlannerError::Unavailable(
                "reply exceeds size bound".to_owned(),
            ));
        }
        eprintln!("{}", world_ingress_summary(&request));
        eprintln!("{}", world_egress_summary(&request, &reply));
        Ok(reply)
    }

    /// Opaque-intent read route. Authenticated same-UID caller that must also
    /// be the current KWin owner; the namespace is derived from the serving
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
            emit_intent_diag, intent_egress_summary, intent_rejection, parse_read_request,
            read_degraded_reply, read_ok_reply,
        };
        let caller = header.sender().map(ToString::to_string);
        let (guard, sender) = match admit_intent_call(
            &self.intent_lock,
            request.len(),
            caller.as_deref(),
            emitter.connection(),
        )
        .await
        {
            IntentAdmission::Admitted { _guard, sender } => (_guard, sender),
            IntentAdmission::Reject => return Ok(intent_rejection("-", "unauthorized")),
            IntentAdmission::Fail(error) => return Err(error),
        };
        // Emits the terminal summary after the intent lock releases, then
        // returns the in-band reply. Logging never changes the result.
        let finish = |guard: async_lock::MutexGuard<'_, ()>,
                      correlation: &str,
                      outcome: &str,
                      stored: Option<usize>,
                      returned: Option<usize>,
                      reason: Option<&str>,
                      reply: String| {
            drop(guard);
            emit_intent_diag(&intent_egress_summary(
                "read",
                correlation,
                outcome,
                stored,
                returned,
                reason,
            ));
            reply
        };
        let parsed = match parse_read_request(&request) {
            Ok(parsed) => parsed,
            Err(error) => {
                let reply = intent_rejection(&error.correlation, error.reason);
                return Ok(finish(
                    guard,
                    &error.correlation,
                    error.reason,
                    None,
                    None,
                    Some(error.reason),
                    reply,
                ));
            }
        };
        let namespace = match authorize_intent_sender(emitter.connection(), &sender).await {
            Ok(namespace) => namespace,
            Err("not-kwin-owner") => {
                let reply = intent_rejection(&parsed.correlation, "not-kwin-owner");
                return Ok(finish(
                    guard,
                    &parsed.correlation,
                    "rejected",
                    None,
                    None,
                    Some("not-kwin-owner"),
                    reply,
                ));
            }
            Err(reason) => {
                let reply = read_degraded_reply(&parsed.correlation, reason);
                return Ok(finish(
                    guard,
                    &parsed.correlation,
                    "degraded",
                    Some(0),
                    Some(0),
                    Some(reason),
                    reply,
                ));
            }
        };
        let Some(store) = &self.intent_store else {
            let reply = read_degraded_reply(&parsed.correlation, "namespace-unavailable");
            return Ok(finish(
                guard,
                &parsed.correlation,
                "degraded",
                Some(0),
                Some(0),
                Some("namespace-unavailable"),
                reply,
            ));
        };
        let read = store.read_membership(&namespace);
        let (outcome, stored, returned, reason, reply) = match read.degraded {
            None => (
                "ok",
                read.stored,
                read.records.len(),
                None,
                read_ok_reply(&parsed.correlation, &read.records, read.stored),
            ),
            Some(reason) => (
                "degraded",
                0,
                0,
                Some(reason),
                read_degraded_reply(&parsed.correlation, reason),
            ),
        };
        if reply.len() > INTENT_MAX_REPLY_BYTES {
            drop(guard);
            return Err(PlannerError::Unavailable(
                "reply exceeds size bound".to_owned(),
            ));
        }
        Ok(finish(
            guard,
            &parsed.correlation,
            outcome,
            Some(stored),
            Some(returned),
            reason,
            reply,
        ))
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
            emit_intent_diag, intent_egress_summary, intent_rejection, parse_write_request,
            write_failed_reply, write_stored_reply,
        };
        let caller = header.sender().map(ToString::to_string);
        let (guard, sender) = match admit_intent_call(
            &self.intent_lock,
            request.len(),
            caller.as_deref(),
            emitter.connection(),
        )
        .await
        {
            IntentAdmission::Admitted { _guard, sender } => (_guard, sender),
            IntentAdmission::Reject => return Ok(intent_rejection("-", "unauthorized")),
            IntentAdmission::Fail(error) => return Err(error),
        };
        // Emits the terminal summary after the intent lock releases, then
        // returns the in-band reply. Logging never changes the result.
        let finish = |guard: async_lock::MutexGuard<'_, ()>,
                      correlation: &str,
                      outcome: &str,
                      stored: Option<usize>,
                      reason: Option<&str>,
                      reply: String| {
            drop(guard);
            emit_intent_diag(&intent_egress_summary(
                "write",
                correlation,
                outcome,
                stored,
                None,
                reason,
            ));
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
                return Ok(finish(
                    guard,
                    &error.correlation,
                    "rejected",
                    None,
                    Some(error.reason),
                    reply,
                ));
            }
        };
        let namespace = match authorize_intent_sender(emitter.connection(), &sender).await {
            Ok(namespace) => namespace,
            Err("not-kwin-owner") => {
                let reply = intent_rejection(&parsed.correlation, "not-kwin-owner");
                return Ok(finish(
                    guard,
                    &parsed.correlation,
                    "rejected",
                    None,
                    Some("not-kwin-owner"),
                    reply,
                ));
            }
            Err(reason) => {
                let reply = write_failed_reply(&parsed.correlation, "unavailable", reason);
                return Ok(finish(
                    guard,
                    &parsed.correlation,
                    "unavailable",
                    None,
                    Some(reason),
                    reply,
                ));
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
            return Err(PlannerError::Unavailable(
                "reply exceeds size bound".to_owned(),
            ));
        }
        Ok(finish(
            guard,
            &parsed.correlation,
            outcome,
            stored,
            reason,
            reply,
        ))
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
        use crate::float_intent_store::{emit_intent_diag, intent_egress_summary};
        use crate::native_preimage_store::{
            parse_read_preimage_request, preimage_degraded_reply, preimage_ok_reply,
            preimage_rejection,
        };
        let caller = header.sender().map(ToString::to_string);
        let (guard, sender) = match admit_intent_call(
            &self.preimage_lock,
            request.len(),
            caller.as_deref(),
            emitter.connection(),
        )
        .await
        {
            IntentAdmission::Admitted { _guard, sender } => (_guard, sender),
            IntentAdmission::Reject => return Ok(preimage_rejection("-", "unauthorized")),
            IntentAdmission::Fail(error) => return Err(error),
        };
        // Emits the terminal summary after the intent lock releases, then
        // returns the in-band reply. Logging never changes the result.
        let finish = |guard: async_lock::MutexGuard<'_, ()>,
                      correlation: &str,
                      outcome: &str,
                      stored: Option<usize>,
                      returned: Option<usize>,
                      reason: Option<&str>,
                      reply: String| {
            drop(guard);
            emit_intent_diag(&intent_egress_summary(
                "preimage-read",
                correlation,
                outcome,
                stored,
                returned,
                reason,
            ));
            reply
        };
        let parsed = match parse_read_preimage_request(&request) {
            Ok(parsed) => parsed,
            Err(error) => {
                let reply = preimage_rejection(&error.correlation, error.reason);
                return Ok(finish(
                    guard,
                    &error.correlation,
                    error.reason,
                    None,
                    None,
                    Some(error.reason),
                    reply,
                ));
            }
        };
        let namespace = match authorize_intent_sender(emitter.connection(), &sender).await {
            Ok(namespace) => namespace,
            Err("not-kwin-owner") => {
                let reply = preimage_rejection(&parsed.correlation, "not-kwin-owner");
                return Ok(finish(
                    guard,
                    &parsed.correlation,
                    "rejected",
                    None,
                    None,
                    Some("not-kwin-owner"),
                    reply,
                ));
            }
            Err(reason) => {
                let reply = preimage_degraded_reply(&parsed.correlation, reason);
                return Ok(finish(
                    guard,
                    &parsed.correlation,
                    "degraded",
                    Some(0),
                    Some(0),
                    Some(reason),
                    reply,
                ));
            }
        };
        let Some(store) = &self.preimage_store else {
            let reply = preimage_degraded_reply(&parsed.correlation, "namespace-unavailable");
            return Ok(finish(
                guard,
                &parsed.correlation,
                "degraded",
                Some(0),
                Some(0),
                Some("namespace-unavailable"),
                reply,
            ));
        };
        let read = store.read_preimages(&namespace);
        let (outcome, stored, returned, reason, reply) = match read.degraded {
            None => (
                "ok",
                read.stored,
                read.records.len(),
                None,
                preimage_ok_reply(&parsed.correlation, &read.records, read.stored),
            ),
            Some(reason) => (
                "degraded",
                0,
                0,
                Some(reason),
                preimage_degraded_reply(&parsed.correlation, reason),
            ),
        };
        if reply.len() > INTENT_MAX_REPLY_BYTES {
            drop(guard);
            return Err(PlannerError::Unavailable(
                "reply exceeds size bound".to_owned(),
            ));
        }
        Ok(finish(
            guard,
            &parsed.correlation,
            outcome,
            Some(stored),
            Some(returned),
            reason,
            reply,
        ))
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
        use crate::float_intent_store::{emit_intent_diag, intent_egress_summary};
        use crate::native_preimage_store::{
            parse_write_preimage_request, preimage_failed_reply, preimage_rejection,
            preimage_stored_reply,
        };
        let caller = header.sender().map(ToString::to_string);
        let (guard, sender) = match admit_intent_call(
            &self.preimage_lock,
            request.len(),
            caller.as_deref(),
            emitter.connection(),
        )
        .await
        {
            IntentAdmission::Admitted { _guard, sender } => (_guard, sender),
            IntentAdmission::Reject => return Ok(preimage_rejection("-", "unauthorized")),
            IntentAdmission::Fail(error) => return Err(error),
        };
        // Emits the terminal summary after the intent lock releases, then
        // returns the in-band reply. Logging never changes the result.
        let finish = |guard: async_lock::MutexGuard<'_, ()>,
                      correlation: &str,
                      outcome: &str,
                      stored: Option<usize>,
                      reason: Option<&str>,
                      reply: String| {
            drop(guard);
            emit_intent_diag(&intent_egress_summary(
                "preimage-write",
                correlation,
                outcome,
                stored,
                None,
                reason,
            ));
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
                return Ok(finish(
                    guard,
                    &error.correlation,
                    "rejected",
                    None,
                    Some(error.reason),
                    reply,
                ));
            }
        };
        let namespace = match authorize_intent_sender(emitter.connection(), &sender).await {
            Ok(namespace) => namespace,
            Err("not-kwin-owner") => {
                let reply = preimage_rejection(&parsed.correlation, "not-kwin-owner");
                return Ok(finish(
                    guard,
                    &parsed.correlation,
                    "rejected",
                    None,
                    Some("not-kwin-owner"),
                    reply,
                ));
            }
            Err(reason) => {
                let reply = preimage_failed_reply(&parsed.correlation, "unavailable", reason);
                return Ok(finish(
                    guard,
                    &parsed.correlation,
                    "unavailable",
                    None,
                    Some(reason),
                    reply,
                ));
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
            return Err(PlannerError::Unavailable(
                "reply exceeds size bound".to_owned(),
            ));
        }
        Ok(finish(
            guard,
            &parsed.correlation,
            outcome,
            stored,
            reason,
            reply,
        ))
    }
}

fn serving_connection_lost_error() -> zbus::Error {
    zbus::Error::Failure("planner serving connection was lost".to_owned())
}

fn owner_signal_malformed_line() -> &'static str {
    "omnitiler:route-diag component=planner stage=owner event=signal outcome=malformed-signal"
}

fn owner_signal_args_invalid_line() -> &'static str {
    "omnitiler:route-diag component=planner stage=owner event=signal outcome=invalid-args"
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
) -> zbus::Result<OwnerSignalDecision> {
    decide_owner_signal_with_world(message, registered_unique, our_unique, None)
}

fn decide_owner_signal_with_world(
    message: zbus::message::Message,
    registered_unique: &mut Option<String>,
    our_unique: Option<&str>,
    world: Option<&WorldService>,
) -> zbus::Result<OwnerSignalDecision> {
    if !message
        .header()
        .sender()
        .is_some_and(|sender| sender == "org.freedesktop.DBus")
    {
        return Ok(OwnerSignalDecision::SkippedMalformed);
    }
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
    handle_name_owner_changed(registered_unique, &name, new_owner.clone(), our_unique)?;
    if name.starts_with(':')
        && old_owner.as_deref() == Some(name.as_str())
        && new_owner.is_none()
        && let Some(world) = world
    {
        world.retire_bus_sender(&name);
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

fn owner_changes_match_rule() -> zbus::Result<MatchRule<'static>> {
    Ok(MatchRule::builder()
        .msg_type(Type::Signal)
        .sender("org.freedesktop.DBus")?
        .interface("org.freedesktop.DBus")?
        .member("NameOwnerChanged")?
        .build())
}

fn monitor_owner_changes(monitor: &Connection) -> zbus::Result<MessageIterator> {
    MessageIterator::for_match_rule(owner_changes_match_rule()?, monitor, Some(16))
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
) -> zbus::Result<()> {
    if name != SERVICE {
        return Ok(());
    }
    if planner_name_lost(name, new_owner.as_deref(), our_unique) {
        *registered_unique = None;
        return Err(zbus::Error::Failure(
            "planner service name ownership was lost".to_owned(),
        ));
    }
    *registered_unique = new_owner;
    Ok(())
}

/// Retained manually invoked planner service. Acquires the planner name
/// without queueing and serves the world plus the narrow
/// session-scoped opaque intent and native preimage routes until the serving
/// connection or the planner name is lost. No tray coupling; the opaque-intent
/// and native-preimage stores are the sole persistence exceptions.
pub fn run() -> zbus::Result<()> {
    serve(PlannerEndpoint::new())
}

fn run_owner_monitor(
    connection: &Connection,
    monitor: &Connection,
    owner_changes: MessageIterator,
    world: &WorldService,
    our_unique: Option<&str>,
) -> zbus::Result<()> {
    let mut registered_unique = our_unique.map(ToOwned::to_owned);
    for message in owner_changes {
        if connection.is_closed() {
            return Err(serving_connection_lost_error());
        }
        if monitor.is_closed() {
            return Err(owner_monitor_ended_error());
        }
        let message = message?;
        match decide_owner_signal_with_world(
            message,
            &mut registered_unique,
            our_unique,
            Some(world),
        )? {
            OwnerSignalDecision::SkippedMalformed => {
                let _ = writeln!(std::io::stderr(), "{}", owner_signal_malformed_line());
                continue;
            }
            OwnerSignalDecision::SkippedInvalidArgs => {
                let _ = writeln!(std::io::stderr(), "{}", owner_signal_args_invalid_line());
                continue;
            }
            OwnerSignalDecision::Handled => {}
        };
    }
    Err(owner_monitor_ended_error())
}

fn serve(endpoint: PlannerEndpoint) -> zbus::Result<()> {
    // Arm the authenticated NameOwnerChanged monitor before publishing the
    // object or acquiring the planner name so no QueueWorldCommand issuer
    // can disconnect unobserved.
    let monitor = Connection::session()?;
    let owner_changes = monitor_owner_changes(&monitor)?;

    let connection = Connection::session()?;
    let world = endpoint.world.clone();
    connection.object_server().at(OBJECT, endpoint)?;
    request_planner_name(&connection)?;
    let our_unique = connection.unique_name().map(|name| name.to_string());

    run_owner_monitor(
        &connection,
        &monitor,
        owner_changes,
        &world,
        our_unique.as_deref(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let rule = owner_changes_match_rule().unwrap().to_string();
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
        assert!(!planner_name_lost(KWIN_SERVICE, None, Some(":1.7")));
    }

    #[test]
    fn planner_name_change_handler_exits_on_loss() {
        let mut registered = Some(":1.7".to_owned());
        let result = handle_name_owner_changed(&mut registered, SERVICE, None, Some(":1.7"));
        assert!(result.is_err());
        assert_eq!(registered, None);

        let mut registered = Some(":1.7".to_owned());
        let result = handle_name_owner_changed(&mut registered, KWIN_SERVICE, None, Some(":1.7"));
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

    /// Throwaway private bus for hermetic intent tests. Private unix socket,
    /// no host session bus contact, no KWin, no mutation outside the temp
    /// dirs. Skips (returns `None`) when `dbus-daemon` cannot run here.
    struct PrivateBus {
        child: std::process::Child,
        socket_dir: std::path::PathBuf,
        address: String,
    }

    impl PrivateBus {
        fn start() -> Option<Self> {
            let socket_dir = std::env::temp_dir().join(format!(
                "omnitiler-test-intent-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|elapsed| elapsed.as_nanos())
                    .unwrap_or_default()
            ));
            std::fs::create_dir_all(&socket_dir).ok()?;
            let address = format!("unix:path={}", socket_dir.join("bus.sock").display());
            let child = std::process::Command::new("dbus-daemon")
                .arg("--session")
                .arg(format!("--address={address}"))
                .arg("--nofork")
                .arg("--nopidfile")
                .arg("--nosyslog")
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .ok()?;
            Some(Self {
                child,
                socket_dir,
                address,
            })
        }

        /// Connects to the private bus, waiting briefly for daemon startup.
        /// Returns `None` (skip) when the daemon never listens.
        fn session(&self) -> Option<Connection> {
            let start = std::time::Instant::now();
            loop {
                match zbus::blocking::connection::Builder::address(self.address.as_str())
                    .and_then(|builder| builder.build())
                {
                    Ok(connection) => return Some(connection),
                    Err(_) if start.elapsed() < std::time::Duration::from_secs(3) => {
                        std::thread::sleep(std::time::Duration::from_millis(25));
                    }
                    Err(_) => return None,
                }
            }
        }
    }

    impl Drop for PrivateBus {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
            let _ = std::fs::remove_dir_all(&self.socket_dir);
        }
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
        let Some(bus) = PrivateBus::start() else {
            eprintln!("SKIP: dbus-daemon unavailable for hermetic intent test");
            return;
        };
        let Some(server) = bus.session() else {
            eprintln!("SKIP: private bus daemon never listened");
            return;
        };
        let root = match fresh_intent_root() {
            Ok(root) => root,
            Err(err) => {
                eprintln!("SKIP: temp dir unavailable for hermetic intent test: {err}");
                return;
            }
        };
        serve_intent_endpoint(&server, PlannerEndpoint::with_intent_root(root.clone()));
        let Some(client) = bus.session() else {
            eprintln!("SKIP: private bus daemon dropped the second connection");
            return;
        };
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
        let Some(bus) = PrivateBus::start() else {
            eprintln!("SKIP: dbus-daemon unavailable for hermetic intent test");
            return;
        };
        let Some(server) = bus.session() else {
            eprintln!("SKIP: private bus daemon never listened");
            return;
        };
        let root = match fresh_intent_root() {
            Ok(root) => root,
            Err(err) => {
                eprintln!("SKIP: temp dir unavailable for hermetic intent test: {err}");
                return;
            }
        };
        serve_intent_endpoint(&server, PlannerEndpoint::with_intent_root(root.clone()));
        let Some(client) = bus.session() else {
            eprintln!("SKIP: private bus daemon dropped the second connection");
            return;
        };
        // The caller becomes the current KWin owner on the private bus, so
        // its sender unique name authorizes the intent calls.
        client
            .request_name(KWIN_SERVICE)
            .expect("claim KWin name on private bus");
        let proxy = intent_proxy(&client);
        // A stale peer that is not the KWin owner is rejected in-band.
        let Some(outsider) = bus.session() else {
            eprintln!("SKIP: private bus daemon dropped the third connection");
            return;
        };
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
    fn private_bus_old_v1_file_degrades_and_next_write_replaces() {
        use crate::float_intent_store::READ_METHOD as READ;
        use crate::float_intent_store::WRITE_METHOD as WRITE;
        let Some(bus) = PrivateBus::start() else {
            eprintln!("SKIP: dbus-daemon unavailable for hermetic intent test");
            return;
        };
        let Some(server) = bus.session() else {
            eprintln!("SKIP: private bus daemon never listened");
            return;
        };
        let root = match fresh_intent_root() {
            Ok(root) => root,
            Err(err) => {
                eprintln!("SKIP: temp dir unavailable for hermetic intent test: {err}");
                return;
            }
        };
        serve_intent_endpoint(&server, PlannerEndpoint::with_intent_root(root.clone()));
        let Some(client) = bus.session() else {
            eprintln!("SKIP: private bus daemon dropped the second connection");
            return;
        };
        client
            .request_name(KWIN_SERVICE)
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
        let Some(bus) = PrivateBus::start() else {
            eprintln!("SKIP: dbus-daemon unavailable for hermetic intent test");
            return;
        };
        let Some(server) = bus.session() else {
            eprintln!("SKIP: private bus daemon never listened");
            return;
        };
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
        let Some(client) = bus.session() else {
            eprintln!("SKIP: private bus daemon dropped the second connection");
            return;
        };
        client
            .request_name(KWIN_SERVICE)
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
        let Some(bus) = PrivateBus::start() else {
            panic!("dbus-daemon unavailable for hermetic cross-store test");
        };
        let Some(server) = bus.session() else {
            panic!("private bus daemon never listened");
        };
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
        let Some(client) = bus.session() else {
            panic!("private bus daemon dropped the second connection");
        };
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
            .request_name(KWIN_SERVICE)
            .expect("request KWin name on private bus");
        let proxy = zbus::blocking::fdo::DBusProxy::new(connection).expect("bus proxy");
        let service: zbus::names::BusName<'_> = KWIN_SERVICE.try_into().expect("service name");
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
        let Some(bus) = PrivateBus::start() else {
            panic!("dbus-daemon unavailable for hermetic preimage test");
        };
        let Some(server) = bus.session() else {
            panic!("private bus daemon never listened");
        };
        let root = fresh_intent_root()
            .unwrap_or_else(|err| panic!("temp dir unavailable for hermetic preimage test: {err}"));
        serve_intent_endpoint(&server, PlannerEndpoint::with_intent_root(root.clone()));
        let Some(client) = bus.session() else {
            panic!("private bus daemon dropped the second connection");
        };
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
        let Some(bus) = PrivateBus::start() else {
            panic!("dbus-daemon unavailable for hermetic preimage test");
        };
        let Some(server) = bus.session() else {
            panic!("private bus daemon never listened");
        };
        let root = fresh_intent_root()
            .unwrap_or_else(|err| panic!("temp dir unavailable for hermetic preimage test: {err}"));
        serve_intent_endpoint(&server, PlannerEndpoint::with_intent_root(root.clone()));
        let Some(client) = bus.session() else {
            panic!("private bus daemon dropped the second connection");
        };
        // The caller becomes the current KWin owner on the private bus, so
        // its sender unique name authorizes the preimage calls.
        claim_kwin_name(&client);
        let proxy = intent_proxy(&client);
        // A stale peer that is not the KWin owner is rejected in-band on
        // both routes (same-UID alone never authorizes).
        let Some(outsider) = bus.session() else {
            panic!("private bus daemon dropped the third connection");
        };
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
        let Some(bus) = PrivateBus::start() else {
            panic!("dbus-daemon unavailable for hermetic preimage test");
        };
        let Some(server) = bus.session() else {
            panic!("private bus daemon never listened");
        };
        let root = fresh_intent_root()
            .unwrap_or_else(|err| panic!("temp dir unavailable for hermetic preimage test: {err}"));
        serve_intent_endpoint(&server, PlannerEndpoint::with_intent_root(root.clone()));
        let Some(first) = bus.session() else {
            panic!("private bus daemon dropped the second connection");
        };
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
        let Some(second) = bus.session() else {
            panic!("private bus daemon dropped the replacement connection");
        };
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
        let Some(bus) = PrivateBus::start() else {
            panic!("dbus-daemon unavailable for hermetic preimage test");
        };
        let Some(server) = bus.session() else {
            panic!("private bus daemon never listened");
        };
        let root = fresh_intent_root()
            .unwrap_or_else(|err| panic!("temp dir unavailable for hermetic preimage test: {err}"));
        serve_intent_endpoint(&server, PlannerEndpoint::with_intent_root(root.clone()));
        let Some(client) = bus.session() else {
            panic!("private bus daemon dropped the second connection");
        };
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
        let Some(bus) = PrivateBus::start() else {
            eprintln!("SKIP: dbus-daemon unavailable for hermetic world test");
            return;
        };
        let Some(server) = bus.session() else {
            eprintln!("SKIP: private bus daemon never listened");
            return;
        };
        serve_intent_endpoint(&server, PlannerEndpoint::new());
        let Some(owner) = bus.session() else {
            eprintln!("SKIP: private bus daemon dropped the second connection");
            return;
        };
        // The actuator holds the live KWin name; the outsider shares only
        // the UID.
        owner
            .request_name(KWIN_SERVICE)
            .expect("claim KWin name on private bus");
        let Some(outsider) = bus.session() else {
            eprintln!("SKIP: private bus daemon dropped the third connection");
            return;
        };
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
        let Some(bus) = PrivateBus::start() else {
            eprintln!("SKIP: dbus-daemon unavailable for hermetic wait test");
            return;
        };
        let Some(server) = bus.session() else {
            eprintln!("SKIP: private bus daemon never listened");
            return;
        };
        serve_intent_endpoint(&server, PlannerEndpoint::new());
        let Some(owner) = bus.session() else {
            eprintln!("SKIP: private bus daemon dropped the second connection");
            return;
        };
        owner
            .request_name(KWIN_SERVICE)
            .expect("claim KWin name on private bus");
        let Some(outsider) = bus.session() else {
            eprintln!("SKIP: private bus daemon dropped the third connection");
            return;
        };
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
    fn plan_early_exit_summaries_are_fixed_and_uncorrelated() {
        let lines = [
            super::plan_early_exit_summary(super::PlanEarlyExit::Busy),
            super::plan_early_exit_summary(super::PlanEarlyExit::Closed),
            super::plan_early_exit_summary(super::PlanEarlyExit::Oversize),
            super::plan_early_exit_summary(super::PlanEarlyExit::Unauthorized),
        ];
        assert_eq!(
            lines,
            [
                "omnitiler:plan-summary direction=egress op=unknown correlation=- outcome=unavailable kind=busy base_revision=- detail=early-exit",
                "omnitiler:plan-summary direction=egress op=unknown correlation=- outcome=unavailable kind=connection-closed base_revision=- detail=early-exit",
                "omnitiler:plan-summary direction=egress op=unknown correlation=- outcome=unavailable kind=request-oversize base_revision=- detail=early-exit",
                "omnitiler:plan-summary direction=egress op=unknown correlation=- outcome=rejected kind=unauthorized base_revision=- detail=early-exit",
            ]
        );
        for line in lines {
            assert!(line.contains("correlation=-"), "{line}");
            assert!(!line.contains("owner"), "{line}");
            assert!(!line.contains("payload"), "{line}");
        }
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
        let decision =
            super::decide_owner_signal(malformed_owner_message(), &mut registered, Some(our))
                .expect("malformed signal never fails");
        assert_eq!(decision, super::OwnerSignalDecision::SkippedMalformed);
        assert_eq!(registered, Some(our.to_owned()), "skip preserves owner pin");
        let line = super::owner_signal_malformed_line();
        assert!(line.contains("outcome=malformed-signal"), "{line}");
        assert!(line.contains("component=planner"), "{line}");
        assert!(!line.contains(":1."), "{line}");
        assert!(!line.contains('\n'), "{line}");

        let decision = super::decide_owner_signal(
            owner_signal_message(KWIN_SERVICE, "", ":1.9"),
            &mut registered,
            Some(our),
        )
        .expect("unrelated valid signal never fails");
        assert_eq!(decision, super::OwnerSignalDecision::Handled);
        assert_eq!(
            registered,
            Some(our.to_owned()),
            "unrelated signal keeps pin"
        );
    }

    #[test]
    fn invalid_owner_args_skip_and_later_valid_signal_applies() {
        let our = ":1.7";
        let mut registered = Some(our.to_owned());
        let decision =
            super::decide_owner_signal(invalid_owner_args_message(), &mut registered, Some(our))
                .expect("invalid args never fail");
        assert_eq!(decision, super::OwnerSignalDecision::SkippedInvalidArgs);
        assert_eq!(registered, Some(our.to_owned()), "skip preserves owner pin");
        let line = super::owner_signal_args_invalid_line();
        assert!(line.contains("outcome=invalid-args"), "{line}");
        assert!(line.contains("component=planner"), "{line}");
        assert!(!line.contains(":1."), "{line}");
        assert!(!line.contains('\n'), "{line}");

        let decision = super::decide_owner_signal(
            owner_signal_message(SERVICE, our, our),
            &mut registered,
            Some(our),
        )
        .expect("later valid signal never fails");
        assert_eq!(decision, super::OwnerSignalDecision::Handled);
        assert_eq!(registered, Some(our.to_owned()));

        let loss = super::decide_owner_signal(
            owner_signal_message(SERVICE, our, ""),
            &mut registered,
            Some(our),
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

    fn serve_world_with_owner_monitor(
        bus: &PrivateBus,
        endpoint: PlannerEndpoint,
    ) -> (Connection, std::thread::JoinHandle<()>) {
        let monitor = bus.session().expect("private bus monitor connection");
        let owner_changes = super::monitor_owner_changes(&monitor).expect("arm owner monitor");
        let server = bus.session().expect("private bus server connection");
        let world = endpoint.world.clone();
        server
            .object_server()
            .at(OBJECT, endpoint)
            .expect("register planner object");
        super::request_planner_name(&server).expect("request planner name");
        let our_unique = server.unique_name().map(|n| n.to_string());
        let server_handle = server.clone();
        let handle = std::thread::spawn(move || {
            let _ = super::run_owner_monitor(
                &server_handle,
                &monitor,
                owner_changes,
                &world,
                our_unique.as_deref(),
            );
        });
        (server, handle)
    }

    #[test]
    fn private_bus_issuer_loss_retires_namespace_preserves_fifo_and_closes_auth_race() {
        use crate::world_broker::{MAX_COMMAND_CLIENTS, MAX_SETTLED_RESULTS};
        use crate::world_service::{QUEUE_METHOD, TAKE_METHOD, WORLD_METHOD};

        let bus = PrivateBus::start().expect("private dbus-daemon required (must not skip)");
        let endpoint = PlannerEndpoint::without_intent_store();
        let world = endpoint.world.clone();
        let auth_gate_slot = endpoint.queue_auth_gate.clone();
        let auth_calls_counter = endpoint.queue_auth_calls.clone();
        let (server, monitor_thread) = serve_world_with_owner_monitor(&bus, endpoint);

        let actuator = bus.session().expect("actuator connection");
        actuator
            .request_name(KWIN_SERVICE)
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
        let s_live = bus.session().expect("s_live connection");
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
        let s_filler = bus.session().expect("s_filler connection");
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

        let s_other = bus.session().expect("s_other connection");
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

        let s_victim = bus.session().expect("s_victim connection");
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

        let s_fresh = bus.session().expect("s_fresh connection");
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
        let s_unrelated = bus.session().expect("s_unrelated connection");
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
        let s_race = bus.session().expect("s_race connection");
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
        let bus = PrivateBus::start().expect("dbus-daemon required for B6 proof");
        let server = bus.session().expect("server bus connection");
        serve_intent_endpoint(&server, PlannerEndpoint::new());
        let owner = bus.session().expect("owner bus connection");
        owner
            .request_name(KWIN_SERVICE)
            .expect("claim KWin name on private bus");
        let outsider = bus.session().expect("outsider bus connection");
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
}
