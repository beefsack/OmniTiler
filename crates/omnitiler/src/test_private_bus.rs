//! Test-only private D-Bus daemon fixture shared by `planner_service` and
//! `tray_endpoint` hermetic tests.
//!
//! Everything runs on a throwaway unix socket: no host session bus contact, no
//! KWin, no mutation outside the fixture's temp dir. `devenv` ships `dbus`, so
//! the fixture fails closed when it cannot start instead of silently skipping
//! coverage on Linux CI.

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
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
    pub(crate) fn session(&self) -> Connection {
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
                        "private bus daemon never listened at {}: {err}; dbus-daemon log: {}",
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
