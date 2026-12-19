//! Serving connection publication, ordered name-owner observation, and the
//! service lifetime.

use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;

use tiler_log::panic_hook::{PanicRole, set_current_thread_role};
use zbus::blocking::{Connection, MessageIterator};
use zbus::fdo::NameOwnerChanged;
use zbus::fdo::{RequestNameFlags, RequestNameReply};

use crate::broker_log::{BrokerFault, BrokerLog, BrokerSession};
use crate::host::ServiceSelection;
use crate::serving_auth::ServingAuth;
use crate::world_service::WorldService;

use super::capture_pause::CapturePause;
use super::{OBJECT, PlannerEndpoint, SERVICE};

pub(super) fn serving_connection_lost_error() -> zbus::Error {
    zbus::Error::Failure("planner serving connection was lost".to_owned())
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum OwnerSignalDecision {
    SkippedMalformed,
    SkippedInvalidArgs,
    Handled,
}

#[cfg(test)]
pub(super) fn decide_owner_signal(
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
    capture: Option<(&CapturePause, &zbus::Connection)>,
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
        // The owner change is recorded before any teardown takes the
        // backend lock, so a commit revalidating its receipt under
        // that lock either lands strictly before this note (and is
        // then dropped by the rotation below) or observes the change
        // and refuses. No lock is held across the two steps.
        auth.note_selected_owner_change(position, new_owner.as_deref());
        if selected_owner_lost_or_replaced(old_owner.as_deref(), new_owner.as_deref())
            && let Some(world) = world
        {
            // GNOME-only inside the world service (KDE keeps its
            // transition semantics); a bound session rotates and
            // displaced waiters complete, an unbound world is
            // untouched. Settings capture-pause leases and the
            // intent/preimage stores are independent and untouched.
            world.drop_selected_owner_session();
        }
    }
    if name.starts_with(':') && old_owner.as_deref() == Some(name.as_str()) && new_owner.is_none() {
        // The disconnect is recorded in the auth cache first: a
        // capture-pause `Begin` racing this signal either observes
        // the record under its emission lock and refuses to bind a
        // dead sender, or bound the lease first and is released by
        // the capture hook below, still in drainer receive order.
        if let Some(auth) = auth {
            auth.note_sender_disconnect(&name);
        }
        if let Some(world) = world {
            world.retire_bus_sender(&name);
        }
        if let Some((capture, connection)) = capture {
            capture.release_on_disconnect(&name, connection);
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

pub(super) fn owner_monitor_ended_error() -> zbus::Error {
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

/// Selected trusted-owner loss or replacement: a previously owned
/// name whose owner changed to nobody or to a different unique name.
/// Initial acquisition (`None -> Some`) and a same-owner signal are
/// not losses. Even same-sender reacquisition later is a fresh
/// acquisition following this loss, never a continuation.
fn selected_owner_lost_or_replaced(old_owner: Option<&str>, new_owner: Option<&str>) -> bool {
    old_owner.is_some() && old_owner != new_owner
}

/// Pure name-loss decision: terminal when our planner name loses its owner.
pub(super) fn planner_name_lost(
    name: &str,
    new_owner: Option<&str>,
    our_unique: Option<&str>,
) -> bool {
    if name != SERVICE {
        return false;
    }
    match (new_owner, our_unique) {
        (Some(next), Some(ours)) => next != ours,
        (None, _) => true,
        (_, None) => new_owner.is_none(),
    }
}

pub(super) fn handle_name_owner_changed(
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
pub(super) struct ServingObserver {
    thread: std::thread::JoinHandle<zbus::Result<()>>,
    auth: Arc<ServingAuth>,
    connection: Connection,
    log: BrokerLog,
}

impl ServingObserver {
    /// Wait for the steady-state drainer to finish. The service has already
    /// terminated on connection or planner-name loss; terminal causes are
    /// recorded by the drainer itself.
    pub(super) fn finish(self) -> zbus::Result<()> {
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
    pub(super) fn join(self) -> std::thread::Result<()> {
        self.thread.join().map(|_| ())
    }

    /// Startup failed: close the terminal barrier, close the serving
    /// connection so the blocking iterator wakes, and join the one drainer.
    /// No thread or match registration survives the failed publish.
    pub(super) fn shutdown(self) {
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
pub(super) fn publish_serving_endpoint(
    connection: &Connection,
    endpoint: PlannerEndpoint,
) -> zbus::Result<(Arc<ServingAuth>, ServingObserver)> {
    publish_serving_endpoint_inner(connection, endpoint, None, None)
}

/// Publication core. `startup_gate` and `drainer_exited` are test seams:
/// production passes `None`; the private-bus tests use them to hold startup
/// open for a bounded-signal flood and to prove the drainer was joined after a
/// startup failure. They never change serving behavior.
pub(super) fn publish_serving_endpoint_inner(
    connection: &Connection,
    endpoint: PlannerEndpoint,
    startup_gate: Option<Box<dyn FnOnce() + Send>>,
    drainer_exited: Option<Arc<std::sync::atomic::AtomicBool>>,
) -> zbus::Result<(Arc<ServingAuth>, ServingObserver)> {
    let trusted_name = endpoint.world.host().trusted_owner_name();
    let (auth, messages) = crate::serving_auth::arm(connection, trusted_name)?;
    let observer = spawn_serving_observer(
        connection,
        messages,
        &endpoint,
        Arc::clone(&auth),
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
        // `at` only spawns the object-server dispatch task; that task
        // registers its match channel asynchronously (`add_match` inserts
        // the channel sender into the socket reader's sender map). A method
        // call arriving before registration is never broadcast to the
        // dispatch stream, so its caller would wait forever. Proving our
        // own Ping is answered (bounded; see `await_dispatch_live`) shows
        // the dispatch channel is registered before publication completes
        // and before the planner name is requested below. (zbus's builder
        // started-event synchronizes the same way for `serve_at` users;
        // the post-build `object_server()` path has no equivalent.) No
        // unique name means no proof is possible: fail closed.
        let Some(our_unique) = connection.unique_name() else {
            return Err(zbus::Error::Failure(
                "serving connection has no unique name; dispatch readiness cannot be proven".into(),
            ));
        };
        await_dispatch_live(connection, &auth, our_unique.as_str())?;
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
    endpoint: &PlannerEndpoint,
    auth: Arc<ServingAuth>,
    drainer_exited: Option<Arc<std::sync::atomic::AtomicBool>>,
) -> zbus::Result<ServingObserver> {
    let thread_connection = connection.clone();
    let thread_auth = Arc::clone(&auth);
    let thread_capture = Arc::clone(&endpoint.capture_pause);
    let world = endpoint.world.clone();
    let our_unique = connection.unique_name().map(ToString::to_string);
    let log = endpoint.log.clone();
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
                Some(&thread_capture),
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
pub(super) fn run_serving_receive_loop(
    connection: &Connection,
    messages: MessageIterator,
    world: &WorldService,
    auth: &ServingAuth,
    capture: Option<&CapturePause>,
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
                capture.map(|pause| (pause, connection.inner())),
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

/// Overall bound for proving dispatch readiness during publication.
///
/// The deadline protects startup, not serving: if the dispatch task
/// never registers its channel (a wedged executor, or a connection that
/// breaks without surfacing an error), publication must fail closed
/// through the caller's observer shutdown instead of blocking the
/// publisher forever. It is far above legitimate registration latency
/// (task scheduling plus at most a few Ping round trips, normally
/// milliseconds), and far below any caller-facing timeout, so a wedge
/// surfaces as a startup failure rather than a hang. Expiry is an error,
/// never a silent pass: readiness is either proven by a reply or
/// publication does not happen.
const DISPATCH_READY_DEADLINE: Duration = Duration::from_secs(10);

/// How long one readiness Ping attempt waits for its reply before the
/// attempt is dropped (cancelling its pending-call registration) and a
/// fresh Ping is sent. A Ping sent before registration is skipped by
/// the dispatch stream and its serial will never be answered, so
/// retrying promptly matters more than waiting on any single attempt;
/// once registered, the next Ping is answered within milliseconds.
const DISPATCH_READY_ATTEMPT: Duration = Duration::from_millis(250);

/// Prove the object-server dispatch channel is registered by pinging
/// ourselves until a Ping is answered, bounded by
/// [`DISPATCH_READY_DEADLINE`]. Aborts fail-closed if the terminal
/// barrier closes or the connection drops while waiting. Dispatch
/// generates replies only once its channel is registered, so a reply
/// is positive proof; every other outcome (deadline, closed barrier or
/// connection, call error) is an error and publication fails.
fn await_dispatch_live(
    connection: &Connection,
    auth: &ServingAuth,
    our_unique: &str,
) -> zbus::Result<()> {
    async_io::block_on(async {
        let mut deadline = Box::pin(async_io::Timer::after(DISPATCH_READY_DEADLINE));
        loop {
            if auth.is_closed() || connection.is_closed() {
                return Err(serving_connection_lost_error());
            }
            let mut ping = Box::pin(connection.inner().call_method(
                Some(our_unique),
                "/",
                Some("org.freedesktop.DBus.Peer"),
                "Ping",
                &(),
            ));
            let mut attempt = Box::pin(async_io::Timer::after(DISPATCH_READY_ATTEMPT));
            enum Outcome {
                Replied(zbus::Result<zbus::message::Message>),
                Retry,
                Expired,
            }
            let outcome = std::future::poll_fn(|cx| match ping.as_mut().poll(cx) {
                Poll::Ready(reply) => Poll::Ready(Outcome::Replied(reply)),
                Poll::Pending => {
                    if deadline.as_mut().poll(cx).is_ready() {
                        return Poll::Ready(Outcome::Expired);
                    }
                    match attempt.as_mut().poll(cx) {
                        Poll::Ready(_) => Poll::Ready(Outcome::Retry),
                        Poll::Pending => Poll::Pending,
                    }
                }
            })
            .await;
            match outcome {
                Outcome::Replied(reply) => return reply.map(|_| ()),
                Outcome::Retry => {}
                Outcome::Expired => {
                    return Err(zbus::Error::Failure(
                        "object-server dispatch did not become ready before the deadline".into(),
                    ));
                }
            }
        }
    })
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
