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
//! outstanding on the connection.

use super::*;

use std::sync::Mutex;
use std::time::Duration;

const SERVICE: &str = "com.omnitiler.Planner";
const OBJECT_PATH: &str = "/com/omnitiler/Planner";
const INTERFACE: &str = "com.omnitiler.Planner1";

/// Bound for one blocking method call, matching the diagnostics reader in
/// the Linux binary. Every control operation is a short local round trip.
const METHOD_TIMEOUT: Duration = Duration::from_secs(2);

/// Health envelope schema written by the broker's `GetHealthSnapshot`.
const HEALTH_SCHEMA_VERSION: u32 = 1;

/// Linux session-bus [`DaemonControlClient`]. See the module docs for the
/// connection and failure model.
pub struct DBusDaemonControlClient {
    address: String,
    connection: Mutex<Option<zbus::blocking::Connection>>,
    call_lock: Mutex<()>,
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
        })
    }

    fn ensure_connection(&self) -> Result<zbus::blocking::Connection, DaemonControlError> {
        let mut slot = self
            .connection
            .lock()
            .map_err(|_| DaemonControlError::Transport)?;
        if let Some(connection) = slot.as_ref()
            && !connection.inner().is_closed()
        {
            return Ok(connection.clone());
        }
        let connection = zbus::blocking::connection::Builder::address(self.address.as_str())
            .map_err(|_| DaemonControlError::Transport)?
            .method_timeout(METHOD_TIMEOUT)
            .build()
            .map_err(|_| DaemonControlError::Transport)?;
        *slot = Some(connection.clone());
        Ok(connection)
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

    fn call<A, T>(&self, method: &'static str, args: &A) -> Result<T, DaemonControlError>
    where
        A: serde::Serialize + zbus::zvariant::Type,
        T: serde::de::DeserializeOwned + zbus::zvariant::Type,
    {
        let _call_guard = self
            .call_lock
            .lock()
            .map_err(|_| DaemonControlError::Transport)?;
        let connection = self.ensure_connection()?;
        let proxy = zbus::blocking::Proxy::new(&connection, SERVICE, OBJECT_PATH, INTERFACE)
            .map_err(|_| DaemonControlError::Transport)?;
        match proxy.call_with_flags::<_, _, T>(
            method,
            zbus::proxy::MethodFlags::NoAutoStart.into(),
            args,
        ) {
            Ok(Some(reply)) => Ok(reply),
            Ok(None) => Err(DaemonControlError::ProtocolMismatch),
            Err(error) => {
                let mapped = map_dbus_error(&error);
                if mapped == DaemonControlError::Transport {
                    self.forget_connection(&connection);
                }
                Err(mapped)
            }
        }
    }
}

impl DaemonControlClient for DBusDaemonControlClient {
    fn get_health_snapshot(&self) -> Result<DaemonHealthSnapshot, DaemonControlError> {
        let text: String = self.call("GetHealthSnapshot", &())?;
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
        let mode: String = self.call("BeginCapturePause", &(client_pid, lease_id.get(), ttl_ms))?;
        parse_capture_pause_mode(&mode)
    }

    fn renew_capture_pause(
        &self,
        lease_id: NonZeroU64,
        ttl_ms: u32,
    ) -> Result<(), DaemonControlError> {
        validate_capture_pause_ttl(ttl_ms)?;
        self.call("RenewCapturePause", &(lease_id.get(), ttl_ms))
    }

    fn end_capture_pause(&self, lease_id: NonZeroU64) -> Result<(), DaemonControlError> {
        self.call("EndCapturePause", &(lease_id.get(),))
    }

    fn set_log_level(&self, level: ActiveLogLevel) -> Result<ActiveLogLevel, DaemonControlError> {
        let applied: String = self.call("SetLogLevel", &(log_level_token(level),))?;
        parse_log_level(&applied)
    }

    fn get_sanitized_world_summary(&self) -> Result<String, DaemonControlError> {
        self.call("GetSanitizedWorldSummary", &())
    }

    fn restore_shortcut_preimage(&self) -> Result<(), DaemonControlError> {
        self.call("RestoreShortcutPreimage", &())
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

        fn session(&self) -> zbus::blocking::Connection {
            let start = Instant::now();
            loop {
                match zbus::blocking::connection::Builder::address(self.address.as_str())
                    .and_then(|builder| builder.build())
                {
                    Ok(connection) => return connection,
                    Err(_) if start.elapsed() < Duration::from_secs(3) => {
                        std::thread::sleep(Duration::from_millis(25));
                    }
                    Err(err) => {
                        let log = std::fs::read_to_string(&self.log_path)
                            .map(|log| log.trim().to_owned())
                            .unwrap_or_default();
                        panic!(
                            "private bus daemon never listened at {}: {err}; log: {}",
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
            let _ = self.child.wait();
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
        let connection = bus.session();
        connection
            .object_server()
            .at(OBJECT_PATH, FakePlanner { state })
            .expect("serve fake planner");
        connection
            .request_name(SERVICE)
            .expect("claim planner name on private bus");
        connection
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
}
