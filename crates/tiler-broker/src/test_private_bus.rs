//! Test-only private D-Bus daemon fixture for hermetic planner tests.
//!
//! Everything runs on a throwaway unix socket: no host session bus contact, no
//! KWin, no mutation outside the fixture's temp dir. `devenv` ships `dbus`, so
//! the fixture fails closed when it cannot start instead of silently skipping
//! coverage on Linux CI.

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use zbus::Message;
use zbus::blocking::{Connection, MessageIterator};
use zbus::message::Type as MessageType;

/// Resolve the session configuration shipped with the `dbus-daemon` that
/// PATH selects. A daemon built against `/etc/dbus-1/session.conf` cannot
/// start on hosts that only install the config under `/usr/share` (the
/// Ubuntu 26.04 runner does exactly that), so pass the packaged sibling
/// config explicitly instead of relying on the host default.
fn packaged_session_config() -> Option<PathBuf> {
    for dir in std::env::split_paths(&std::env::var_os("PATH")?) {
        let candidate = dir.join("dbus-daemon");
        if !std::fs::metadata(&candidate)
            .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
        {
            continue;
        }
        let resolved = std::fs::canonicalize(candidate).ok()?;
        let prefix = resolved.parent()?.parent()?;
        let config = prefix.join("share/dbus-1/session.conf");
        return config.is_file().then_some(config);
    }
    None
}

/// Throwaway private bus for hermetic tests.
pub(crate) struct PrivateBus {
    child: Child,
    socket_dir: PathBuf,
    address: String,
    log_path: PathBuf,
}

impl PrivateBus {
    /// Starts a private daemon, panicking with its diagnostics when the
    /// fixture is unavailable.
    pub(crate) fn start() -> Self {
        static NEXT_BUS_SEQ: AtomicU64 = AtomicU64::new(0);
        let seq = NEXT_BUS_SEQ.fetch_add(1, Ordering::Relaxed);
        let socket_dir = std::env::temp_dir().join(format!(
            "omnitiler-test-bus-{}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|elapsed| elapsed.as_nanos())
                .unwrap_or_default(),
            seq
        ));
        std::fs::create_dir_all(&socket_dir).unwrap_or_else(|err| {
            panic!(
                "could not create private bus dir {}: {err}",
                socket_dir.display()
            )
        });
        let address = format!("unix:path={}", socket_dir.join("bus.sock").display());
        let log_path = socket_dir.join("dbus-daemon.log");
        let log = std::fs::File::create(&log_path).unwrap_or_else(|err| {
            let _ = std::fs::remove_dir_all(&socket_dir);
            panic!(
                "could not create dbus-daemon log {}: {err}",
                log_path.display()
            )
        });
        let mut command = std::process::Command::new("dbus-daemon");
        match packaged_session_config() {
            Some(config) => {
                command.arg(format!("--config-file={}", config.display()));
            }
            None => {
                command.arg("--session");
            }
        }
        let child = match command
            .arg(format!("--address={address}"))
            .arg("--nofork")
            .arg("--nopidfile")
            .arg("--nosyslog")
            .stdout(Stdio::null())
            .stderr(Stdio::from(log))
            .spawn()
        {
            Ok(child) => child,
            Err(err) => {
                let _ = std::fs::remove_dir_all(&socket_dir);
                panic!("could not start dbus-daemon: {err}");
            }
        };
        Self {
            child,
            socket_dir,
            address,
            log_path,
        }
    }

    /// Connects to the private bus, waiting briefly for daemon startup.
    /// Panics with the daemon's own diagnostics when it never listens.
    ///
    /// Each attempt runs on its own thread under the overall
    /// deadline because a single `zbus` build has no timeout of its
    /// own (connect, authentication, and `Hello` all precede any
    /// `method_timeout`). Connections carry a 60 second method
    /// timeout so later calls on them are bounded too: finite, so a
    /// wedged call fails the test instead of hanging the binary,
    /// but loose enough that a handler doing file I/O on a loaded
    /// single-core runner still answers in time. (2 and even 10
    /// seconds were exceeded there in practice; this bound is an
    /// anti-hang backstop for tests, not a responsiveness check -
    /// the production client keeps its own 2 second limit.)
    pub(crate) fn session(&self) -> Connection {
        const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
        const METHOD_TIMEOUT: Duration = Duration::from_secs(60);
        let deadline = Instant::now() + CONNECT_TIMEOUT;
        loop {
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                let log = std::fs::read_to_string(&self.log_path)
                    .map(|log| log.trim().to_owned())
                    .unwrap_or_default();
                panic!(
                    "private bus connect timed out after {CONNECT_TIMEOUT:?} at {}; dbus-daemon log: {}",
                    self.address,
                    if log.is_empty() {
                        "<empty>"
                    } else {
                        log.as_str()
                    }
                );
            };
            let address = self.address.clone();
            let (sender, receiver) = mpsc::channel();
            std::thread::spawn(move || {
                let result = zbus::blocking::connection::Builder::address(address.as_str())
                    .and_then(|builder| builder.method_timeout(METHOD_TIMEOUT).build());
                let _ = sender.send(result);
            });
            match receiver.recv_timeout(remaining) {
                Ok(Ok(connection)) => return connection,
                Ok(Err(_)) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(25));
                }
                Ok(Err(err)) => {
                    let log = std::fs::read_to_string(&self.log_path)
                        .map(|log| log.trim().to_owned())
                        .unwrap_or_default();
                    panic!(
                        "private bus daemon never listened at {}: {err}; dbus-daemon log: {}",
                        self.address,
                        if log.is_empty() {
                            "<empty>"
                        } else {
                            log.as_str()
                        }
                    );
                }
                Err(_) => {
                    let log = std::fs::read_to_string(&self.log_path)
                        .map(|log| log.trim().to_owned())
                        .unwrap_or_default();
                    panic!(
                        "private bus connect attempt timed out at {}; dbus-daemon log: {}",
                        self.address,
                        if log.is_empty() {
                            "<empty>"
                        } else {
                            log.as_str()
                        }
                    );
                }
            }
        }
    }
}

impl Drop for PrivateBus {
    fn drop(&mut self) {
        let _ = self.child.kill();
        // Bound the wait: a killed daemon exits at once, and one
        // that somehow does not must not hang the test binary.
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match self.child.try_wait() {
                Ok(Some(_)) | Err(_) => break,
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Ok(None) => break,
            }
        }
        let _ = std::fs::remove_dir_all(&self.socket_dir);
    }
}

/// Prove this connection's object-server dispatch is registered by
/// getting our own `Ping` answered, retrying until it is or a
/// deadline passes. Registering an interface with `at` only spawns
/// the dispatch task, which subscribes its match channel
/// asynchronously; a call arriving before that is never broadcast
/// to the dispatch stream and its caller waits forever. Call this
/// after `at` and before requesting the well-known name, mirroring
/// the production serving startup proof. Each attempt is timer
/// cancelled (like production) so a `Ping` sent just before
/// registration does not burn the whole connection method timeout.
pub(crate) fn prove_dispatch_registered(connection: &Connection) {
    use std::task::Poll;
    let unique = connection
        .unique_name()
        .expect("test connection has a unique name")
        .to_string();
    let deadline = Instant::now() + Duration::from_secs(10);
    async_io::block_on(async {
        loop {
            let mut ping = std::pin::pin!(connection.inner().call_method(
                Some(unique.as_str()),
                "/",
                Some("org.freedesktop.DBus.Peer"),
                "Ping",
                &(),
            ));
            let mut attempt = std::pin::pin!(async_io::Timer::after(Duration::from_millis(250)));
            let answered = std::future::poll_fn(|cx| {
                if let Poll::Ready(reply) = ping.as_mut().poll(cx) {
                    return Poll::Ready(Some(reply));
                }
                if attempt.as_mut().poll(cx).is_ready() {
                    return Poll::Ready(None);
                }
                Poll::Pending
            })
            .await;
            match answered {
                Some(Ok(_)) => return,
                Some(Err(_)) | None => {
                    assert!(
                        Instant::now() < deadline,
                        "object-server dispatch never registered on {unique}"
                    );
                }
            }
        }
    });
}

const BARRIER_PATH: &str = "/com/omnitiler/PrivateBusBarrier";
const BARRIER_INTERFACE: &str = "com.omnitiler.PrivateBusBarrier";
const BARRIER_MEMBER: &str = "Barrier";
/// Daemon and planner method calls, planner wakes, and our barrier signal.
/// Each segment filters these messages to the requested observation.
const MONITOR_RULES: &[&str] = &[
    "type='method_call',destination='org.freedesktop.DBus'",
    "type='method_call',destination='com.omnitiler.Planner'",
    "type='signal',path='/com/omnitiler/Planner',\
     interface='com.omnitiler.Planner1',member='WorldWake'",
    "type='signal',path='/com/omnitiler/PrivateBusBarrier',\
     interface='com.omnitiler.PrivateBusBarrier',member='Barrier'",
];

/// Dedicated `BecomeMonitor` connection observing the private bus. Tests use
/// [`BusMonitor::segment`] to close a receive interval with a signal emitted
/// by the serving connection itself: the daemon processes one connection's
/// messages in order, so observing the barrier proves every earlier outgoing
/// call from that connection was already forwarded to this monitor.
pub(crate) struct BusMonitor {
    connection: Option<Connection>,
    messages: Receiver<Message>,
    reader_done: Option<Receiver<()>>,
}

impl BusMonitor {
    pub(crate) fn start(bus: &PrivateBus) -> Self {
        let connection = bus.session();
        // Subscribe before BecomeMonitor so the switch cannot race the
        // iterator's registration.
        let iterator = MessageIterator::from(&connection);
        let (sender, messages) = mpsc::channel();
        let (done_sender, done_receiver) = mpsc::channel();
        std::thread::spawn(move || {
            for message in iterator {
                let Ok(message) = message else {
                    break;
                };
                if sender.send(message).is_err() {
                    break;
                }
            }
            let _ = done_sender.send(());
        });
        connection
            .call_method(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                Some("org.freedesktop.DBus.Monitoring"),
                "BecomeMonitor",
                &(MONITOR_RULES, 0u32),
            )
            .expect("private bus must accept BecomeMonitor for the test observer");
        Self {
            connection: Some(connection),
            messages,
            reader_done: Some(done_receiver),
        }
    }

    /// Emit a barrier from `serving`, then return every daemon method call
    /// forwarded from that connection before the barrier, in bus order.
    pub(crate) fn segment(&self, serving: &Connection, sequence: u64) -> Vec<String> {
        self.segment_with(serving, sequence, |message| {
            let header = message.header();
            if header.destination()?.as_str() != "org.freedesktop.DBus" {
                return None;
            }
            method_member(message)
        })
    }

    /// Emit a barrier from `observed`, then return its daemon and planner
    /// method calls before the barrier, in bus order. Tests use this to count
    /// the client's planner round trips (one `DescribeWorld`, never a
    /// `QueueWorldCommand`/`TakeCommandResult` for the same batch) instead of
    /// inferring them from the reply.
    pub(crate) fn segment_calls(&self, observed: &Connection, sequence: u64) -> Vec<String> {
        self.segment_with(observed, sequence, method_member)
    }

    /// Observe exact wake tuples sent by this server. A server-emitted
    /// barrier makes both positive and negative assertions deterministic.
    fn world_wakes(&self, serving: &Connection, sequence: u64) -> Vec<(String, String, String)> {
        self.segment_with(serving, sequence, |message| {
            let header = message.header();
            (header.message_type() == MessageType::Signal
                && header.path()?.as_str() == crate::planner_service::OBJECT
                && header.interface()?.as_str() == crate::planner_service::INTERFACE
                && header.member()?.as_str() == crate::planner_service::WORLD_WAKE_SIGNAL)
                .then(|| {
                    message
                        .body()
                        .deserialize()
                        .expect("WorldWake has signature sss")
                })
        })
    }

    fn segment_with<T: std::fmt::Debug>(
        &self,
        serving: &Connection,
        sequence: u64,
        select: impl Fn(&Message) -> Option<T>,
    ) -> Vec<T> {
        let serving_unique = serving
            .unique_name()
            .expect("serving connection has a unique bus name")
            .to_string();
        serving
            .emit_signal(
                None::<&str>,
                BARRIER_PATH,
                BARRIER_INTERFACE,
                BARRIER_MEMBER,
                &(sequence,),
            )
            .expect("emit private-bus monitor barrier");
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut calls = Vec::new();
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let message = self.messages.recv_timeout(remaining).unwrap_or_else(|err| {
                panic!(
                    "private-bus monitor missed barrier {sequence}: {err}; \
                     observations from the serving connection: {calls:?}"
                )
            });
            let header = message.header();
            if header.sender().map(|sender| sender.as_str()) != Some(serving_unique.as_str()) {
                continue;
            }
            if header.message_type() == MessageType::Signal
                && header.path().map(|path| path.as_str()) == Some(BARRIER_PATH)
                && header.interface().map(|interface| interface.as_str()) == Some(BARRIER_INTERFACE)
                && header.member().map(|member| member.as_str()) == Some(BARRIER_MEMBER)
            {
                let observed: u64 = message
                    .body()
                    .deserialize()
                    .expect("barrier signal carries its sequence");
                assert_eq!(
                    observed, sequence,
                    "an earlier barrier must never close a later segment"
                );
                return calls;
            }
            if let Some(observation) = select(&message) {
                calls.push(observation);
            }
        }
    }
}

fn method_member(message: &Message) -> Option<String> {
    let header = message.header();
    if header.message_type() != MessageType::MethodCall {
        return None;
    }
    header.member().map(|member| member.as_str().to_owned())
}

impl Drop for BusMonitor {
    fn drop(&mut self) {
        if let Some(connection) = self.connection.take() {
            let _ = connection.close();
        }
        // The reader ends once the closed connection's iterator
        // drains; bound the wait so a wedged reader cannot hang
        // the test binary on the way out.
        if let Some(done) = self.reader_done.take() {
            let _ = done.recv_timeout(Duration::from_secs(5));
        }
    }
}

#[test]
fn world_wake_tuples_and_replay_match_the_bound_replies() {
    use crate::host::Host;
    use crate::planner_service::{INTERFACE, OBJECT, PlannerEndpoint, SERVICE};
    use crate::world_service::{DISCOVERY_METHOD, QUEUE_METHOD, WORLD_METHOD};
    use zbus::blocking::Proxy;

    let bus = PrivateBus::start();
    let server = bus.session();
    server
        .object_server()
        .at(OBJECT, PlannerEndpoint::without_intent_store())
        .expect("register planner");
    prove_dispatch_registered(&server);
    server.request_name(SERVICE).expect("claim planner name");
    let actuator = bus.session();
    actuator
        .request_name(Host::Kde.trusted_owner_name())
        .expect("claim selected compositor name");
    let client = bus.session();
    let actuator_proxy = Proxy::new(&actuator, SERVICE, OBJECT, INTERFACE).expect("actuator proxy");
    let client_proxy = Proxy::new(&client, SERVICE, OBJECT, INTERFACE).expect("client proxy");
    let monitor = BusMonitor::start(&bus);
    let call = |proxy: &Proxy<'_>, method: &str, body: &str| -> String {
        proxy.call(method, &(body,)).expect("planner reply")
    };
    let json = |body: &str| serde_json::from_str::<serde_json::Value>(body).expect("JSON reply");
    let handshake =
        include_str!("../../../test-fixtures/kde-v4-active/migration/handshake.request.json");
    let generation_reply = json(&call(&actuator_proxy, DISCOVERY_METHOD, handshake));
    let generation = generation_reply["gen"].as_str().expect("bound generation");
    let settings =
        include_str!("../../../test-fixtures/kde-v4-active/migration/settings.request.json")
            .replace("world-eval-0", generation);
    assert_eq!(
        json(&call(&actuator_proxy, DISCOVERY_METHOD, &settings))["status"],
        "accepted"
    );

    let seed =
        include_str!("../../../test-fixtures/kde-v4-active/migration/capture-seed-1.envelope.json");
    assert_eq!(
        json(&call(&actuator_proxy, WORLD_METHOD, seed))["kind"],
        "generation-mismatch"
    );
    let seed = seed.replace("world-eval-0", generation);
    let capture = call(&actuator_proxy, WORLD_METHOD, &seed);
    let parsed = json(&capture);
    assert_eq!(parsed["ready"], true);
    let revision = parsed["rev"].as_str().expect("capture revision");
    assert_eq!(call(&actuator_proxy, WORLD_METHOD, &seed), capture);

    let queue = include_str!("../../../test-fixtures/kde-v4-active/migration/queue.request.json")
        .replace("world-eval-0", generation);
    let queued = json(&call(&client_proxy, QUEUE_METHOD, &queue));
    assert_eq!(queued["outcome"], "queued");
    let global = queued["globalCmd"]
        .as_str()
        .expect("filed command sequence");
    assert_eq!(
        json(&call(&client_proxy, QUEUE_METHOD, &queue))["outcome"],
        "duplicate"
    );

    let presentation_wake = (
        generation.to_owned(),
        revision.to_owned(),
        "presentation-updated".to_owned(),
    );
    assert_eq!(
        monitor.world_wakes(&server, 1),
        [
            presentation_wake.clone(),
            presentation_wake,
            (
                generation.to_owned(),
                global.to_owned(),
                "command-queued".to_owned(),
            ),
        ],
    );
}
