use std::future::Future;
use std::sync::{Arc, Mutex};
use std::task::Poll;
use std::thread;
use std::time::Duration;

use zbus::blocking::{Connection, MessageIterator, fdo::DBusProxy};
use zbus::fdo::{RequestNameFlags, RequestNameReply};
use zbus::message::Message;

use crate::tray::{StatusNotifierItem, TrayProjection, menu_object_path_for};

use super::auth::{
    TrayAuth, arm, capture_kwin_baseline, is_name_owner_changed_signal, subscribe_owner_changes,
    tray_name_lost_after_acquire,
};
use super::{
    KWIN_SERVICE, NAME_HAS_NO_OWNER, OBJECT, SERVICE, ServingTrayEndpoint, TRAY_DIAG_COMPONENT,
    TRAY_DIAG_PREFIX, TrayEndpoint, emit_tray_diag, kwin_startup_query_failed_line,
    lock_tray_state, signal_emission_failed_line,
};

const KWIN_RECONFIGURE_PATH: &str = "/KWin";
const KWIN_RECONFIGURE_METHOD: &str = "reconfigure";
const WATCHER_REGISTRATION_ATTEMPTS: usize = 3;
const WATCHER_REGISTRATION_RETRY_DELAY: Duration = Duration::from_millis(100);
const STATUS_NOTIFIER_WATCHER_SERVICE: &str = "org.kde.StatusNotifierWatcher";
const STATUS_NOTIFIER_WATCHER_OBJECT: &str = "/StatusNotifierWatcher";
const STATUS_NOTIFIER_WATCHER_INTERFACE: &str = "org.kde.StatusNotifierWatcher";
const REGISTER_STATUS_NOTIFIER_ITEM: &str = "RegisterStatusNotifierItem";

/// Bounded service-name acquisition records. The well-known service name is
/// fixed, so no sender or unique name is ever carried. `acquired` is the
/// single-instance win; `taken` is the second instance exiting 0.
fn service_name_acquired_line() -> String {
    format!(
        "{TRAY_DIAG_PREFIX} component={TRAY_DIAG_COMPONENT} stage=name event=acquire outcome=acquired"
    )
}

/// Bounded single-instance record: another tray already owns the name, so
/// this instance exits 0 without serving.
fn service_name_taken_line() -> String {
    format!(
        "{TRAY_DIAG_PREFIX} component={TRAY_DIAG_COMPONENT} stage=name event=acquire outcome=taken"
    )
}

/// Bounded service-name loss record. Terminal: the serving loop exits after
/// emitting it.
fn service_name_lost_line() -> String {
    format!(
        "{TRAY_DIAG_PREFIX} component={TRAY_DIAG_COMPONENT} stage=name event=name-lost outcome=lost"
    )
}

/// Bounded invalid owner-signal args record. The decode error is never
/// carried, only the fixed failure category. The serving loop emits this and
/// continues; a later valid signal re-resolves and reprojects.
fn owner_signal_args_invalid_line() -> String {
    format!(
        "{TRAY_DIAG_PREFIX} component={TRAY_DIAG_COMPONENT} stage=owner event=signal outcome=invalid-args"
    )
}

/// Single-instance decision over a `DoNotQueue` name request. `PrimaryOwner`
/// and `AlreadyOwner` proceed to serve; `Exists` (the `DoNotQueue` taken
/// reply) and `InQueue` (defensive: unreachable with `DoNotQueue`) exit 0.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NameAcquire {
    Acquired,
    Taken,
}

fn classify_name_reply(reply: RequestNameReply) -> NameAcquire {
    match reply {
        RequestNameReply::PrimaryOwner | RequestNameReply::AlreadyOwner => NameAcquire::Acquired,
        RequestNameReply::Exists | RequestNameReply::InQueue => NameAcquire::Taken,
    }
}

/// Live well-known-name owner query. `Ok(owner)` is the current owner,
/// `Ok(None)` means the name presently has no owner, `Err` is a transport
/// or proxy failure. Never logs: callers carry only fixed labels, never
/// the queried identity.
fn query_name_owner(connection: &Connection, service: &str) -> zbus::Result<Option<String>> {
    let dbus = DBusProxy::new(connection)?;
    let name: zbus::names::BusName<'_> = service
        .try_into()
        .map_err(|_| zbus::Error::Failure("invalid service name".to_owned()))?;
    match dbus.get_name_owner(name) {
        Ok(owner) => Ok(Some(owner.to_string())),
        Err(zbus::fdo::Error::NameHasNoOwner(_)) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

/// Single-instance tray endpoint. Acquires `com.omnitiler.Tray` with
/// `DoNotQueue`: a taken name means another tray is already serving, so this
/// instance logs one bounded record and exits 0. No PID records, no locks, no
/// executable allowlist. Snapshots are accepted only from the sender unique
/// name equal to the current `org.kde.KWin` owner, resolved
/// receive-ordered on the serving connection (startup baseline plus daemon
/// owner-change payloads in order; race fail-closed).
pub fn run() -> zbus::Result<()> {
    let connection = Connection::session()?;
    // Broker ordering, verbatim: arm the unfiltered iterator, spawn the
    // drainer immediately, and only then subscribe and issue owner RPCs.
    // The iterator is bounded, so any blocking RPC (AddMatch, owner
    // queries) before the drainer runs can fill the stream and stall the
    // socket reader — the exact broker deadlock. Baseline application
    // takes the operation lock and applies the latest ordered owner, so
    // a racing drainer-applied change can never be overwritten. No
    // monitor connection, no watchdog: owner changes are event-driven,
    // and the baseline-unknown handler fallback (broker admission
    // pattern) is the only live owner query. RPCs issued from the
    // watcher poll run on their own threads, never on the drainer.
    let (auth, messages) = arm(&connection)?;
    let our_unique = connection.unique_name().map(|name| name.to_string());
    // The menu object lives at this connection incarnation's unique-name
    // path: the well-known SNI service name is reused across restarts, so
    // a shared `/Menu` address would let a stale panel route menu calls
    // into a new incarnation. The SNI `Menu` property exposes this path.
    let endpoint = TrayEndpoint::new_with_menu_path(
        None,
        menu_object_path_for(our_unique.as_deref().unwrap_or_default()),
    )
    .with_serving_auth(Arc::clone(&auth));
    let projection = endpoint.projection();
    let registered_watcher_owner = Arc::new(Mutex::new(WatcherState::default()));
    let observer = spawn_tray_observer(
        &connection,
        messages,
        endpoint.clone(),
        Arc::clone(&auth),
        our_unique,
        Arc::clone(&registered_watcher_owner),
    )?;
    if let Err(error) = subscribe_owner_changes(&connection) {
        observer.shutdown();
        return Err(error);
    }
    // C2: startup owner queries are never terminal. Failure is unknown,
    // never authoritative: the tray stays alive, the watcher retries via
    // signal-driven polls, and KWin authority recovers via the next owner
    // signal or the handler's baseline-unknown fallback fetch. Only our own
    // service name/connection loss below stays terminal.
    let kwin_startup_query_failed = capture_kwin_baseline(&connection, &auth);
    if kwin_startup_query_failed {
        // One bounded redacted record per episode, armed in the existing
        // change-driven tracker so recovery (accepted change or owner change)
        // re-arms it. Emission happens after the state mutex releases.
        let line = lock_tray_state(&endpoint.state)
            .diag
            .failure_line(kwin_startup_query_failed_line());
        if let Some(line) = line {
            emit_tray_diag(&line);
        }
    } else {
        // Apply the latest receive-ordered owner (baseline, or a racing
        // change the drainer already noted) under the operation lock the
        // drainer's transitions serialize on, so convergence is exact.
        let line = {
            let _operation_guard = endpoint.operation_lock.lock_blocking();
            match auth.latest_owner() {
                Some(owner) => endpoint.owner_changed_locked(owner.as_deref()),
                None => None,
            }
        };
        if let Some(line) = line {
            emit_tray_diag(&line);
        }
    }
    let kwinrc_path = crate::kwinrc::user_kwinrc_path();
    let kwinrc_paths = crate::kwinrc::kwinrc_cascade_paths();
    // Watch before the first read so a change racing startup is queued by
    // the kernel watch instead of missed between reading and watching.
    let kwinrc_watcher = match crate::kwinrc::KwinrcWatcher::new(&kwinrc_path) {
        Ok(watcher) => Some(watcher),
        Err(_) => {
            // Bounded redacted record: never the path or transport
            // error. The tray keeps serving from the startup read; no
            // kwinrc thread starts and nothing retries or polls.
            emit_tray_diag(&kwinrc_watch_setup_failed_line());
            None
        }
    };
    if let Some(conflict) = crate::kwinrc::read_window_conflicts_cascaded(&kwinrc_paths) {
        projection.set_conflict(conflict);
    }
    let startup =
        register_tray_objects_and_request_name(&connection, &endpoint, &projection, &auth);
    let acquired = match startup {
        Ok(NameAcquire::Acquired) => true,
        Ok(NameAcquire::Taken) => false,
        Err(error) => {
            observer.shutdown();
            return Err(error);
        }
    };
    if !acquired {
        observer.shutdown();
        return Ok(());
    }
    // One-shot startup seeding: exactly one broad KWin reconfigure after
    // name acquisition, independent of the planner, so the script's
    // existing `options.configChanged` route publishes its initial
    // snapshot. Fire-and-forget: KWin may be absent, and the script
    // start-publish plus planner-bind resync seed the same tray without
    // it. Ordinary publishing stays change-filtered; nothing republishes
    // per reconfigure or per world reply.
    send_kwin_reconfigure(&connection);

    // Observe and register against the live watcher under the same lock
    // used on owner events, only after our service name is ours.
    refresh_watcher_registration(&connection, &registered_watcher_owner, true);
    // `kwinrc` changes are event-driven: this thread blocks in `poll` on
    // the directory watch and wakes only when the file actually changes.
    let kwinrc_watch_thread = kwinrc_watcher.as_ref().map(|watcher| {
        let mut watcher = watcher.clone();
        let kwinrc_projection = projection.clone();
        let kwinrc_connection = connection.clone();
        let kwinrc_read_paths = kwinrc_paths.clone();
        thread::spawn(move || {
            let mut emission_failed = false;
            loop {
                let mut terminal = false;
                match watcher.wait_for_change() {
                    crate::kwinrc::KwinrcWaitOutcome::Changed => {}
                    crate::kwinrc::KwinrcWaitOutcome::WatchLost => {
                        // Target watch lost (already re-armed in the
                        // same batch, or awaiting a replacement): one
                        // bounded redacted record, then the rescan
                        // below. The watcher returns this at most once
                        // per loss episode, so no second loss line can
                        // follow for the same loss. The path is never
                        // carried.
                        emit_tray_diag(&kwinrc_watch_lost_line());
                    }
                    crate::kwinrc::KwinrcWaitOutcome::WatchLostTerminal => {
                        emit_tray_diag(&kwinrc_watch_lost_line());
                        terminal = true;
                    }
                    crate::kwinrc::KwinrcWaitOutcome::Terminal
                    | crate::kwinrc::KwinrcWaitOutcome::Shutdown => break,
                }
                if let Some(conflict) =
                    crate::kwinrc::read_window_conflicts_cascaded(&kwinrc_read_paths)
                {
                    kwinrc_projection.set_conflict(conflict);
                }
                if zbus::block_on(kwinrc_projection.emit_changed(kwinrc_connection.inner()))
                    .is_err()
                {
                    if !emission_failed {
                        emit_tray_diag(&signal_emission_failed_line());
                    }
                    emission_failed = true;
                } else {
                    emission_failed = false;
                }
                if terminal {
                    break;
                }
            }
        })
    });
    // Serving lifetime is the drainer's: it ends on connection loss or our
    // own name loss (terminal), in receive order on the serving connection.
    let result = observer.finish();
    if let Some(watcher) = &kwinrc_watcher {
        watcher.wake();
    }
    if let Some(handle) = kwinrc_watch_thread {
        let _ = handle.join();
    }
    result
}

/// Drainer thread body: applies daemon `NameOwnerChanged` payloads in
/// receive order on the serving connection. KWin payloads update the
/// cached epoch (clearing+re-emitting on change); watcher payloads
/// trigger the live-confirmed registration helper under the shared lock
/// (the payload owner is never trusted for registration); our own name
/// acquisition is marked and post-acquisition loss is terminal. Every
/// message is marked processed after its effects, in order, so a handler
/// barrier at the request's position proves all earlier owner changes
/// are already applied. Malformed signals log one bounded record and
/// continue; transport loss is terminal.
fn run_tray_receive_loop(
    connection: Connection,
    messages: MessageIterator,
    endpoint: TrayEndpoint,
    auth: Arc<TrayAuth>,
    our_unique: Option<String>,
    registered_watcher_owner: Arc<Mutex<WatcherState>>,
) -> zbus::Result<()> {
    let projection = endpoint.projection();
    let mut acquired = false;
    for message in messages {
        if auth.is_closed() {
            return Ok(());
        }
        if connection.inner().is_closed() {
            auth.close();
            return Err(zbus::Error::Failure(
                "tray serving connection was lost".to_owned(),
            ));
        }
        let message = match message {
            Ok(message) => message,
            Err(error) => {
                auth.close();
                return Err(error);
            }
        };
        let position = message.recv_position();
        if is_name_owner_changed_signal(&message) {
            let parsed: zbus::Result<(String, Option<String>)> = (|| {
                let (name, _old, new): (String, String, String) = message.body().deserialize()?;
                if new.is_empty() || new == NAME_HAS_NO_OWNER {
                    Ok((name, None))
                } else {
                    Ok((name, Some(new)))
                }
            })();
            match parsed {
                Err(_) => emit_tray_diag(&owner_signal_args_invalid_line()),
                Ok((name, new_owner)) => match name.as_str() {
                    KWIN_SERVICE => {
                        // Receive-ordered payload application: on the serving
                        // connection signals arrive in bus order, so folding
                        // payloads in order converges exactly (no stale replay
                        // or overflow drop is possible past the barrier).
                        let line = {
                            let _guard = endpoint.operation_lock.lock_blocking();
                            if auth.note_selected_owner_change(position, new_owner.as_deref()) {
                                endpoint.owner_changed_locked(new_owner.as_deref())
                            } else {
                                None
                            }
                        };
                        if let Some(line) = line {
                            emit_tray_diag(&line);
                        }
                        if zbus::block_on(projection.emit_changed(connection.inner())).is_err() {
                            emit_tray_diag(&signal_emission_failed_line());
                        }
                    }
                    STATUS_NOTIFIER_WATCHER_SERVICE if acquired => {
                        // Never block the sole drainer on RPC replies (the
                        // socket reader could stall behind this thread):
                        // the live-confirmed poll+registration runs on its
                        // own thread under the same shared lock.
                        let watcher_connection = connection.clone();
                        let watcher_state = Arc::clone(&registered_watcher_owner);
                        thread::spawn(move || {
                            refresh_watcher_registration(
                                &watcher_connection,
                                &watcher_state,
                                false,
                            );
                        });
                    }
                    SERVICE if new_owner.as_deref() == our_unique.as_deref() => {
                        acquired = true;
                    }
                    SERVICE
                        if tray_name_lost_after_acquire(
                            SERVICE,
                            new_owner.as_deref(),
                            our_unique.as_deref(),
                            acquired,
                        ) =>
                    {
                        emit_tray_diag(&service_name_lost_line());
                        auth.close();
                        return Err(zbus::Error::Failure(
                            "tray service name ownership was lost".to_owned(),
                        ));
                    }
                    _ => {}
                },
            }
        }
        auth.mark_processed(position);
    }
    if auth.is_closed() {
        Ok(())
    } else {
        auth.close();
        Err(zbus::Error::Failure(
            "tray serving connection was lost".to_owned(),
        ))
    }
}

struct TrayObserver {
    handle: Option<thread::JoinHandle<zbus::Result<()>>>,
    auth: Arc<TrayAuth>,
    connection: Connection,
}

impl TrayObserver {
    fn finish(mut self) -> zbus::Result<()> {
        if let Some(handle) = self.handle.take() {
            handle.join().unwrap_or_else(|_| {
                Err(zbus::Error::Failure(
                    "tray receive thread panicked".to_owned(),
                ))
            })
        } else {
            Ok(())
        }
    }

    fn shutdown(mut self) {
        self.auth.close();
        let _ = zbus::block_on(self.connection.inner().clone().close());
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn spawn_tray_observer(
    connection: &Connection,
    messages: MessageIterator,
    endpoint: TrayEndpoint,
    auth: Arc<TrayAuth>,
    our_unique: Option<String>,
    registered_watcher_owner: Arc<Mutex<WatcherState>>,
) -> zbus::Result<TrayObserver> {
    // The drainer owns a clone of the blocking connection; the serving
    // connection stays with dispatch/registration/emission in `run`.
    let drainer_connection = connection.clone();
    let drainer_auth = Arc::clone(&auth);
    let handle = thread::Builder::new()
        .name("omnitiler-tray-receive".to_owned())
        .spawn(move || {
            run_tray_receive_loop(
                drainer_connection,
                messages,
                endpoint,
                drainer_auth,
                our_unique,
                registered_watcher_owner,
            )
        })
        .map_err(|error| {
            zbus::Error::Failure(format!("failed to start tray receive thread: {error}"))
        })?;
    Ok(TrayObserver {
        handle: Some(handle),
        auth,
        connection: connection.clone(),
    })
}

/// One-shot startup seeding request to KWin: `org.kde.KWin.reconfigure`
/// on `/KWin`, fire-and-forget (`NoReplyExpected`). This is a broad KWin
/// reconfigure (it reloads KWin configuration/script state), sent exactly
/// once after our name acquisition so the script's existing
/// `options.configChanged` route publishes its initial snapshot; the
/// script start-publish and planner-bind resync seed the same way without
/// it. Tests assert only the message shape and never send it, so no test
/// triggers a real reload.
fn request_kwin_reconfigure_message() -> zbus::Result<Message> {
    Message::method_call(KWIN_RECONFIGURE_PATH, KWIN_RECONFIGURE_METHOD)?
        .destination(KWIN_SERVICE)?
        .interface(KWIN_SERVICE)?
        .with_flags(zbus::message::Flags::NoReplyExpected)?
        .build(&())
}

fn send_kwin_reconfigure(connection: &Connection) {
    if let Ok(message) = request_kwin_reconfigure_message() {
        let _ = connection.send(&message);
    }
}

/// Overall bound for proving dispatch readiness during tray startup
/// publication: if dispatch never registers, startup fails closed
/// instead of publishing the service name. Twin:
/// `crates/tiler-broker/src/planner_service/serving.rs`
/// (`await_dispatch_live`) — keep the attempt and deadline in step.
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
/// [`DISPATCH_READY_DEADLINE`]. Aborts fail-closed if the tray auth
/// barrier closes or the connection drops while waiting. Dispatch
/// generates replies only once its channel is registered, so a reply
/// is positive proof — rechecked against closure and the deadline at
/// the reply, so a barrier closed during the Ping cannot pass. Every
/// other outcome is an error and startup does not publish the name.
fn await_dispatch_live(
    connection: &Connection,
    auth: &TrayAuth,
    our_unique: &str,
) -> zbus::Result<()> {
    async_io::block_on(async {
        let mut deadline = std::pin::pin!(async_io::Timer::after(DISPATCH_READY_DEADLINE));
        loop {
            if auth.is_closed() || connection.inner().is_closed() {
                return Err(zbus::Error::Failure(
                    "tray serving connection was lost".to_owned(),
                ));
            }
            let mut ping = std::pin::pin!(connection.inner().call_method(
                Some(our_unique),
                "/",
                Some("org.freedesktop.DBus.Peer"),
                "Ping",
                &(),
            ));
            let mut attempt = std::pin::pin!(async_io::Timer::after(DISPATCH_READY_ATTEMPT));
            enum Outcome {
                Replied(zbus::Result<zbus::message::Message>),
                Retry,
                Expired,
            }
            let outcome = std::future::poll_fn(|cx| {
                if deadline.as_mut().poll(cx).is_ready() {
                    return Poll::Ready(Outcome::Expired);
                }
                if let Poll::Ready(reply) = ping.as_mut().poll(cx) {
                    return Poll::Ready(Outcome::Replied(reply));
                }
                match attempt.as_mut().poll(cx) {
                    Poll::Ready(_) => Poll::Ready(Outcome::Retry),
                    Poll::Pending => Poll::Pending,
                }
            })
            .await;
            match outcome {
                Outcome::Replied(reply) => {
                    // Recheck closure at the reply: a barrier closed
                    // while the Ping was in flight must not publish.
                    if auth.is_closed() || connection.inner().is_closed() {
                        return Err(zbus::Error::Failure(
                            "tray serving connection was lost".to_owned(),
                        ));
                    }
                    return reply.map(|_| ());
                }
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

/// Post-build startup publication: register every tray object with
/// `at`, prove dispatch readiness with a self-addressed Ping, and
/// only then request the well-known name. `at` registers the
/// dispatch channel asynchronously; the Ping proof ensures the
/// first `PublishSnapshot` after publication dispatches rather
/// than hanging. No unique name means no proof: fail closed.
fn register_tray_objects_and_request_name(
    connection: &Connection,
    endpoint: &TrayEndpoint,
    projection: &TrayProjection,
    auth: &TrayAuth,
) -> zbus::Result<NameAcquire> {
    connection.object_server().at(
        OBJECT,
        ServingTrayEndpoint {
            endpoint: endpoint.clone(),
        },
    )?;
    connection.object_server().at(
        StatusNotifierItem::OBJECT,
        projection.status_notifier_item(),
    )?;
    connection
        .object_server()
        .at(projection.menu_path(), projection.menu())?;
    let Some(our_unique) = connection.unique_name() else {
        return Err(zbus::Error::Failure(
            "tray serving connection has no unique name; dispatch readiness cannot be proven"
                .into(),
        ));
    };
    await_dispatch_live(connection, auth, our_unique.as_str())?;
    request_service_name(connection)
}

/// Maps a `DoNotQueue` name-request outcome to the single-instance decision.
/// `Exists` never surfaces as `Ok` here: zbus 5.19 converts it to
/// `Err(Error::NameTaken)` before returning (see `Connection::request_name`
/// internals). `InQueue` is unreachable with `DoNotQueue` but stays fail-safe
/// (exiting 0 drops the connection, releasing the queue slot).
fn classify_name_request(result: zbus::Result<RequestNameReply>) -> zbus::Result<NameAcquire> {
    match result {
        Ok(reply) => Ok(classify_name_reply(reply)),
        // Another tray already serves: the caller logs one bounded record
        // and exits 0. Every other error propagates and exits non-zero.
        Err(zbus::Error::NameTaken) => Ok(NameAcquire::Taken),
        Err(error) => Err(error),
    }
}

fn request_service_name(connection: &Connection) -> zbus::Result<NameAcquire> {
    // No `?` on the request itself: `Exists` arrives as `Err(NameTaken)`
    // and only that error maps to exit 0 inside `classify_name_request`.
    let decision = classify_name_request(
        connection.request_name_with_flags(SERVICE, RequestNameFlags::DoNotQueue.into()),
    );
    match decision {
        Ok(NameAcquire::Acquired) => emit_tray_diag(&service_name_acquired_line()),
        Ok(NameAcquire::Taken) => emit_tray_diag(&service_name_taken_line()),
        Err(_) => {}
    }
    decision
}

fn register_status_notifier_item(
    connection: &Connection,
    expected_owner: &str,
) -> zbus::Result<()> {
    connection
        .call_method(
            Some(expected_owner),
            STATUS_NOTIFIER_WATCHER_OBJECT,
            Some(STATUS_NOTIFIER_WATCHER_INTERFACE),
            REGISTER_STATUS_NOTIFIER_ITEM,
            &(SERVICE,),
        )
        .map(|_| ())?;
    let owner = DBusProxy::new(connection)?
        .get_name_owner(STATUS_NOTIFIER_WATCHER_SERVICE.try_into().unwrap())?;
    if owner.as_str() != expected_owner {
        return Err(zbus::Error::Failure(
            "status notifier watcher owner changed during registration".to_owned(),
        ));
    }
    Ok(())
}

fn register_status_notifier_item_with_retry(
    connection: &Connection,
    expected_owner: &str,
) -> zbus::Result<()> {
    retry_registration(
        || register_status_notifier_item(connection, expected_owner),
        || thread::sleep(WATCHER_REGISTRATION_RETRY_DELAY),
    )
}

fn refresh_watcher_registration(
    connection: &Connection,
    state: &Mutex<WatcherState>,
    startup: bool,
) {
    let pending = {
        let mut state = lock_watcher_state(state);
        poll_watcher_once(
            &mut state,
            || match query_name_owner(connection, STATUS_NOTIFIER_WATCHER_SERVICE) {
                Ok(None) if startup => {
                    emit_tray_diag(&watcher_absent_line());
                    Ok(None)
                }
                result => result,
            },
            |owner| register_status_notifier_item_with_retry(connection, owner),
        )
    };
    if let Some(line) = pending {
        emit_tray_diag(&line);
    }
}

/// Bounded watcher registration records. The D-Bus unique name is never
/// carried: only presence transitions and fixed outcome labels are logged.
/// `registered` is emitted on a confirmed registration (the recovery
/// evidence); `lost` on a live-confirmed absence that clears a prior
/// registration; `registration-failed` on the first transient registration
/// failure per owner episode; `query-failed` on the first live-query transport
/// failure. Steady-state repeats stay silent (no per-tick spam).
fn watcher_registered_line() -> String {
    format!(
        "{TRAY_DIAG_PREFIX} component={TRAY_DIAG_COMPONENT} stage=watcher event=register outcome=registered"
    )
}

/// Bounded watcher-loss record. Emitted once per live-confirmed transition
/// from a registered owner to no owner; steady-state absence stays silent.
fn watcher_lost_line() -> String {
    format!(
        "{TRAY_DIAG_PREFIX} component={TRAY_DIAG_COMPONENT} stage=watcher event=owner-changed outcome=lost"
    )
}

fn watcher_absent_line() -> String {
    format!(
        "{TRAY_DIAG_PREFIX} component={TRAY_DIAG_COMPONENT} stage=watcher event=startup outcome=absent"
    )
}

/// Bounded watcher registration-failure record. The transport error is never
/// carried, only the fixed failure category.
fn watcher_registration_failed_line() -> String {
    format!(
        "{TRAY_DIAG_PREFIX} component={TRAY_DIAG_COMPONENT} stage=watcher event=register outcome=registration-failed"
    )
}

/// Bounded watcher live-query failure record. The transport error is never
/// carried; the existing registration is kept until another owner event.
fn watcher_query_failed_line() -> String {
    format!(
        "{TRAY_DIAG_PREFIX} component={TRAY_DIAG_COMPONENT} stage=watcher event=query outcome=query-failed"
    )
}

/// Bounded kwinrc directory-watch setup-failure record. The transport
/// error and the watched path are never carried, only the fixed failure
/// category. Emitted once at startup when the watch cannot be created;
/// the tray serves from its startup read and starts no watch thread.
fn kwinrc_watch_setup_failed_line() -> String {
    format!(
        "{TRAY_DIAG_PREFIX} component={TRAY_DIAG_COMPONENT} stage=kwinrc-watch event=setup outcome=setup-failed"
    )
}

/// Bounded kwinrc watch loss record. Emitted once per loss episode for
/// both wait outcomes: `WatchLost` (a target watch was lost and re-armed
/// from its anchor, or awaits a replacement; the thread rescans and keeps
/// watching) and `WatchLostTerminal` (no re-arm is possible; the thread
/// rescans once and then stops cleanly). The error and path are never
/// carried.
fn kwinrc_watch_lost_line() -> String {
    format!(
        "{TRAY_DIAG_PREFIX} component={TRAY_DIAG_COMPONENT} stage=kwinrc-watch event=watch-lost outcome=lost"
    )
}

/// Shared watcher registration state. Guarded by a single mutex in `run` so
/// the live query, transition, and registration serialize on every path
/// (startup and owner changes). `last_failure_line` gates failure records
/// only and is never read by transition, retry, or terminal logic.
#[derive(Debug, Default)]
struct WatcherState {
    registered: Option<String>,
    last_failure_line: Option<String>,
}

fn lock_watcher_state(state: &Mutex<WatcherState>) -> std::sync::MutexGuard<'_, WatcherState> {
    match state.lock() {
        Ok(guard) => guard,
        Err(poison) => {
            let mut guard = poison.into_inner();
            *guard = WatcherState::default();
            state.clear_poison();
            emit_tray_diag(&watcher_registration_failed_line());
            guard
        }
    }
}

impl WatcherState {
    fn failure_line(&mut self, line: String) -> Option<String> {
        if self.last_failure_line.as_deref() == Some(line.as_str()) {
            return None;
        }
        self.last_failure_line = Some(line);
        self.last_failure_line.clone()
    }

    fn note_registered(&mut self) {
        self.last_failure_line = None;
    }
}

/// Audit M (option 2) watcher registration: stay alive unregistered when
/// there is no live-confirmed owner; register whenever one appears; a
/// transient registration failure stays retryable while the owner remains
/// and never claims success until confirmed. Callers must pass a fresh live
/// query result (subscribe-before-query is established in `run`), never the
/// stale signal payload. Returns a bounded redacted diagnostic line on
/// transition, first failure, or recovery, and `None` when nothing changed.
/// Only loss of our own service name/connection terminates the tray.
fn handle_watcher_owner_change<Register>(
    state: &mut WatcherState,
    live_owner: Option<String>,
    register: Register,
) -> Option<String>
where
    Register: FnOnce(&str) -> zbus::Result<()>,
{
    if live_owner.as_deref() == state.registered.as_deref() {
        return None;
    }

    state.registered = None;
    let Some(live_owner) = live_owner else {
        state.last_failure_line = None;
        return Some(watcher_lost_line());
    };

    match register(&live_owner) {
        Ok(()) => {
            state.registered = Some(live_owner);
            state.note_registered();
            Some(watcher_registered_line())
        }
        Err(_) => state.failure_line(watcher_registration_failed_line()),
    }
}

/// Bounded live-query failure path. Keeps the existing registration (a
/// transient bus error never evicts a healthy owner) and returns the query
/// failure record once per episode; identical repeats stay silent.
fn note_watcher_query_failure(state: &mut WatcherState) -> Option<String> {
    state.failure_line(watcher_query_failed_line())
}

/// Re-check the live watcher on startup and owner changes. Live query,
/// transition, and registration run under the caller's shared lock.
fn poll_watcher_once<Query, Register>(
    state: &mut WatcherState,
    query: Query,
    register: Register,
) -> Option<String>
where
    Query: FnOnce() -> zbus::Result<Option<String>>,
    Register: FnOnce(&str) -> zbus::Result<()>,
{
    match query() {
        Ok(live) => handle_watcher_owner_change(state, live, register),
        Err(_) => note_watcher_query_failure(state),
    }
}

fn retry_registration<T, E, Register, Delay>(
    mut register: Register,
    mut delay: Delay,
) -> Result<T, E>
where
    Register: FnMut() -> Result<T, E>,
    Delay: FnMut(),
{
    let mut last_error = None;
    for attempt in 0..WATCHER_REGISTRATION_ATTEMPTS {
        match register() {
            Ok(value) => return Ok(value),
            Err(error) => {
                last_error = Some(error);
                if attempt + 1 < WATCHER_REGISTRATION_ATTEMPTS {
                    delay();
                }
            }
        }
    }

    Err(last_error.expect("watcher registration attempts are non-empty"))
}

#[cfg(test)]
mod tests {
    use super::super::SERVICE;
    use super::{
        REGISTER_STATUS_NOTIFIER_ITEM, STATUS_NOTIFIER_WATCHER_INTERFACE,
        STATUS_NOTIFIER_WATCHER_OBJECT, STATUS_NOTIFIER_WATCHER_SERVICE, WatcherState,
        classify_name_reply, handle_watcher_owner_change, note_watcher_query_failure,
        owner_signal_args_invalid_line, poll_watcher_once, retry_registration,
        service_name_acquired_line, service_name_lost_line, service_name_taken_line,
        watcher_lost_line, watcher_query_failed_line, watcher_registered_line,
        watcher_registration_failed_line,
    };
    use crate::test_private_bus::{PrivateBus, prove_dispatch_registered};
    use std::sync::atomic::Ordering;
    use std::sync::{Arc, Barrier, Mutex};
    use std::thread;
    use std::time::Duration;

    #[test]
    fn single_instance_taken_name_exits_zero_without_serving() {
        use zbus::fdo::RequestNameReply;
        assert_eq!(
            classify_name_reply(RequestNameReply::PrimaryOwner),
            super::NameAcquire::Acquired
        );
        assert_eq!(
            classify_name_reply(RequestNameReply::AlreadyOwner),
            super::NameAcquire::Acquired
        );
        // DoNotQueue taken reply: the second instance exits 0.
        assert_eq!(
            classify_name_reply(RequestNameReply::Exists),
            super::NameAcquire::Taken
        );
        assert_eq!(
            classify_name_reply(RequestNameReply::InQueue),
            super::NameAcquire::Taken
        );
        // zbus 5.19 surfaces the taken reply as Err(NameTaken): only that
        // error maps to exit 0, every other error propagates.
        assert_eq!(
            super::classify_name_request(Err(zbus::Error::NameTaken)),
            Ok(super::NameAcquire::Taken)
        );
        assert_eq!(
            super::classify_name_request(Ok(RequestNameReply::PrimaryOwner)),
            Ok(super::NameAcquire::Acquired)
        );
        assert_eq!(
            super::classify_name_request(Ok(RequestNameReply::Exists)),
            Ok(super::NameAcquire::Taken)
        );
        assert!(
            super::classify_name_request(Err(zbus::Error::Failure("boom".to_owned()))).is_err()
        );
    }

    #[test]
    fn service_name_lines_are_bounded_without_identity() {
        assert_eq!(
            service_name_acquired_line(),
            "omnitiler:route-diag component=tray-endpoint stage=name event=acquire outcome=acquired"
        );
        assert_eq!(
            service_name_taken_line(),
            "omnitiler:route-diag component=tray-endpoint stage=name event=acquire outcome=taken"
        );
        assert_eq!(
            service_name_lost_line(),
            "omnitiler:route-diag component=tray-endpoint stage=name event=name-lost outcome=lost"
        );
    }

    #[test]
    fn malformed_owner_signal_lines_are_bounded_and_non_owner_message_is_detected() {
        // Invalid arguments log a fixed redacted record; non-daemon
        // messages are not owner signals in the first place.
        assert_eq!(
            owner_signal_args_invalid_line(),
            "omnitiler:route-diag component=tray-endpoint stage=owner event=signal outcome=invalid-args"
        );
        // Actual behavior: a non-owner message never parses as an owner
        // signal, so the serving loop takes the log-and-continue path.
        let message = zbus::message::Message::method_call(
            STATUS_NOTIFIER_WATCHER_OBJECT,
            REGISTER_STATUS_NOTIFIER_ITEM,
        )
        .unwrap()
        .destination(STATUS_NOTIFIER_WATCHER_SERVICE)
        .unwrap()
        .interface(STATUS_NOTIFIER_WATCHER_INTERFACE)
        .unwrap()
        .build(&("arg",))
        .unwrap();
        assert!(!super::super::auth::is_name_owner_changed_signal(&message));
        // Failed owner-change notification reuses the bounded signal record
        // without transport detail; the next valid event reprojects.
        let emission = super::super::signal_emission_failed_line();
        assert_eq!(
            emission,
            "omnitiler:route-diag component=tray-endpoint stage=signal event=emit outcome=emission-failed"
        );
        assert!(!emission.contains('\n'));
    }

    #[test]
    fn watcher_registration_retry_is_bounded_and_retries_transient_failures() {
        let mut attempts = 0;
        let mut delays = 0;
        let result = retry_registration(
            || {
                attempts += 1;
                if attempts < 3 {
                    Err("transient")
                } else {
                    Ok(())
                }
            },
            || delays += 1,
        );

        assert_eq!(result, Ok(()));
        assert_eq!(attempts, 3);
        assert_eq!(delays, 2);

        attempts = 0;
        delays = 0;
        let result = retry_registration(
            || {
                attempts += 1;
                Err::<(), _>("permanent")
            },
            || delays += 1,
        );
        assert_eq!(result, Err("permanent"));
        assert_eq!(attempts, 3);
        assert_eq!(delays, 2);
    }

    #[test]
    fn watcher_absence_and_loss_stay_alive_unregistered_without_claiming() {
        // Audit M (option 2): no live owner clears registration and never
        // fails; the carrier stays alive for a later live-confirmed owner.
        // The loss transition emits one bounded record; steady absence stays
        // silent (no per-tick spam).
        let mut state = WatcherState {
            registered: Some(":watcher".to_owned()),
            last_failure_line: None,
        };
        let mut registration_attempts = 0;
        let line = handle_watcher_owner_change(&mut state, None, |_| {
            registration_attempts += 1;
            Ok(())
        });

        assert_eq!(line, Some(watcher_lost_line()));
        assert_eq!(state.registered, None);
        assert_eq!(registration_attempts, 0);

        // Steady-state absence: idempotent, silent.
        let line = handle_watcher_owner_change(&mut state, None, |_| {
            registration_attempts += 1;
            Ok(())
        });
        assert_eq!(line, None);
        assert_eq!(state.registered, None);
        assert_eq!(registration_attempts, 0);
    }

    #[test]
    fn watcher_transient_failure_stays_retryable_and_never_claims_until_confirmed() {
        // Audit M (option 2): a transient registration failure leaves the
        // carrier unregistered (retryable while the owner remains) and only
        // a confirmed registration is claimed. The first failure emits one
        // bounded record; an identical repeat stays silent; recovery emits
        // the registered record and re-arms failure logging.
        let mut state = WatcherState::default();
        let mut attempts = 0;
        let line = handle_watcher_owner_change(&mut state, Some(":watcher".to_owned()), |_| {
            attempts += 1;
            Err(zbus::Error::Failure("transient".to_owned()))
        });
        assert_eq!(line, Some(watcher_registration_failed_line()));
        assert_eq!(state.registered, None);
        assert_eq!(attempts, 1);

        // Identical repeat: still unregistered, still one attempt, silent.
        let line = handle_watcher_owner_change(&mut state, Some(":watcher".to_owned()), |_| {
            attempts += 1;
            Err(zbus::Error::Failure("transient".to_owned()))
        });
        assert_eq!(line, None);
        assert_eq!(state.registered, None);
        assert_eq!(attempts, 2);

        // Retry while the same live owner remains succeeds and claims.
        let line = handle_watcher_owner_change(&mut state, Some(":watcher".to_owned()), |owner| {
            attempts += 1;
            assert_eq!(owner, ":watcher");
            Ok(())
        });
        assert_eq!(line, Some(watcher_registered_line()));
        assert_eq!(state.registered, Some(":watcher".to_owned()));
        assert_eq!(attempts, 3);

        // Idempotent: the confirmed owner never re-registers.
        let line = handle_watcher_owner_change(&mut state, Some(":watcher".to_owned()), |_| {
            attempts += 1;
            Ok(())
        });
        assert_eq!(line, None);
        assert_eq!(state.registered, Some(":watcher".to_owned()));
        assert_eq!(attempts, 3);
    }

    #[test]
    fn watcher_stale_confirmation_recovers_on_live_recheck() {
        // A stale `Some(old)` never blocks recovery: every poll re-checks
        // the live owner, so a moved owner re-registers instead of wedging.
        let mut state = WatcherState {
            registered: Some(":old".to_owned()),
            last_failure_line: None,
        };
        let mut seen = Vec::new();
        let line = poll_watcher_once(
            &mut state,
            || Ok(Some(":new".to_owned())),
            |owner| {
                seen.push(owner.to_owned());
                Ok(())
            },
        );
        assert_eq!(seen, [":new"]);
        assert_eq!(line, Some(watcher_registered_line()));
        assert_eq!(state.registered, Some(":new".to_owned()));

        // Steady confirmation stays silent without re-registering.
        let line = poll_watcher_once(
            &mut state,
            || Ok(Some(":new".to_owned())),
            |_| {
                seen.push("unexpected".to_owned());
                Ok(())
            },
        );
        assert_eq!(line, None);
        assert_eq!(seen.len(), 1);
    }

    #[test]
    fn watcher_query_failure_keeps_registration_and_stays_bounded() {
        // A transient live-query failure never evicts a healthy owner; the
        // first failure emits one bounded record and repeats stay silent.
        let mut state = WatcherState {
            registered: Some(":watcher".to_owned()),
            last_failure_line: None,
        };
        let line = note_watcher_query_failure(&mut state);
        assert_eq!(line, Some(watcher_query_failed_line()));
        assert_eq!(state.registered, Some(":watcher".to_owned()));
        assert_eq!(note_watcher_query_failure(&mut state), None);

        // Recovery (a confirmed registration) re-arms failure logging.
        let line = handle_watcher_owner_change(&mut state, Some(":other".to_owned()), |_| Ok(()));
        assert_eq!(line, Some(watcher_registered_line()));
        let line = note_watcher_query_failure(&mut state);
        assert_eq!(line, Some(watcher_query_failed_line()));
    }

    #[test]
    fn watcher_lines_are_bounded_without_identity() {
        assert_eq!(
            watcher_registered_line(),
            "omnitiler:route-diag component=tray-endpoint stage=watcher event=register outcome=registered"
        );
        assert_eq!(
            watcher_lost_line(),
            "omnitiler:route-diag component=tray-endpoint stage=watcher event=owner-changed outcome=lost"
        );
        assert_eq!(
            watcher_registration_failed_line(),
            "omnitiler:route-diag component=tray-endpoint stage=watcher event=register outcome=registration-failed"
        );
        assert_eq!(
            watcher_query_failed_line(),
            "omnitiler:route-diag component=tray-endpoint stage=watcher event=query outcome=query-failed"
        );
        assert_eq!(
            super::kwinrc_watch_setup_failed_line(),
            "omnitiler:route-diag component=tray-endpoint stage=kwinrc-watch event=setup outcome=setup-failed"
        );
        assert_eq!(
            super::kwinrc_watch_lost_line(),
            "omnitiler:route-diag component=tray-endpoint stage=kwinrc-watch event=watch-lost outcome=lost"
        );
        for line in [
            watcher_registered_line(),
            watcher_lost_line(),
            watcher_registration_failed_line(),
            watcher_query_failed_line(),
            super::kwinrc_watch_setup_failed_line(),
            super::kwinrc_watch_lost_line(),
        ] {
            assert!(!line.contains(":watcher"));
            assert!(!line.contains('\n'));
        }
    }

    #[test]
    fn watcher_shared_lock_serializes_concurrent_polls_to_one_registration() {
        // Watchdog tick and signal path share one mutex: concurrent polls
        // with the same live owner register exactly once; the rest observe
        // the confirmed owner idempotently instead of re-registering (the
        // pre-fix watchdog queried outside the lock and could store stale
        // owners or duplicate registrations).
        use std::sync::atomic::AtomicUsize;

        let state = Arc::new(std::sync::Mutex::new(WatcherState::default()));
        let attempts = Arc::new(AtomicUsize::new(0));
        let barrier = Arc::new(Barrier::new(4));
        let mut handles = Vec::new();
        for _ in 0..4 {
            let state = Arc::clone(&state);
            let attempts = Arc::clone(&attempts);
            let barrier = Arc::clone(&barrier);
            handles.push(thread::spawn(move || {
                barrier.wait();
                let mut guard = state.lock().expect("watcher state mutex poisoned");
                poll_watcher_once(
                    &mut guard,
                    || Ok(Some(":watcher".to_owned())),
                    |_| {
                        attempts.fetch_add(1, Ordering::Relaxed);
                        Ok(())
                    },
                )
            }));
        }
        let mut lines = Vec::new();
        for handle in handles {
            lines.push(handle.join().expect("poll thread panicked"));
        }
        assert_eq!(attempts.load(Ordering::Relaxed), 1);
        assert_eq!(
            state
                .lock()
                .expect("watcher state mutex poisoned")
                .registered,
            Some(":watcher".to_owned())
        );
        assert_eq!(
            lines.iter().filter(|line| line.is_some()).count(),
            1,
            "exactly one transition record, no per-thread spam"
        );
    }

    #[test]
    fn poisoned_watcher_lock_recovers_and_registers_on_next_poll() {
        let state = std::sync::Mutex::new(WatcherState::default());
        let _ = std::panic::catch_unwind(|| {
            let _guard = state.lock().unwrap();
            panic!("inject watcher poison");
        });
        let line = poll_watcher_once(
            &mut super::lock_watcher_state(&state),
            || Ok(Some(":watcher".to_owned())),
            |_| Ok(()),
        );
        assert_eq!(line, Some(watcher_registered_line()));
        assert!(!state.is_poisoned());
        assert_eq!(
            state.lock().unwrap().registered.as_deref(),
            Some(":watcher")
        );
    }

    #[test]
    fn status_notifier_registration_uses_the_standard_watcher_contract() {
        let message = zbus::message::Message::method_call(
            STATUS_NOTIFIER_WATCHER_OBJECT,
            REGISTER_STATUS_NOTIFIER_ITEM,
        )
        .unwrap()
        .destination(STATUS_NOTIFIER_WATCHER_SERVICE)
        .unwrap()
        .interface(STATUS_NOTIFIER_WATCHER_INTERFACE)
        .unwrap()
        .build(&(SERVICE,))
        .unwrap();

        assert_eq!(
            message.header().destination().unwrap().to_string(),
            STATUS_NOTIFIER_WATCHER_SERVICE
        );
        assert_eq!(
            message.header().path().unwrap().to_string(),
            STATUS_NOTIFIER_WATCHER_OBJECT
        );
        assert_eq!(
            message.header().interface().unwrap().to_string(),
            STATUS_NOTIFIER_WATCHER_INTERFACE
        );
        assert_eq!(
            message.header().member().unwrap().to_string(),
            REGISTER_STATUS_NOTIFIER_ITEM
        );
        assert_eq!(message.body().signature().to_string(), "s");
        let body: (String,) = message.body().deserialize().unwrap();
        assert_eq!(body, (SERVICE.to_owned(),));
    }

    #[test]
    fn helper_name_request_contract_disallows_replacement_and_queueing() {
        let flags = zbus::fdo::RequestNameFlags::DoNotQueue as u32;
        assert_eq!(flags, 0x04);
        assert_eq!(flags & (0x01 | 0x02), 0);
    }

    #[test]
    fn startup_watcher_query_failure_stays_retryable_and_recovers() {
        // C2: startup watcher query failure is unknown, never terminal. The
        // carrier stays alive unregistered with one bounded record; the
        // existing watchdog/signal poll retries while the live owner remains.
        let mut state = WatcherState::default();
        let line = poll_watcher_once(
            &mut state,
            || Err(zbus::Error::Failure("boom".to_owned())),
            |_| Ok(()),
        );
        assert_eq!(line, Some(watcher_query_failed_line()));
        assert_eq!(state.registered, None);
        // Identical repeat stays silent.
        let line = poll_watcher_once(
            &mut state,
            || Err(zbus::Error::Failure("boom".to_owned())),
            |_| panic!("must not register without a live owner"),
        );
        assert_eq!(line, None);
        assert_eq!(state.registered, None);
        // Later live owner appears: the same poll registers once (recovery).
        let line = poll_watcher_once(&mut state, || Ok(Some(":watcher".to_owned())), |_| Ok(()));
        assert_eq!(line, Some(watcher_registered_line()));
        assert_eq!(state.registered.as_deref(), Some(":watcher"));
    }

    struct FakePlanner {
        recorded: Arc<Mutex<Vec<String>>>,
    }

    #[zbus::interface(name = "com.omnitiler.Planner1")]
    impl FakePlanner {
        fn queue_world_command(&self, request: String) -> String {
            self.recorded.lock().unwrap().push(request);
            r#"{"v":4,"gen":"gen-1","outcome":"queued","kind":"command","message":""}"#.to_owned()
        }
    }

    #[test]
    fn private_bus_workspace_click_dispatches_exact_queue_envelope() {
        // End to end over a private bus: publish a roster snapshot
        // through the real endpoint, click the rendered workspace row
        // through the served DBusMenu at its incarnation path, and
        // capture the exact envelope a fake planner receives on the
        // real planner name. The legacy shared `/Menu` address stays
        // uncallable on the same incarnation.
        let bus = PrivateBus::start();
        let recorded = Arc::new(Mutex::new(Vec::<String>::new()));
        let planner = bus.session();
        planner
            .object_server()
            .at(
                "/com/omnitiler/Planner",
                FakePlanner {
                    recorded: Arc::clone(&recorded),
                },
            )
            .expect("fake planner registers");
        prove_dispatch_registered(&planner);
        planner
            .request_name_with_flags(
                "com.omnitiler.Planner",
                zbus::fdo::RequestNameFlags::DoNotQueue.into(),
            )
            .expect("fake planner acquires the planner name");
        let holder = bus.session();
        holder
            .request_name_with_flags(
                super::super::KWIN_SERVICE,
                zbus::fdo::RequestNameFlags::DoNotQueue.into(),
            )
            .expect("holder acquires the KWin name");
        let serving = bus.session();
        let (auth, messages) = super::super::auth::arm(&serving).expect("arm serving connection");
        let serving_unique = serving
            .unique_name()
            .map(|name| name.to_string())
            .expect("serving connection has a unique name");
        let menu_path = crate::tray::menu_object_path_for(&serving_unique);
        let endpoint = super::super::TrayEndpoint::new_with_menu_path(None, menu_path.clone())
            .with_serving_auth(Arc::clone(&auth));
        let projection = endpoint.projection();
        assert_eq!(projection.menu_path(), menu_path.as_str());
        let watcher_owner = Arc::new(Mutex::new(WatcherState::default()));
        let _observer = super::spawn_tray_observer(
            &serving,
            messages,
            endpoint.clone(),
            Arc::clone(&auth),
            Some(serving_unique),
            Arc::clone(&watcher_owner),
        )
        .expect("spawn drainer");
        super::super::auth::subscribe_owner_changes(&serving).expect("subscribe owner changes");
        assert!(!super::super::auth::capture_kwin_baseline(&serving, &auth));
        let baseline_owner = auth.latest_owner().expect("baseline captured");
        endpoint.owner_changed(baseline_owner.as_deref());
        let acquired =
            super::register_tray_objects_and_request_name(&serving, &endpoint, &projection, &auth)
                .expect("startup registration succeeds");
        assert_eq!(acquired, super::NameAcquire::Acquired);

        let roster_json = r#"{"generation":"gen-1","revision":"7","outputs":[{"key":"out-a","origin":[0,0],"primary":true,"workspaces":[{"id":"wl-1","ordinal":1,"active":true,"spare":false,"selectable":true,"occupancyUnknown":false},{"id":"wl-2","ordinal":2,"active":false,"spare":true,"selectable":true,"occupancyUnknown":false}]}]}"#;
        holder
            .call_method(
                Some(super::super::SERVICE),
                super::super::OBJECT,
                Some(super::super::INTERFACE),
                super::super::METHOD,
                &(
                    super::super::TRAY_SCHEMA,
                    "alpha",
                    0,
                    true,
                    "out-a",
                    "ws-1",
                    true,
                    true,
                    roster_json,
                ),
            )
            .expect("roster publish accepted");

        let menu = projection.menu();
        let workspace_id = menu
            .layout()
            .children
            .iter()
            .find_map(|child| {
                let (id, properties, _children) = child
                    .downcast_ref::<(
                        i32,
                        std::collections::HashMap<String, zbus::zvariant::OwnedValue>,
                        Vec<zbus::zvariant::OwnedValue>,
                    )>()
                    .ok()?;
                if properties
                    .get("label")
                    .and_then(|value| value.downcast_ref::<String>().ok())
                    .is_some_and(|label| label == "Workspace 2 (spare)")
                {
                    Some(id)
                } else {
                    None
                }
            })
            .expect("workspace 2 row rendered");
        assert!(workspace_id >= crate::tray::FIRST_DYNAMIC_MENU_ID);

        holder
            .call_method(
                Some(super::super::SERVICE),
                menu_path.as_str(),
                Some("com.canonical.dbusmenu"),
                "GetLayout",
                &(0, -1, Vec::<String>::new()),
            )
            .expect("GetLayout answered at the incarnation path");
        assert!(
            holder
                .call_method(
                    Some(super::super::SERVICE),
                    "/Menu",
                    Some("com.canonical.dbusmenu"),
                    "GetLayout",
                    &(0, -1, Vec::<String>::new()),
                )
                .is_err(),
            "legacy shared /Menu path must stay uncallable"
        );

        let data: zbus::zvariant::OwnedValue = zbus::zvariant::Value::from(String::new())
            .try_into()
            .expect("event data owned");
        holder
            .call_method(
                Some(super::super::SERVICE),
                menu_path.as_str(),
                Some("com.canonical.dbusmenu"),
                "Event",
                &(workspace_id, "clicked", data, 0_u32),
            )
            .expect("workspace click queues the selection");

        let recorded = recorded.lock().unwrap();
        assert_eq!(recorded.len(), 1, "exactly one planner command");
        let parsed: serde_json::Value = serde_json::from_str(&recorded[0]).unwrap();
        assert_eq!(
            parsed,
            serde_json::json!({
                "v": 4,
                "gen": "gen-1",
                "client": "omnitiler-kde-tray",
                "clientCmd": "1",
                "command": {"op": "select-workspace", "out": "out-a", "ws": "wl-2"},
                "rendererInput": {
                    "rev": "7",
                    "target": {"kind": "workspace", "out": "out-a", "ws": "wl-2"}
                }
            })
        );
    }

    #[test]
    fn private_bus_second_request_surfaces_name_taken() {
        // End-to-end proof of the zbus 5.19 behavior the single-instance
        // path depends on: a taken `DoNotQueue` name arrives as
        // `Err(NameTaken)`, and only that error maps to exit 0.
        let bus = PrivateBus::start();
        let first = bus.session();
        first
            .request_name_with_flags(
                super::super::SERVICE,
                zbus::fdo::RequestNameFlags::DoNotQueue.into(),
            )
            .expect("first holder acquires the tray name");
        let second = bus.session();
        let taken = second.request_name_with_flags(
            super::super::SERVICE,
            zbus::fdo::RequestNameFlags::DoNotQueue.into(),
        );
        assert!(
            matches!(&taken, Err(zbus::Error::NameTaken)),
            "zbus must surface a taken DoNotQueue name as Err(NameTaken), got: {taken:?}"
        );
        assert_eq!(
            super::classify_name_request(taken),
            Ok(super::NameAcquire::Taken)
        );
    }

    #[test]
    fn kwin_signal_application_converges_in_receive_order() {
        // Ordered payload fold on the serving connection: acquire/release/
        // acquire converges to the final owner at quiescence (positions are
        // bus-ordered, so no stale replay can wedge the epoch), and a real
        // loss clears it fail-closed.
        let bus = PrivateBus::start();
        let serving = bus.session();
        let (auth, messages) = super::super::auth::arm(&serving).expect("arm serving connection");
        let endpoint = super::super::TrayEndpoint::new(None).with_serving_auth(Arc::clone(&auth));
        let watcher_owner = Arc::new(Mutex::new(WatcherState::default()));
        let our_unique = serving
            .unique_name()
            .map(|name| name.to_string())
            .expect("serving connection has a unique name");
        let observer = super::spawn_tray_observer(
            &serving,
            messages,
            endpoint.clone(),
            Arc::clone(&auth),
            Some(our_unique),
            Arc::clone(&watcher_owner),
        )
        .expect("spawn drainer");
        super::super::auth::subscribe_owner_changes(&serving).expect("subscribe owner changes");
        assert!(!super::super::auth::capture_kwin_baseline(&serving, &auth));
        let h1 = bus.session();
        h1.request_name_with_flags(
            super::super::KWIN_SERVICE,
            zbus::fdo::RequestNameFlags::DoNotQueue.into(),
        )
        .expect("holder one acquires the KWin name");
        drop(h1);
        let h2 = bus.session();
        let start = std::time::Instant::now();
        loop {
            match h2.request_name_with_flags(
                super::super::KWIN_SERVICE,
                zbus::fdo::RequestNameFlags::DoNotQueue.into(),
            ) {
                Ok(_) => break,
                Err(_) if start.elapsed() < std::time::Duration::from_secs(5) => {
                    std::thread::sleep(std::time::Duration::from_millis(25));
                }
                Err(error) => panic!("holder two never acquires the KWin name: {error:?}"),
            }
        }
        let h2_unique = h2
            .unique_name()
            .map(|name| name.to_string())
            .expect("holder two has a unique name");
        let converged = |endpoint: &super::super::TrayEndpoint,
                         auth: &super::super::auth::TrayAuth| {
            auth.latest_owner() == Some(Some(h2_unique.clone()))
                && super::super::lock_tray_state(&endpoint.state)
                    .owner
                    .as_deref()
                    == Some(h2_unique.as_str())
        };
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !converged(&endpoint, &auth) && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(converged(&endpoint, &auth), "drainer must converge to h2");
        // Lifetime freshness: far-future views stay current while the epoch
        // and snapshot stand (no elapsed expiry, no heartbeat needed).
        let (result, _) = endpoint.publish_authenticated_snapshot(
            &h2_unique,
            super::super::TRAY_SCHEMA,
            super::super::Snapshot {
                generation: "alpha".to_owned(),
                revision: 0,
                enabled: true,
                current_output: String::new(),
                current_scope: String::new(),
                tiled: true,
                default_tiled: true,
                roster: None,
            },
        );
        result.unwrap();
        assert!(
            super::super::lock_tray_state(&endpoint.state)
                .view(u64::MAX / 2)
                .current
        );
        h2.release_name(super::super::KWIN_SERVICE)
            .expect("holder two releases the KWin name");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while super::super::lock_tray_state(&endpoint.state)
            .owner
            .is_some()
            && std::time::Instant::now() < deadline
        {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(super::super::lock_tray_state(&endpoint.state).owner, None);
        assert!(
            !super::super::lock_tray_state(&endpoint.state)
                .view(0)
                .current
        );
        observer.shutdown();
    }

    #[test]
    fn private_bus_first_publish_snapshot_immediately_after_startup_name_publication() {
        // Regression for the post-build dispatch race: `at` registers
        // the dispatch channel asynchronously, so publishing the tray
        // name first would leave the first `PublishSnapshot`
        // undispatched forever. The holder subscribes to the tray's
        // `NameOwnerChanged` and publishes immediately when the
        // acquisition arrives — before startup returns — so no
        // post-publication scheduling gap can hide the race. A
        // watchdog turns a never-dispatched call into a failure
        // instead of a hang.
        let bus = PrivateBus::start();
        let holder = bus.session();
        holder
            .request_name_with_flags(
                super::super::KWIN_SERVICE,
                zbus::fdo::RequestNameFlags::DoNotQueue.into(),
            )
            .expect("holder acquires the KWin name");
        let holder_unique = holder
            .unique_name()
            .map(|name| name.to_string())
            .expect("holder has a unique name");
        let serving = bus.session();
        let (auth, messages) = super::super::auth::arm(&serving).expect("arm serving connection");
        let endpoint = super::super::TrayEndpoint::new(None).with_serving_auth(Arc::clone(&auth));
        let projection = endpoint.projection();
        let watcher_owner = Arc::new(Mutex::new(WatcherState::default()));
        let our_unique = serving
            .unique_name()
            .map(|name| name.to_string())
            .expect("serving connection has a unique name");
        let observer = super::spawn_tray_observer(
            &serving,
            messages,
            endpoint.clone(),
            Arc::clone(&auth),
            Some(our_unique),
            Arc::clone(&watcher_owner),
        )
        .expect("spawn drainer");
        super::super::auth::subscribe_owner_changes(&serving).expect("subscribe owner changes");
        assert!(!super::super::auth::capture_kwin_baseline(&serving, &auth));
        // Apply the startup baseline exactly as `run` does, so the
        // cached epoch is the holder before the first publish.
        let baseline_owner = auth.latest_owner().expect("baseline captured");
        endpoint.owner_changed(baseline_owner.as_deref());
        assert_eq!(
            super::super::lock_tray_state(&endpoint.state)
                .owner
                .as_deref(),
            Some(holder_unique.as_str())
        );
        // Arm the holder before startup so the publisher reacts to the
        // acquisition signal, not to a later readiness query.
        let messages = zbus::blocking::MessageIterator::from(&holder);
        super::super::auth::subscribe_owner_changes(&holder)
            .expect("subscribe publisher before startup");
        let (reply_tx, reply_rx) = std::sync::mpsc::channel();
        // Keep the KWin name owned until the view is read: losing it
        // would correctly clear the snapshot under test.
        let holder_alive = holder.clone();
        thread::spawn(move || {
            let result = (|| -> Result<(), String> {
                let mut acquired = false;
                for message in messages {
                    let message =
                        message.map_err(|error| format!("holder stream failed: {error:?}"))?;
                    if super::super::auth::is_name_owner_changed_signal(&message)
                        && let Ok((name, _old, new)) =
                            message.body().deserialize::<(String, String, String)>()
                        && name == super::super::SERVICE
                        && !new.is_empty()
                        && new != super::super::NAME_HAS_NO_OWNER
                    {
                        acquired = true;
                        break;
                    }
                }
                if !acquired {
                    return Err("holder stream ended before tray acquisition".to_owned());
                }
                holder
                    .call_method(
                        Some(super::super::SERVICE),
                        super::super::OBJECT,
                        Some(super::super::INTERFACE),
                        super::super::METHOD,
                        &(
                            super::super::TRAY_SCHEMA,
                            "alpha",
                            0,
                            true,
                            "",
                            "",
                            true,
                            true,
                            "null",
                        ),
                    )
                    .map(|_| ())
                    .map_err(|error| format!("first PublishSnapshot failed: {error:?}"))
            })();
            let _ = reply_tx.send(result);
        });
        let acquired =
            super::register_tray_objects_and_request_name(&serving, &endpoint, &projection, &auth)
                .expect("startup registration and name publication succeed");
        assert_eq!(acquired, super::NameAcquire::Acquired);
        let first_publish = reply_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("first PublishSnapshot must be dispatched and answered, not hung");
        first_publish.expect("first PublishSnapshot must be accepted");
        let view = super::super::lock_tray_state(&endpoint.state).view(0);
        drop(holder_alive);
        assert!(view.current, "first publication must activate the tray");
        assert_eq!(
            view.snapshot.map(|snapshot| snapshot.generation),
            Some("alpha".to_owned())
        );
        observer.shutdown();
    }

    #[test]
    fn startup_reconfigure_message_shape_is_kwin_no_reply() {
        // Shape only: tests must never send this (a real send reloads KWin
        // configuration). The production path sends exactly one, after
        // service-name acquisition.
        let message = super::request_kwin_reconfigure_message().expect("message builds");
        let header = message.header();
        assert_eq!(header.message_type(), zbus::message::Type::MethodCall);
        assert_eq!(header.path().expect("path").as_str(), "/KWin");
        assert_eq!(
            header.interface().expect("interface").as_str(),
            "org.kde.KWin"
        );
        assert_eq!(header.member().expect("member").as_str(), "reconfigure");
        assert_eq!(
            header.destination().expect("destination").as_str(),
            "org.kde.KWin"
        );
        assert!(
            header
                .primary()
                .flags()
                .contains(zbus::message::Flags::NoReplyExpected),
            "startup seeding must be fire-and-forget"
        );
    }
}
