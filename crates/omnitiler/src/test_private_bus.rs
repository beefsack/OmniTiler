//! Test-only private D-Bus daemon fixture for hermetic tray endpoint tests.
//!
//! Everything runs on a throwaway unix socket: no host session bus contact, no
//! KWin, no mutation outside the fixture's temp dir. `devenv` ships `dbus`, so
//! the fixture fails closed when it cannot start instead of silently skipping
//! coverage on Linux CI.

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use zbus::blocking::Connection;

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
/// the production tray startup proof. Each attempt is timer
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
