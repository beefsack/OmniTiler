//! Linux session-bus [`DaemonControlClient`] over `com.omnitiler.Planner1`.
//!
//! The eight logical operations map onto the named D-Bus methods in
//! `docs/porting/settings-control-plane.md` (Linux session D-Bus table);
//! there is no generic JSON-lines tunnel. `NotifySettingsChanged` is not
//! exposed on this transport and reports
//! [`DaemonControlError::UnsupportedOperation`] without contacting the
//! bus, and Linux capture is always direct, so a successful
//! `BeginCapturePause` reports [`CapturePauseMode::Direct`] (a `relayed`
//! reply token still parses, for forward compatibility).
//!
//! The client speaks only to a configured Unix session bus: the address
//! comes from `DBUS_SESSION_BUS_ADDRESS` (every entry must be a `unix:`
//! transport) or falls back to `$XDG_RUNTIME_DIR/bus`, mirroring the
//! diagnostics reader in the Linux binary. Calls use `NoAutoStart`, so a
//! missing planner name surfaces as an unreachable-daemon `Transport`
//! error instead of an activation attempt. One blocking connection is
//! established lazily on the first call, reused, and dropped after a
//! transport failure so the next call reconnects; a failed call is never
//! silently retried, and calls are serialized so at most one is
//! outstanding on the connection. Each call runs on a worker thread
//! under one deadline covering connection setup and the reply wait;
//! on timeout a reaper thread closes the handed connection clone so
//! the parked worker returns and joins it, and calls fail
//! fast as `Transport` while that abandoned worker is still alive
//! instead of stacking another one.

use super::*;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

const SERVICE: &str = "com.omnitiler.Planner";
const OBJECT_PATH: &str = "/com/omnitiler/Planner";
const INTERFACE: &str = "com.omnitiler.Planner1";

/// Bound for one whole control operation, matching the diagnostics
/// reader in the Linux binary. Every control operation is a short
/// local round trip. The bound is enforced by
/// [`DBusDaemonControlClient::call`] itself because
/// `Proxy::call_with_flags` honours no timeout in `zbus` 5.19: it
/// bypasses the connection path that applies `method_timeout`, and
/// connection setup (connect, authentication, `Hello`) has no
/// timeout either.
const METHOD_TIMEOUT: Duration = Duration::from_secs(2);

/// Health envelope schema written by the broker's `GetHealthSnapshot`.
const HEALTH_SCHEMA_VERSION: u32 = 1;

/// Linux session-bus [`DaemonControlClient`]. See the module docs for the
/// connection and failure model.
pub struct DBusDaemonControlClient {
    address: String,
    connection: Mutex<Option<zbus::blocking::Connection>>,
    call_lock: Mutex<()>,
    /// Set while a timed-out call worker has not been joined yet.
    /// Calls fail fast as `Transport` in that window (see `call`).
    abandoned: Arc<AtomicBool>,
}

impl DBusDaemonControlClient {
    /// Resolve the configured Unix session-bus address (no bus contact)
    /// and prepare a lazily connecting client. Fails with `Transport`
    /// when no usable local session address is configured.
    pub fn connect_default() -> Result<Self, DaemonControlError> {
        let address = local_session_bus_address().ok_or(DaemonControlError::Transport)?;
        Self::connect_at(&address)
    }

    /// Prepare a lazily connecting client for an explicit bus address
    /// (production callers use [`Self::connect_default`]; private-bus
    /// tests pass the fixture address). Only addresses whose every
    /// `;`-separated entry is a `unix:` transport are accepted (the
    /// same check [`local_session_bus_address`] applies to the
    /// configured address); anything else is `InvalidArgument` before
    /// any I/O.
    pub fn connect_at(address: &str) -> Result<Self, DaemonControlError> {
        if !is_unix_session_address(address) {
            return Err(DaemonControlError::InvalidArgument);
        }
        Ok(Self {
            address: address.to_owned(),
            connection: Mutex::new(None),
            call_lock: Mutex::new(()),
            abandoned: Arc::new(AtomicBool::new(false)),
        })
    }

    fn cached_connection(&self) -> Result<Option<zbus::blocking::Connection>, DaemonControlError> {
        let slot = self
            .connection
            .lock()
            .map_err(|_| DaemonControlError::Transport)?;
        Ok(slot
            .as_ref()
            .filter(|connection| !connection.inner().is_closed())
            .cloned())
    }

    fn store_connection(&self, connection: zbus::blocking::Connection) {
        if let Ok(mut slot) = self.connection.lock() {
            *slot = Some(connection);
        }
    }

    fn build_connection(address: &str) -> Result<zbus::blocking::Connection, DaemonControlError> {
        zbus::blocking::connection::Builder::address(address)
            .map_err(|_| DaemonControlError::Transport)?
            .method_timeout(METHOD_TIMEOUT)
            .build()
            .map_err(|_| DaemonControlError::Transport)
    }

    /// Drop the cached connection when it is still the one that just
    /// failed, so the next call reconnects instead of reusing a corpse.
    fn forget_connection(&self, failed: &zbus::blocking::Connection) {
        let Ok(mut slot) = self.connection.lock() else {
            return;
        };
        let same = slot.as_ref().is_some_and(|cached| {
            cached.unique_name().map(|name| name.to_string())
                == failed.unique_name().map(|name| name.to_string())
        });
        if same {
            *slot = None;
        }
    }

    fn call<A, T>(&self, method: &'static str, args: A) -> Result<T, DaemonControlError>
    where
        A: serde::Serialize + zbus::zvariant::Type + Send + 'static,
        T: serde::de::DeserializeOwned + zbus::zvariant::Type + Send + 'static,
    {
        let _call_guard = self
            .call_lock
            .lock()
            .map_err(|_| DaemonControlError::Transport)?;
        if self.abandoned.load(Ordering::SeqCst) {
            // A previous call timed out and its worker has not been
            // joined yet. Fail straight away instead of starting
            // another worker that would park the same way; the
            // reaper below clears this once the worker is joined.
            // This matters because callers repeat: health polls, and
            // capture-lease renewals every 4 seconds while recording.
            return Err(DaemonControlError::Transport);
        }
        let handed = self.cached_connection()?;
        let close_handle = handed.clone();
        let address = self.address.clone();
        let (ready_sender, ready_receiver) = mpsc::channel::<zbus::blocking::Connection>();
        let (done_sender, done_receiver) = mpsc::channel::<(
            Result<T, DaemonControlError>,
            Option<zbus::blocking::Connection>,
        )>();
        let worker_abandoned = Arc::clone(&self.abandoned);
        let deadline = Instant::now() + METHOD_TIMEOUT;
        let handle = thread::Builder::new()
            .name("daemon-control-call".to_owned())
            .spawn(move || {
                let connection = match handed {
                    Some(connection) => connection,
                    None => match Self::build_connection(&address) {
                        Ok(connection) => {
                            // Hand the caller a clone before calling
                            // so a timeout can close the connection
                            // and unpark this worker. If the caller
                            // has already given up (send refused, or
                            // the abandoned flag set), do not start the call.
                            if ready_sender.send(connection.clone()).is_err()
                                || worker_abandoned.load(Ordering::SeqCst)
                            {
                                return;
                            }
                            connection
                        }
                        Err(error) => {
                            let _ = done_sender.send((Err(error), None));
                            return;
                        }
                    },
                };
                let result = Self::call_on(&connection, method, &args);
                let _ = done_sender.send((result, Some(connection)));
            })
            .map_err(|_| DaemonControlError::Transport)?;
        // The deadline covers connection setup and the reply wait
        // alike: take the hand-off first, then the reply, both
        // against the same instant.
        let handed_connection = match close_handle {
            Some(connection) => Some(connection),
            None => {
                let remaining = deadline.checked_duration_since(Instant::now());
                match remaining {
                    Some(remaining) => ready_receiver.recv_timeout(remaining).ok(),
                    None => None,
                }
            }
        };
        let remaining = deadline.checked_duration_since(Instant::now());
        let done = match remaining {
            Some(remaining) => done_receiver.recv_timeout(remaining),
            None => Err(mpsc::RecvTimeoutError::Timeout),
        };
        match done {
            Ok((Ok(reply), Some(connection))) => {
                let _ = handle.join();
                self.store_connection(connection);
                Ok(reply)
            }
            Ok((Err(error), Some(connection))) => {
                let _ = handle.join();
                if error == DaemonControlError::Transport {
                    self.forget_connection(&connection);
                } else {
                    self.store_connection(connection);
                }
                Err(error)
            }
            Ok((Err(error), None)) => {
                let _ = handle.join();
                Err(error)
            }
            Ok((Ok(_), None)) => {
                let _ = handle.join();
                Err(DaemonControlError::Transport)
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                let _ = handle.join();
                Err(DaemonControlError::Transport)
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                // End the abandoned work instead of leaving it
                // parked: flag first (so a worker still building
                // aborts before calling, and repeats fail fast),
                // then a reaper closes the handed connection so a
                // parked reply wait returns, and joins the worker.
                // Neither close nor join runs on this caller (see
                // the reaper spawn below).
                self.abandoned.store(true, Ordering::SeqCst);
                let to_close = handed_connection
                    .or_else(|| ready_receiver.try_recv().ok())
                    .or_else(|| self.cached_connection().ok().flatten());
                if let Some(connection) = &to_close {
                    self.forget_connection(connection);
                }
                // Close and join run on the reaper, never here:
                // close() can block past the deadline. In zbus
                // 5.19, `Connection::send` holds the socket-write
                // lock across the awaited write of the whole
                // message, so a peer that stops reading parks the
                // worker inside that write holding the lock, and
                // `close()` awaits the same lock. The reaper
                // closing first unparks the worker in the normal
                // reply-wait case; if the worker is parked in
                // send, close and join wait with it, the flag stays
                // set, repeats fail fast, and threads stay bounded
                // at one worker plus one reaper per client.
                let abandoned = Arc::clone(&self.abandoned);
                let reaped = thread::Builder::new()
                    .name("daemon-control-reaper".to_owned())
                    .spawn(move || {
                        if let Some(connection) = to_close {
                            let _ = connection.close();
                        }
                        let _ = handle.join();
                        abandoned.store(false, Ordering::SeqCst);
                    })
                    .is_ok();
                if !reaped {
                    // Thread creation failed (exhaustion): starting
                    // more workers would fail the same way, so the
                    // flag deliberately stays set and repeats fail
                    // fast instead of stacking parked workers. A
                    // fresh client recovers.
                    debug_assert!(self.abandoned.load(Ordering::SeqCst));
                }
                Err(DaemonControlError::Transport)
            }
        }
    }

    fn call_on<A, T>(
        connection: &zbus::blocking::Connection,
        method: &'static str,
        args: &A,
    ) -> Result<T, DaemonControlError>
    where
        A: serde::Serialize + zbus::zvariant::Type,
        T: serde::de::DeserializeOwned + zbus::zvariant::Type,
    {
        let proxy = zbus::blocking::Proxy::new(connection, SERVICE, OBJECT_PATH, INTERFACE)
            .map_err(|_| DaemonControlError::Transport)?;
        match proxy.call_with_flags::<_, _, T>(
            method,
            zbus::proxy::MethodFlags::NoAutoStart.into(),
            args,
        ) {
            Ok(Some(reply)) => Ok(reply),
            Ok(None) => Err(DaemonControlError::ProtocolMismatch),
            Err(error) => Err(map_dbus_error(&error)),
        }
    }
}

impl DaemonControlClient for DBusDaemonControlClient {
    fn get_health_snapshot(&self) -> Result<DaemonHealthSnapshot, DaemonControlError> {
        let text: String = self.call("GetHealthSnapshot", ())?;
        parse_health_envelope(&text)
    }

    fn notify_settings_changed(&self, _revision: u64) -> Result<(), DaemonControlError> {
        // Not exposed on Linux: KDE and GNOME use their native settings
        // notifications, so the bus is never contacted for this operation.
        Err(DaemonControlError::UnsupportedOperation)
    }

    fn begin_capture_pause(
        &self,
        client_pid: u32,
        lease_id: NonZeroU64,
        ttl_ms: u32,
    ) -> Result<CapturePauseMode, DaemonControlError> {
        validate_capture_pause_ttl(ttl_ms)?;
        let mode: String = self.call("BeginCapturePause", (client_pid, lease_id.get(), ttl_ms))?;
        parse_capture_pause_mode(&mode)
    }

    fn renew_capture_pause(
        &self,
        lease_id: NonZeroU64,
        ttl_ms: u32,
    ) -> Result<(), DaemonControlError> {
        validate_capture_pause_ttl(ttl_ms)?;
        self.call("RenewCapturePause", (lease_id.get(), ttl_ms))
    }

    fn end_capture_pause(&self, lease_id: NonZeroU64) -> Result<(), DaemonControlError> {
        self.call("EndCapturePause", (lease_id.get(),))
    }

    fn set_log_level(&self, level: ActiveLogLevel) -> Result<ActiveLogLevel, DaemonControlError> {
        let applied: String = self.call("SetLogLevel", (log_level_token(level),))?;
        parse_log_level(&applied)
    }

    fn get_sanitized_world_summary(&self) -> Result<String, DaemonControlError> {
        self.call("GetSanitizedWorldSummary", ())
    }

    fn restore_shortcut_preimage(&self) -> Result<(), DaemonControlError> {
        self.call("RestoreShortcutPreimage", ())
    }
}

/// One reply envelope from `GetHealthSnapshot`: a schema version plus the
/// strict health object. Unknown or duplicate envelope fields reject.
/// The version field's presence is the contract; its value is checked by
/// the probe in [`parse_health_envelope`] before this parse runs.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(dead_code)]
struct HealthEnvelopeV1 {
    schema_version: u32,
    health: DaemonHealthSnapshot,
}

fn parse_health_envelope(text: &str) -> Result<DaemonHealthSnapshot, DaemonControlError> {
    // Probe the schema version first: a future envelope whose health
    // shape no longer matches this client is an unsupported version,
    // not a malformed v1 health object. The full strict parse below
    // still rejects unknown or duplicate fields at every level.
    #[derive(Deserialize)]
    struct HealthSchemaProbe {
        schema_version: u32,
    }
    let probe: HealthSchemaProbe =
        serde_json::from_str(text).map_err(|_| DaemonControlError::ProtocolMismatch)?;
    if probe.schema_version != HEALTH_SCHEMA_VERSION {
        return Err(DaemonControlError::UnsupportedVersion);
    }
    let envelope: HealthEnvelopeV1 =
        serde_json::from_str(text).map_err(|_| DaemonControlError::ProtocolMismatch)?;
    Ok(envelope.health)
}

fn parse_capture_pause_mode(text: &str) -> Result<CapturePauseMode, DaemonControlError> {
    match text {
        "direct" => Ok(CapturePauseMode::Direct),
        "relayed" => Ok(CapturePauseMode::Relayed),
        _ => Err(DaemonControlError::ProtocolMismatch),
    }
}

const fn log_level_token(level: ActiveLogLevel) -> &'static str {
    match level {
        ActiveLogLevel::Info => "info",
        ActiveLogLevel::Debug => "debug",
    }
}

fn parse_log_level(text: &str) -> Result<ActiveLogLevel, DaemonControlError> {
    match text {
        "info" => Ok(ActiveLogLevel::Info),
        "debug" => Ok(ActiveLogLevel::Debug),
        _ => Err(DaemonControlError::ProtocolMismatch),
    }
}

/// Map a D-Bus error name to the closed control error kinds. Planner
/// names map to their kind, the standard invalid-argument name maps to
/// `InvalidArgument`, an unimplemented method is `UnsupportedOperation`,
/// and daemon-routing failures (unknown service/name, disconnected) are
/// the unreachable-daemon `Transport`. Any other method error is a
/// `ProtocolMismatch`: the peer answered, but not in the contract.
fn map_method_error_name(name: &str) -> DaemonControlError {
    match name {
        "org.freedesktop.DBus.Error.InvalidArgs" => DaemonControlError::InvalidArgument,
        "com.omnitiler.Planner1.Unauthorized" => DaemonControlError::Unauthorized,
        "com.omnitiler.Planner1.Unavailable" => DaemonControlError::Unavailable,
        "com.omnitiler.Planner1.StaleLease" => DaemonControlError::StaleLease,
        "com.omnitiler.Planner1.Busy" => DaemonControlError::Busy,
        "com.omnitiler.Planner1.UnsupportedOperation" => DaemonControlError::UnsupportedOperation,
        "com.omnitiler.Planner1.Internal" => DaemonControlError::Internal,
        "org.freedesktop.DBus.Error.UnknownMethod" => DaemonControlError::UnsupportedOperation,
        "org.freedesktop.DBus.Error.ServiceUnknown"
        | "org.freedesktop.DBus.Error.NameHasNoOwner"
        | "org.freedesktop.DBus.Error.Disconnected"
        | "org.freedesktop.DBus.Error.NoServer" => DaemonControlError::Transport,
        _ => DaemonControlError::ProtocolMismatch,
    }
}

fn map_dbus_error(error: &zbus::Error) -> DaemonControlError {
    match error {
        zbus::Error::MethodError(name, ..) => map_method_error_name(name.as_str()),
        _ => DaemonControlError::Transport,
    }
}

/// Exact shape of a usable local session-bus address: at least one
/// `;`-separated entry and every non-empty entry a `unix:` transport.
/// Shared by address resolution and `connect_at` so an explicit address
/// is held to precisely the transports an environment-configured one is.
fn is_unix_session_address(address: &str) -> bool {
    let mut saw_transport = false;
    for entry in address.split(';') {
        if entry.is_empty() {
            continue;
        }
        if !entry.starts_with("unix:") {
            return false;
        }
        saw_transport = true;
    }
    saw_transport
}

/// Only a configured Unix session bus is contacted. `zbus` would
/// otherwise honor a TCP address or an autolaunch policy; the control
/// client must stay on the local session bus.
fn local_session_bus_address() -> Option<String> {
    if let Some(value) = std::env::var_os("DBUS_SESSION_BUS_ADDRESS") {
        let value = value.to_str()?;
        return is_unix_session_address(value).then(|| value.to_owned());
    }
    let runtime = std::env::var("XDG_RUNTIME_DIR").ok()?;
    if !runtime.starts_with('/') {
        return None;
    }
    Some(format!("unix:path={runtime}/bus"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Child, Stdio};
    use std::sync::Mutex as StdMutex;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    #[test]
    fn error_name_mapping_covers_the_closed_kinds() {
        assert_eq!(
            map_method_error_name("org.freedesktop.DBus.Error.InvalidArgs"),
            DaemonControlError::InvalidArgument
        );
        for (name, expected) in [
            (
                "com.omnitiler.Planner1.Unauthorized",
                DaemonControlError::Unauthorized,
            ),
            (
                "com.omnitiler.Planner1.Unavailable",
                DaemonControlError::Unavailable,
            ),
            (
                "com.omnitiler.Planner1.StaleLease",
                DaemonControlError::StaleLease,
            ),
            ("com.omnitiler.Planner1.Busy", DaemonControlError::Busy),
            (
                "com.omnitiler.Planner1.UnsupportedOperation",
                DaemonControlError::UnsupportedOperation,
            ),
            (
                "com.omnitiler.Planner1.Internal",
                DaemonControlError::Internal,
            ),
            (
                "org.freedesktop.DBus.Error.UnknownMethod",
                DaemonControlError::UnsupportedOperation,
            ),
            (
                "org.freedesktop.DBus.Error.ServiceUnknown",
                DaemonControlError::Transport,
            ),
            (
                "org.freedesktop.DBus.Error.NameHasNoOwner",
                DaemonControlError::Transport,
            ),
            (
                "org.freedesktop.DBus.Error.NoServer",
                DaemonControlError::Transport,
            ),
            (
                "org.freedesktop.DBus.Error.Failed",
                DaemonControlError::ProtocolMismatch,
            ),
            (
                "com.omnitiler.Planner1.Surprise",
                DaemonControlError::ProtocolMismatch,
            ),
        ] {
            assert_eq!(map_method_error_name(name), expected, "{name}");
        }
        assert_eq!(
            map_dbus_error(&zbus::Error::Failure("boom".to_owned())),
            DaemonControlError::Transport
        );
    }

    fn sample_envelope(health: &DaemonHealthSnapshot) -> String {
        serde_json::json!({ "schema_version": 1, "health": health }).to_string()
    }

    #[test]
    fn health_envelope_parsing_is_strict() {
        let health = crate::daemon_control::test_support::sample_health();
        let text = sample_envelope(&health);
        assert_eq!(
            parse_health_envelope(&text).expect("valid envelope"),
            health
        );
        // A newer schema is an unsupported version, not a mismatch.
        let future = text.replacen("\"schema_version\":1", "\"schema_version\":2", 1);
        assert_eq!(
            parse_health_envelope(&future),
            Err(DaemonControlError::UnsupportedVersion)
        );
        // Malformed JSON, unknown fields, and a missing health object all
        // reject as protocol mismatches.
        for bad in [
            "not json",
            "{\"schema_version\":1,\"health\":{},\"extra\":true}",
            "{\"schema_version\":1}",
            "{\"schema_version\":\"1\",\"health\":{}}",
            "{\"schema_version\":1,\"schema_version\":1,\"health\":{}}",
        ] {
            assert_eq!(
                parse_health_envelope(bad),
                Err(DaemonControlError::ProtocolMismatch),
                "{bad}"
            );
        }
        assert_eq!(
            parse_capture_pause_mode("direct"),
            Ok(CapturePauseMode::Direct)
        );
        assert_eq!(
            parse_capture_pause_mode("relayed"),
            Ok(CapturePauseMode::Relayed)
        );
        assert_eq!(
            parse_capture_pause_mode("sideways"),
            Err(DaemonControlError::ProtocolMismatch)
        );
        assert_eq!(parse_log_level("debug"), Ok(ActiveLogLevel::Debug));
        assert_eq!(
            parse_log_level("trace"),
            Err(DaemonControlError::ProtocolMismatch)
        );
        assert_eq!(log_level_token(ActiveLogLevel::Info), "info");
    }

    // -- Private-bus fixture (mirrors the broker/omnitiler test buses) --

    fn packaged_session_config() -> Option<std::path::PathBuf> {
        use std::os::unix::fs::PermissionsExt;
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

    type BusBuilderFactory = std::sync::Arc<
        dyn Fn(&str) -> zbus::Result<zbus::blocking::connection::Builder> + Send + Sync,
    >;

    struct PrivateBus {
        child: Child,
        socket_dir: std::path::PathBuf,
        address: String,
        log_path: std::path::PathBuf,
    }

    impl PrivateBus {
        fn start() -> Self {
            static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let socket_dir = std::env::temp_dir().join(format!(
                "omnitiler-settings-test-bus-{}-{}-{}",
                std::process::id(),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|elapsed| elapsed.as_nanos())
                    .unwrap_or_default(),
                seq
            ));
            std::fs::create_dir_all(&socket_dir).expect("create private bus dir");
            let address = format!("unix:path={}", socket_dir.join("bus.sock").display());
            let log_path = socket_dir.join("dbus-daemon.log");
            let log = std::fs::File::create(&log_path).expect("create bus log");
            let mut command = std::process::Command::new("dbus-daemon");
            match packaged_session_config() {
                Some(config) => {
                    command.arg(format!("--config-file={}", config.display()));
                }
                None => {
                    command.arg("--session");
                }
            }
            let child = command
                .arg(format!("--address={address}"))
                .arg("--nofork")
                .arg("--nopidfile")
                .arg("--nosyslog")
                .stdout(Stdio::null())
                .stderr(Stdio::from(log))
                .spawn()
                .unwrap_or_else(|err| panic!("could not start dbus-daemon: {err}"));
            Self {
                child,
                socket_dir,
                address,
                log_path,
            }
        }

        /// Connect to the private bus within one overall deadline.
        ///
        /// Each attempt runs on its own thread because a single
        /// `zbus` connection build has no timeout of its own: the
        /// connect, authentication, and `Hello` exchange complete
        /// before any `method_timeout` exists. The receive deadline
        /// bounds the attempt either way; an attempt that outlives it
        /// stays parked in its build until the bus dies in `Drop`,
        /// which closes its socket. `make_builder` is called once per
        /// attempt with the bus address.
        fn connect(&self, make_builder: BusBuilderFactory) -> zbus::blocking::Connection {
            // 10 seconds, not 3: on a loaded single-core runner the
            // daemon startup plus build can exceed 3 seconds. The
            // bound still fails the test instead of hanging it.
            const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
            let deadline = Instant::now() + CONNECT_TIMEOUT;
            loop {
                let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                    let log = std::fs::read_to_string(&self.log_path)
                        .map(|log| log.trim().to_owned())
                        .unwrap_or_default();
                    panic!(
                        "private bus connect timed out after {CONNECT_TIMEOUT:?} at {}; log: {}",
                        self.address,
                        if log.is_empty() {
                            "<empty>"
                        } else {
                            log.as_str()
                        }
                    );
                };
                let address = self.address.clone();
                let make_builder = std::sync::Arc::clone(&make_builder);
                let (sender, receiver) = std::sync::mpsc::channel();
                std::thread::spawn(move || {
                    let result = make_builder(&address)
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
                            "private bus connect failed at {}: {err}; log: {}",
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
                            "private bus connect attempt timed out at {}; log: {}",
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
            // Bound the wait: a killed daemon exits at once, and a
            // daemon that somehow does not must not hang the test
            // binary on the way out.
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

    // -- Fake planner service --

    #[derive(Debug)]
    struct FakeError {
        name: &'static str,
    }

    impl zbus::DBusError for FakeError {
        fn create_reply(
            &self,
            call: &zbus::message::Header<'_>,
        ) -> zbus::Result<zbus::message::Message> {
            zbus::message::Message::error(call, self.name())?.build(&())
        }

        fn name(&self) -> zbus::names::ErrorName<'_> {
            zbus::names::ErrorName::from_static_str_unchecked(self.name)
        }

        fn description(&self) -> Option<&str> {
            None
        }
    }

    #[derive(Default)]
    struct FakeState {
        health: StdMutex<String>,
        summary: StdMutex<String>,
        begin_mode: StdMutex<String>,
        set_level_reply: StdMutex<String>,
        // (method, error name) the fake should fail with, if any.
        fail: StdMutex<Option<(&'static str, &'static str)>>,
        begins: StdMutex<Vec<(u32, u64, u32)>>,
        renews: StdMutex<Vec<(u64, u32)>>,
        ends: StdMutex<Vec<u64>>,
        set_levels: StdMutex<Vec<String>>,
        restores: StdMutex<u32>,
        notifies: StdMutex<u32>,
    }

    impl FakeState {
        fn fail_for(&self, method: &'static str) -> Option<FakeError> {
            let fail = *self.fail.lock().expect("fake state lock");
            match fail {
                Some((want, name)) if want == method => Some(FakeError { name }),
                _ => None,
            }
        }
    }

    struct FakePlanner {
        state: std::sync::Arc<FakeState>,
    }

    #[zbus::interface(name = "com.omnitiler.Planner1")]
    impl FakePlanner {
        #[zbus(name = "GetHealthSnapshot")]
        fn get_health_snapshot(&self) -> Result<String, FakeError> {
            if let Some(error) = self.state.fail_for("GetHealthSnapshot") {
                return Err(error);
            }
            Ok(self.state.health.lock().expect("fake state lock").clone())
        }

        #[zbus(name = "BeginCapturePause")]
        fn begin_capture_pause(
            &self,
            client_pid: u32,
            lease_id: u64,
            ttl_ms: u32,
        ) -> Result<String, FakeError> {
            if let Some(error) = self.state.fail_for("BeginCapturePause") {
                return Err(error);
            }
            self.state
                .begins
                .lock()
                .expect("fake state lock")
                .push((client_pid, lease_id, ttl_ms));
            Ok(self
                .state
                .begin_mode
                .lock()
                .expect("fake state lock")
                .clone())
        }

        #[zbus(name = "RenewCapturePause")]
        fn renew_capture_pause(&self, lease_id: u64, ttl_ms: u32) -> Result<(), FakeError> {
            if let Some(error) = self.state.fail_for("RenewCapturePause") {
                return Err(error);
            }
            self.state
                .renews
                .lock()
                .expect("fake state lock")
                .push((lease_id, ttl_ms));
            Ok(())
        }

        #[zbus(name = "EndCapturePause")]
        fn end_capture_pause(&self, lease_id: u64) -> Result<(), FakeError> {
            if let Some(error) = self.state.fail_for("EndCapturePause") {
                return Err(error);
            }
            self.state
                .ends
                .lock()
                .expect("fake state lock")
                .push(lease_id);
            Ok(())
        }

        #[zbus(name = "SetLogLevel")]
        fn set_log_level(&self, level: String) -> Result<String, FakeError> {
            if let Some(error) = self.state.fail_for("SetLogLevel") {
                return Err(error);
            }
            self.state
                .set_levels
                .lock()
                .expect("fake state lock")
                .push(level);
            Ok(self
                .state
                .set_level_reply
                .lock()
                .expect("fake state lock")
                .clone())
        }

        #[zbus(name = "GetSanitizedWorldSummary")]
        fn get_sanitized_world_summary(&self) -> Result<String, FakeError> {
            if let Some(error) = self.state.fail_for("GetSanitizedWorldSummary") {
                return Err(error);
            }
            Ok(self.state.summary.lock().expect("fake state lock").clone())
        }

        #[zbus(name = "RestoreShortcutPreimage")]
        fn restore_shortcut_preimage(&self) -> Result<(), FakeError> {
            if let Some(error) = self.state.fail_for("RestoreShortcutPreimage") {
                return Err(error);
            }
            *self.state.restores.lock().expect("fake state lock") += 1;
            Ok(())
        }

        #[zbus(name = "NotifySettingsChanged")]
        fn notify_settings_changed(&self, _revision: u64) -> Result<(), FakeError> {
            *self.state.notifies.lock().expect("fake state lock") += 1;
            Ok(())
        }
    }

    fn serve_fake(
        bus: &PrivateBus,
        state: std::sync::Arc<FakeState>,
    ) -> zbus::blocking::Connection {
        // Build the fake through the builder instead of registering
        // it after connecting: `serve_at` completes connection setup
        // only once the object-server dispatch channel is subscribed
        // and the interface is in place, and the name is requested
        // after that, inside the same bounded build. Registering
        // afterwards with `at` raced the first client call: a call
        // that reached the socket reader before the dispatch channel
        // subscribed was skipped and its serial never answered.
        bus.connect(std::sync::Arc::new(move |address: &str| {
            zbus::blocking::connection::Builder::address(address)?
                .serve_at(
                    OBJECT_PATH,
                    FakePlanner {
                        state: state.clone(),
                    },
                )?
                .name(SERVICE)
        }))
    }

    fn lease(value: u64) -> NonZeroU64 {
        NonZeroU64::new(value).expect("test lease is nonzero")
    }

    #[test]
    fn dbus_client_maps_every_method_on_a_private_bus() {
        let bus = PrivateBus::start();
        let health = crate::daemon_control::test_support::sample_health();
        let state = std::sync::Arc::new(FakeState {
            health: StdMutex::new(sample_envelope(&health)),
            summary: StdMutex::new("{\"schema_version\":1}".to_owned()),
            begin_mode: StdMutex::new("direct".to_owned()),
            set_level_reply: StdMutex::new("debug".to_owned()),
            ..FakeState::default()
        });
        let _server = serve_fake(&bus, state.clone());
        let client = DBusDaemonControlClient::connect_at(&bus.address).expect("client ctor");

        assert_eq!(client.get_health_snapshot().expect("health call"), health);
        assert_eq!(
            client.begin_capture_pause(4242, lease(7), 5_000),
            Ok(CapturePauseMode::Direct)
        );
        assert_eq!(
            state.begins.lock().expect("fake state lock").as_slice(),
            &[(4242, 7, 5_000)]
        );
        // An out-of-range TTL is refused client-side; the bus sees nothing.
        assert_eq!(
            client.begin_capture_pause(4242, lease(7), 0),
            Err(DaemonControlError::InvalidArgument)
        );
        assert_eq!(state.begins.lock().expect("fake state lock").len(), 1);
        assert_eq!(client.renew_capture_pause(lease(7), 2_500), Ok(()));
        assert_eq!(
            state.renews.lock().expect("fake state lock").as_slice(),
            &[(7, 2_500)]
        );
        assert_eq!(
            client.renew_capture_pause(lease(7), 10_001),
            Err(DaemonControlError::InvalidArgument)
        );
        assert_eq!(client.end_capture_pause(lease(7)), Ok(()));
        assert_eq!(state.ends.lock().expect("fake state lock").as_slice(), &[7]);
        assert_eq!(
            client.set_log_level(ActiveLogLevel::Debug),
            Ok(ActiveLogLevel::Debug)
        );
        assert_eq!(
            state.set_levels.lock().expect("fake state lock").as_slice(),
            &["debug".to_owned()]
        );
        assert_eq!(
            client.get_sanitized_world_summary().expect("summary call"),
            "{\"schema_version\":1}"
        );
        assert_eq!(client.restore_shortcut_preimage(), Ok(()));
        assert_eq!(*state.restores.lock().expect("fake state lock"), 1);
        // Notify is unsupported on Linux and never reaches the bus, even
        // though this fake would answer it.
        assert_eq!(
            client.notify_settings_changed(9),
            Err(DaemonControlError::UnsupportedOperation)
        );
        assert_eq!(*state.notifies.lock().expect("fake state lock"), 0);
    }

    #[test]
    fn dbus_client_maps_planner_errors_and_rejects_malformed_replies() {
        let bus = PrivateBus::start();
        let state = std::sync::Arc::new(FakeState::default());
        let _server = serve_fake(&bus, state.clone());
        let client = DBusDaemonControlClient::connect_at(&bus.address).expect("client ctor");

        let fail = |method: &'static str, name: &'static str| {
            *state.fail.lock().expect("fake state lock") = Some((method, name));
        };
        fail("GetHealthSnapshot", "com.omnitiler.Planner1.Unauthorized");
        assert_eq!(
            client.get_health_snapshot(),
            Err(DaemonControlError::Unauthorized)
        );
        fail("SetLogLevel", "org.freedesktop.DBus.Error.InvalidArgs");
        assert_eq!(
            client.set_log_level(ActiveLogLevel::Info),
            Err(DaemonControlError::InvalidArgument)
        );
        fail(
            "GetSanitizedWorldSummary",
            "com.omnitiler.Planner1.Unavailable",
        );
        assert_eq!(
            client.get_sanitized_world_summary(),
            Err(DaemonControlError::Unavailable)
        );
        fail("RenewCapturePause", "com.omnitiler.Planner1.StaleLease");
        assert_eq!(
            client.renew_capture_pause(lease(3), 100),
            Err(DaemonControlError::StaleLease)
        );
        fail("BeginCapturePause", "com.omnitiler.Planner1.Busy");
        assert_eq!(
            client.begin_capture_pause(1, lease(3), 100),
            Err(DaemonControlError::Busy)
        );
        *state.fail.lock().expect("fake state lock") = None;

        // Malformed reply payloads are protocol mismatches, never values.
        *state.health.lock().expect("fake state lock") = "not json".to_owned();
        assert_eq!(
            client.get_health_snapshot(),
            Err(DaemonControlError::ProtocolMismatch)
        );
        *state.health.lock().expect("fake state lock") =
            "{\"schema_version\":2,\"health\":{}}".to_owned();
        assert_eq!(
            client.get_health_snapshot(),
            Err(DaemonControlError::UnsupportedVersion)
        );
        *state.begin_mode.lock().expect("fake state lock") = "sideways".to_owned();
        assert_eq!(
            client.begin_capture_pause(1, lease(3), 100),
            Err(DaemonControlError::ProtocolMismatch)
        );
        *state.set_level_reply.lock().expect("fake state lock") = "trace".to_owned();
        assert_eq!(
            client.set_log_level(ActiveLogLevel::Info),
            Err(DaemonControlError::ProtocolMismatch)
        );
    }

    #[test]
    fn dbus_client_reports_a_missing_bus_as_transport() {
        let missing = std::env::temp_dir().join(format!(
            "omnitiler-settings-test-no-bus-{}.sock",
            std::process::id()
        ));
        let address = format!("unix:path={}", missing.display());
        let client = DBusDaemonControlClient::connect_at(&address).expect("client ctor");
        assert_eq!(
            client.get_health_snapshot(),
            Err(DaemonControlError::Transport)
        );
        // A non-Unix address is refused before any I/O.
        assert!(matches!(
            DBusDaemonControlClient::connect_at("tcp:host=127.0.0.1,port=9"),
            Err(DaemonControlError::InvalidArgument)
        ));
        assert_eq!(
            DBusDaemonControlClient::connect_at("").map(|_| ()),
            Err(DaemonControlError::InvalidArgument)
        );
    }

    #[test]
    fn connect_at_holds_every_entry_to_unix() {
        // Construction only (no I/O): an all-unix multi-entry address
        // is accepted exactly as address resolution would accept it.
        assert!(is_unix_session_address("unix:path=/a;unix:path=/b"));
        assert!(DBusDaemonControlClient::connect_at("unix:path=/a;unix:path=/b").is_ok());
        // One non-unix entry anywhere refuses the whole address, as
        // does an address with no transport entry at all.
        for address in [
            "unix:path=/a;tcp:host=127.0.0.1,port=9",
            "tcp:host=127.0.0.1,port=9;unix:path=/a",
            "",
            ";",
        ] {
            assert!(
                !is_unix_session_address(address),
                "accepted non-unix session address: {address:?}"
            );
            assert_eq!(
                DBusDaemonControlClient::connect_at(address).map(|_| ()),
                Err(DaemonControlError::InvalidArgument),
                "connect_at accepted: {address:?}"
            );
        }
    }

    #[test]
    fn dbus_client_reports_an_unowned_planner_name_as_transport() {
        let bus = PrivateBus::start();
        // No fake claims com.omnitiler.Planner on this bus.
        let client = DBusDaemonControlClient::connect_at(&bus.address).expect("client ctor");
        assert_eq!(
            client.get_health_snapshot(),
            Err(DaemonControlError::Transport)
        );
    }

    // -- A service that never answers --

    type Gate = std::sync::Arc<(StdMutex<bool>, std::sync::Condvar)>;
    type Entered = std::sync::Arc<std::sync::atomic::AtomicUsize>;

    /// Health service that parks inside the method until the gate
    /// opens. `entered` counts how many calls reached the handler:
    /// every timed-out client call that was not failed fast locally
    /// adds one.
    struct BlockingPlanner {
        gate: Gate,
        entered: Entered,
        health_text: String,
    }

    #[zbus::interface(name = "com.omnitiler.Planner1")]
    impl BlockingPlanner {
        #[zbus(name = "GetHealthSnapshot")]
        fn get_health_snapshot(&self) -> Result<String, FakeError> {
            self.entered
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let (lock, condvar) = &*self.gate;
            let mut answered = lock.lock().expect("blocking planner gate lock");
            while !*answered {
                answered = condvar.wait(answered).expect("blocking planner gate wait");
            }
            Ok(self.health_text.clone())
        }
    }

    fn serve_blocking(
        bus: &PrivateBus,
        gate: Gate,
        entered: Entered,
        health_text: String,
    ) -> zbus::blocking::Connection {
        bus.connect(std::sync::Arc::new(move |address: &str| {
            zbus::blocking::connection::Builder::address(address)?
                .serve_at(
                    OBJECT_PATH,
                    BlockingPlanner {
                        gate: gate.clone(),
                        entered: entered.clone(),
                        health_text: health_text.clone(),
                    },
                )?
                .name(SERVICE)
        }))
    }

    fn blocking_setup() -> (PrivateBus, Gate, Entered, DaemonHealthSnapshot) {
        let gate = std::sync::Arc::new((StdMutex::new(false), std::sync::Condvar::new()));
        let entered = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let health = crate::daemon_control::test_support::sample_health();
        let bus = PrivateBus::start();
        (bus, gate, entered, health)
    }

    #[test]
    fn never_answering_service_times_out_as_transport() {
        let (bus, gate, entered, health) = blocking_setup();
        let _server = serve_blocking(
            &bus,
            gate.clone(),
            entered.clone(),
            sample_envelope(&health),
        );
        let client = DBusDaemonControlClient::connect_at(&bus.address).expect("client ctor");
        let start = Instant::now();
        assert_eq!(
            client.get_health_snapshot(),
            Err(DaemonControlError::Transport)
        );
        assert!(
            start.elapsed() < Duration::from_secs(4),
            "call against a never-answering service was not bounded: {:?}",
            start.elapsed()
        );
    }

    #[test]
    fn repeated_calls_against_never_answering_service_do_not_stack_workers() {
        let (bus, gate, entered, health) = blocking_setup();
        let _server = serve_blocking(
            &bus,
            gate.clone(),
            entered.clone(),
            sample_envelope(&health),
        );
        let client = DBusDaemonControlClient::connect_at(&bus.address).expect("client ctor");
        assert_eq!(
            client.get_health_snapshot(),
            Err(DaemonControlError::Transport)
        );
        // Repeats run back to back with no pause. While the first
        // worker has not been joined yet they must fail fast locally
        // as Transport: each stays inside the limit and none reaches
        // the service, so the handler entry count stays at one and
        // no second parked worker (or connection) is created. That
        // is what keeps a polling caller - health checks, capture
        // renewals every 4 seconds - from accumulating one parked
        // thread per attempt against a wedged planner.
        for _ in 0..4 {
            let start = Instant::now();
            assert_eq!(
                client.get_health_snapshot(),
                Err(DaemonControlError::Transport)
            );
            assert!(
                start.elapsed() < METHOD_TIMEOUT,
                "repeat call was not failed fast: {:?}",
                start.elapsed()
            );
        }
        assert_eq!(
            entered.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "repeat calls reached the service instead of failing fast"
        );
    }

    #[test]
    fn call_recovers_once_service_answers_again() {
        let (bus, gate, entered, health) = blocking_setup();
        let _server = serve_blocking(
            &bus,
            gate.clone(),
            entered.clone(),
            sample_envelope(&health),
        );
        let client = DBusDaemonControlClient::connect_at(&bus.address).expect("client ctor");
        assert_eq!(
            client.get_health_snapshot(),
            Err(DaemonControlError::Transport)
        );
        let (lock, condvar) = &*gate;
        *lock.lock().expect("blocking planner gate lock") = true;
        condvar.notify_all();
        // The first retry may still fail fast while the abandoned
        // worker is being joined; keep retrying briefly.
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match client.get_health_snapshot() {
                Ok(snapshot) => {
                    assert_eq!(snapshot, health);
                    break;
                }
                Err(DaemonControlError::Transport) => {
                    assert!(
                        Instant::now() < deadline,
                        "call did not recover once the service answered again"
                    );
                    std::thread::sleep(Duration::from_millis(25));
                }
                Err(error) => panic!("unexpected error after recovery: {error:?}"),
            }
        }
    }

    #[test]
    fn silent_bus_times_out_as_transport_without_stacking_builds() {
        use std::io::Read as _;
        // A listener that accepts the connection and then never
        // speaks: connection setup (Hello) never completes, so there
        // is no connection handle to close on timeout.
        let dir = std::env::temp_dir().join(format!(
            "omnitiler-settings-silent-bus-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|elapsed| elapsed.as_nanos())
                .unwrap_or_default()
        ));
        std::fs::create_dir_all(&dir).expect("create silent bus dir");
        let path = dir.join("bus.sock");
        let listener =
            std::os::unix::net::UnixListener::bind(&path).expect("bind silent bus listener");
        std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buffer = [0_u8; 64];
                loop {
                    match stream.read(&mut buffer) {
                        Ok(0) | Err(_) => break,
                        Ok(_) => {}
                    }
                }
            }
        });
        let client = DBusDaemonControlClient::connect_at(&format!("unix:path={}", path.display()))
            .expect("client ctor");
        let start = Instant::now();
        assert_eq!(
            client.get_health_snapshot(),
            Err(DaemonControlError::Transport)
        );
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "call against a silent bus was not bounded: {:?}",
            start.elapsed()
        );
        // The build worker is still stuck in Hello. A repeat call
        // must fail fast instead of starting a second build worker.
        let start = Instant::now();
        assert_eq!(
            client.get_health_snapshot(),
            Err(DaemonControlError::Transport)
        );
        assert!(
            start.elapsed() < Duration::from_secs(1),
            "repeat call against a silent bus was not failed fast: {:?}",
            start.elapsed()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
