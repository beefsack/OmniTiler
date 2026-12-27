//! `GetHealthSnapshot` support for the planner diagnostics surface.
//!
//! The snapshot is the S1 health object (`docs/porting/settings-control-plane.md`)
//! carried as the JSON string `{"schema_version":1,"health":{...}}` on
//! `com.omnitiler.Planner1.GetHealthSnapshot`. Only values with an honest
//! current source in this process are reported; unavailable optionals are
//! omitted, never invented:
//!
//! - `daemon_version` is this crate's workspace version.
//! - `active_log_level` is the serving lifetime's live broker log
//!   threshold, restricted to the wire vocabulary (`info`/`debug`). Any
//!   other threshold cannot be represented and makes the snapshot
//!   unavailable instead of being approximated.
//! - `active_host_preimages` is caller-supplied. The broker owns no
//!   durable host-setting preimages (per-window native snapshots are a
//!   separate runtime-recovery slot and are not counted here), so the
//!   integrated route passes `0` until a broker-owned source exists.
//! - `compositor_connected` is whether the selected trusted compositor
//!   name had a same-UID owner as of the request (armed path: as of the
//!   request's receive position; unarmed path: a live lookup). An owner
//!   whose UID cannot be verified as ours is not reported as connected.
//! - `compositor_version` exists only on the GNOME host and only as the
//!   connected selected owner's own `ShellVersion` property value:
//!   `org.gnome.Shell` at `/org/gnome/Shell`, property `ShellVersion`
//!   (`access="read"`, type `s`; gnome-shell
//!   `data/dbus-interfaces/org.gnome.Shell.xml`, returned by the
//!   `ShellVersion` getter in `js/ui/shellDBus.js`). The read is sent to
//!   the owner's unique name. Before the value is trusted, the owner's
//!   Unix UID is verified against our euid (the method caller being
//!   same-UID does not authenticate the compositor owner), and after the
//!   read the handler waits until the ordered stream has processed the
//!   reply's receive position, then rechecks that the selected owner is
//!   still the snapshot owner: a transition observed by then revokes the
//!   historical owner (`owner_at` fails closed) and the stale version is
//!   suppressed. The live path re-asks `GetNameOwner` to the same effect.
//!   The whole resolution (owner lookup, UID query, property read, and
//!   the reply barrier) runs under one [`RESOLUTION_TIMEOUT`] bound -
//!   well inside the client's 2s method timeout - so a hung Shell cannot
//!   wedge a health call. On expiry the version is omitted; presence is
//!   retained only when the owner was already UID-verified and the armed
//!   cache still proves that same owner current, otherwise presence is
//!   omitted too (never a stale `connected=true`). No subprocess or host
//!   probe is involved, and the KDE host reports no version.
//! - `capture_armed`, `workspace_mode`, and `host` stay omitted: the
//!   broker has no honest source for them today (a capture-pause lease
//!   proves lease ownership, not host-side keyboard arming).

use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

use tiler_log::Level;
use tiler_settings::daemon_control::DaemonHealthSnapshot;
use tiler_settings::diagnostics::ActiveLogLevel;
use zbus::message::Sequence;

use crate::host::Host;
use crate::serving_auth::{ServingAuth, query_name_owner};

/// Envelope schema version carried beside the health object.
pub(crate) const HEALTH_SCHEMA_VERSION: u32 = 1;

/// GNOME Shell D-Bus object path exporting the read-only version property.
pub(crate) const SHELL_OBJECT_PATH: &str = "/org/gnome/Shell";
/// GNOME Shell interface owning `ShellVersion`.
pub(crate) const SHELL_INTERFACE: &str = "org.gnome.Shell";
/// Read-only `s` property returning the connected Shell's version string.
pub(crate) const SHELL_VERSION_PROPERTY: &str = "ShellVersion";

/// Total bound for one compositor-status resolution (owner lookup, UID
/// query, property read, reply barrier). Local replies normally land in
/// milliseconds; the bound sits well inside the client's 2s method
/// timeout so a hung peer fails only the optional evidence.
const RESOLUTION_TIMEOUT: Duration = Duration::from_millis(500);

/// Upper bound for an accepted compositor version string. Real Shell
/// versions are short (`47.2`); anything longer is malformed evidence.
const MAX_COMPOSITOR_VERSION_LEN: usize = 64;

/// Compositor connection evidence tied to one request snapshot.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct CompositorStatus {
    /// Authenticated selected-owner presence as of the request; `None`
    /// when the owner state at that point is unknown, the owner is not
    /// verifiably same-UID, or a lookup failed, so presence is omitted
    /// rather than guessed.
    pub connected: Option<bool>,
    /// Connected GNOME Shell version, present only when the owner read
    /// still matches the snapshot owner (see the module docs).
    pub version: Option<String>,
}

/// Resolve selected-owner presence and, on GNOME, the tied Shell version
/// for one request. `auth`/`target` are the armed serving cache and the
/// request's receive position; both `None` selects the live-lookup path
/// used by endpoints attached outside the armed serving path.
pub(crate) async fn compositor_status(
    connection: &zbus::Connection,
    host: Host,
    auth: Option<&ServingAuth>,
    target: Option<Sequence>,
) -> CompositorStatus {
    let progress = Arc::new(ResolutionProgress::default());
    let resolution = resolve_status(connection, host, auth, target, progress.clone());
    match bounded_within(resolution, RESOLUTION_TIMEOUT).await {
        Some(status) => status,
        None => progress.verified_status(auth, target),
    }
}

/// Partial progress of one resolution, shared with the timeout path:
/// once the owner is UID-verified, a later expiry (hung property read
/// or barrier) may still report that verified owner as connected when
/// the armed cache proves it current; before verification, expiry
/// proves nothing and presence is omitted.
#[derive(Default)]
struct ResolutionProgress {
    verified: AtomicBool,
    owner: Mutex<Option<String>>,
}

impl ResolutionProgress {
    fn mark_verified(&self, owner: &str) {
        let mut slot = self
            .owner
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        *slot = Some(owner.to_owned());
        self.verified.store(true, Ordering::SeqCst);
    }

    fn verified_status(
        &self,
        auth: Option<&ServingAuth>,
        target: Option<Sequence>,
    ) -> CompositorStatus {
        let (Some(auth), Some(target)) = (auth, target) else {
            return CompositorStatus::default();
        };
        if !self.verified.load(Ordering::SeqCst) {
            return CompositorStatus::default();
        }
        let owner = self
            .owner
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone();
        match (owner, auth.owner_at(target)) {
            (Some(owner), Some(Some(current))) if current == owner => CompositorStatus {
                connected: Some(true),
                version: None,
            },
            _ => CompositorStatus::default(),
        }
    }
}

async fn resolve_status(
    connection: &zbus::Connection,
    host: Host,
    auth: Option<&ServingAuth>,
    target: Option<Sequence>,
    progress: Arc<ResolutionProgress>,
) -> CompositorStatus {
    if let Some(auth) = auth {
        let Some(target) = target else {
            return CompositorStatus::default();
        };
        if !auth.wait_for_processed(target).await {
            return CompositorStatus::default();
        }
        // `owner_at` fails closed on unknown state, terminal loss, and
        // any selected-owner transition observed after the request, so a
        // revoked historical owner never reaches the version read.
        let Some(owner) = auth.owner_at(target) else {
            return CompositorStatus::default();
        };
        let Some(owner) = owner else {
            return CompositorStatus {
                connected: Some(false),
                version: None,
            };
        };
        if !owner_authenticated_armed(auth, connection, &owner).await {
            return CompositorStatus::default();
        }
        progress.mark_verified(&owner);
        let version = match shell_version_if_current(connection, host, &owner).await {
            Some((version, reply_position)) => {
                // Fence: drain everything received up to the property
                // reply before rechecking, so a NameOwnerChanged that
                // arrived before the reply but has not been applied yet
                // still revokes the snapshot owner here.
                if auth.wait_for_processed(reply_position).await
                    && auth.owner_at(target) == Some(Some(owner.clone()))
                {
                    Some(version)
                } else {
                    None
                }
            }
            _ => None,
        };
        return CompositorStatus {
            connected: Some(true),
            version,
        };
    }
    match query_name_owner(connection, host.trusted_owner_name()).await {
        Ok((_, Some(owner))) => {
            if !owner_authenticated(connection, &owner).await {
                return CompositorStatus::default();
            }
            progress.mark_verified(&owner);
            let version = match shell_version_if_current(connection, host, &owner).await {
                Some((version, _)) => {
                    let still_current = matches!(
                        query_name_owner(connection, host.trusted_owner_name()).await,
                        Ok((_, Some(current))) if current == owner
                    );
                    still_current.then_some(version)
                }
                _ => None,
            };
            CompositorStatus {
                connected: Some(true),
                version,
            }
        }
        Ok((_, None)) => CompositorStatus {
            connected: Some(false),
            version: None,
        },
        Err(_) => CompositorStatus::default(),
    }
}

/// Race one future against a bound. Both futures are stack-pinned
/// (`std::pin::pin!`); dropping the loser cancels its pending call.
async fn bounded_within<F>(future: F, bound: Duration) -> Option<F::Output>
where
    F: Future,
{
    let mut future = std::pin::pin!(future);
    let mut timer = std::pin::pin!(async_io::Timer::after(bound));
    std::future::poll_fn(|cx: &mut Context<'_>| match future.as_mut().poll(cx) {
        Poll::Ready(output) => Poll::Ready(Some(output)),
        Poll::Pending => match timer.as_mut().poll(cx) {
            Poll::Ready(_) => Poll::Ready(None),
            Poll::Pending => Poll::Pending,
        },
    })
    .await
}

/// Live same-UID verification of the selected owner's unique name
/// through `GetConnectionUnixUser`. `None` on any failure, which callers
/// treat as unauthenticated. Runs inside the one bounded resolution.
async fn query_owner_uid(connection: &zbus::Connection, owner: &str) -> Option<u32> {
    let unique_name = zbus::names::UniqueName::try_from(owner).ok()?;
    let dbus = zbus::fdo::DBusProxy::new(connection).await.ok()?;
    dbus.get_connection_unix_user(unique_name.into()).await.ok()
}

fn uid_is_ours(uid: Option<u32>) -> bool {
    matches!(uid, Some(uid) if uid == rustix::process::geteuid().as_raw())
}

async fn owner_authenticated(connection: &zbus::Connection, owner: &str) -> bool {
    uid_is_ours(query_owner_uid(connection, owner).await)
}

/// Armed-path owner authentication: consult the per-connection UID cache
/// first (populated by the same live query on a miss, mirroring caller
/// authorization), and never trust a cached or live UID that is not ours.
async fn owner_authenticated_armed(
    auth: &ServingAuth,
    connection: &zbus::Connection,
    owner: &str,
) -> bool {
    let uid = match auth.cached_uid(owner) {
        Some(uid) => Some(uid),
        None => {
            if auth.is_closed() {
                return false;
            }
            let epoch = auth.uid_epoch();
            let uid = query_owner_uid(connection, owner).await;
            if let Some(uid) = uid {
                auth.store_uid(owner, uid, epoch);
            }
            uid
        }
    };
    uid_is_ours(uid)
}

/// Read `ShellVersion` from the exact unique owner named, GNOME only.
/// Returns the validated value with the reply's receive position (the
/// armed fence drains to it before rechecking). Any failure (owner
/// gone, no such property, non-string value, malformed string) yields
/// `None`: the version is optional evidence.
async fn shell_version_if_current(
    connection: &zbus::Connection,
    host: Host,
    owner: &str,
) -> Option<(String, Sequence)> {
    if host != Host::Gnome {
        return None;
    }
    let reply = connection
        .call_method(
            Some(owner),
            SHELL_OBJECT_PATH,
            Some("org.freedesktop.DBus.Properties"),
            "Get",
            &(SHELL_INTERFACE, SHELL_VERSION_PROPERTY),
        )
        .await
        .ok()?;
    let position = reply.recv_position();
    let value: zbus::zvariant::OwnedValue = reply.body().deserialize().ok()?;
    let version = String::try_from(value).ok()?;
    valid_compositor_version(&version).then_some((version, position))
}

fn valid_compositor_version(version: &str) -> bool {
    !version.is_empty()
        && version.len() <= MAX_COMPOSITOR_VERSION_LEN
        && version
            .chars()
            .all(|ch| !ch.is_control() && !ch.is_whitespace())
}

/// The wire log level for a broker threshold, or `None` when the live
/// threshold is outside the `info`/`debug` control vocabulary.
fn active_log_level(level: Level) -> Option<ActiveLogLevel> {
    match level {
        Level::Info => Some(ActiveLogLevel::Info),
        Level::Debug => Some(ActiveLogLevel::Debug),
        Level::Error | Level::Warn => None,
    }
}

/// Assemble one snapshot from caller-supplied evidence. `capture_armed`,
/// `workspace_mode`, and `host` are omitted: no honest broker source
/// exists for them today (see the module docs). Returns `None` only when
/// the live log threshold has no wire representation.
pub(crate) fn build_health_snapshot(
    log_level: Level,
    active_host_preimages: u32,
    status: &CompositorStatus,
) -> Option<DaemonHealthSnapshot> {
    Some(DaemonHealthSnapshot {
        daemon_version: env!("CARGO_PKG_VERSION").to_owned(),
        active_log_level: active_log_level(log_level)?,
        active_host_preimages,
        compositor_version: status
            .version
            .clone()
            .filter(|version| valid_compositor_version(version)),
        workspace_mode: None,
        compositor_connected: status.connected,
        capture_armed: None,
        host: None,
    })
}

/// Serialize the `{"schema_version":1,"health":{...}}` envelope string
/// the D-Bus method returns.
pub(crate) fn health_envelope_json(snapshot: &DaemonHealthSnapshot) -> Option<String> {
    serde_json::to_string(&serde_json::json!({
        "schema_version": HEALTH_SCHEMA_VERSION,
        "health": snapshot,
    }))
    .ok()
}

/// Full snapshot for one authorized request: resolve the tied compositor
/// status, then build and serialize. `None` means unavailable (the
/// integrated route maps it to the existing `Planner1.Unavailable`).
pub(crate) async fn health_snapshot_json(
    connection: &zbus::Connection,
    host: Host,
    auth: Option<&ServingAuth>,
    target: Option<Sequence>,
    log_level: Level,
    active_host_preimages: u32,
) -> Option<String> {
    // Fail before any bus round trip when the threshold is unrepresentable.
    active_log_level(log_level)?;
    let status = compositor_status(connection, host, auth, target).await;
    let snapshot = build_health_snapshot(log_level, active_host_preimages, &status)?;
    health_envelope_json(&snapshot)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use tiler_settings::daemon_control::DaemonHealthSnapshot as WireSnapshot;
    use zbus::blocking::Connection;

    use crate::test_private_bus::{PrivateBus, prove_dispatch_registered};

    #[test]
    fn health_builder_uses_only_representable_evidence() {
        let status = CompositorStatus {
            connected: Some(true),
            version: Some("47.2".to_owned()),
        };
        let snapshot =
            build_health_snapshot(Level::Info, 0, &status).expect("info threshold builds");
        assert_eq!(snapshot.daemon_version, env!("CARGO_PKG_VERSION"));
        assert_eq!(snapshot.active_log_level, ActiveLogLevel::Info);
        assert_eq!(snapshot.active_host_preimages, 0);
        assert_eq!(snapshot.compositor_version.as_deref(), Some("47.2"));
        assert_eq!(snapshot.compositor_connected, Some(true));
        // No honest broker source exists for these today; they stay
        // omitted rather than carrying speculative values.
        assert_eq!(snapshot.workspace_mode, None);
        assert_eq!(snapshot.capture_armed, None);
        assert_eq!(snapshot.host, None);

        let envelope = health_envelope_json(&snapshot).expect("envelope serializes");
        let value: serde_json::Value = serde_json::from_str(&envelope).expect("envelope is JSON");
        assert_eq!(value["schema_version"], 1);
        // The health object round-trips through the client's strict
        // shared deserializer, unavailable optionals omitted.
        let parsed: WireSnapshot =
            serde_json::from_str(&value["health"].to_string()).expect("health parses");
        assert_eq!(parsed, snapshot);

        // Thresholds outside the wire vocabulary are unavailable, never
        // approximated as info.
        for level in [Level::Error, Level::Warn] {
            assert!(
                build_health_snapshot(level, 0, &status).is_none(),
                "{level:?}"
            );
        }
        // Malformed version evidence is omitted, not forwarded.
        let bad = CompositorStatus {
            connected: Some(true),
            version: Some("47.2\n forged".to_owned()),
        };
        let snapshot = build_health_snapshot(Level::Debug, 3, &bad).expect("builds");
        assert_eq!(snapshot.compositor_version, None);
        assert_eq!(snapshot.active_host_preimages, 3);
        assert!(!valid_compositor_version(""));
        assert!(!valid_compositor_version(&"x".repeat(65)));
        assert!(valid_compositor_version("48.0"));
    }

    #[test]
    fn health_outbound_bound_expires_a_hung_wait() {
        let hung = async {
            std::future::pending::<()>().await;
            1_u32
        };
        let start = Instant::now();
        let outcome = async_io::block_on(bounded_within(hung, Duration::from_millis(50)));
        assert_eq!(outcome, None);
        assert!(start.elapsed() < Duration::from_secs(2), "bound must fire");

        let ready = async { 7_u32 };
        assert_eq!(
            async_io::block_on(bounded_within(ready, Duration::from_secs(2))),
            Some(7)
        );
    }

    struct FakeShell {
        version: String,
        on_get: Option<Arc<dyn Fn() + Send + Sync>>,
        hang: bool,
    }

    #[zbus::interface(name = "org.gnome.Shell")]
    impl FakeShell {
        #[zbus(property, name = "ShellVersion")]
        fn shell_version(&self) -> String {
            if self.hang {
                // A wedged Shell: the reply outlives every caller bound.
                std::thread::sleep(Duration::from_secs(2));
            }
            if let Some(hook) = &self.on_get {
                hook();
            }
            self.version.clone()
        }
    }

    /// Object with the Shell interface name but no `ShellVersion`
    /// property: `Properties.Get` must fail and yield no version.
    struct FakeShellWithoutVersion;

    #[zbus::interface(name = "org.gnome.Shell")]
    impl FakeShellWithoutVersion {
        #[zbus(name = "FocusSearch")]
        fn focus_search(&self) {}
    }

    fn serve_fake_shell(bus: &PrivateBus, shell: FakeShell) -> Connection {
        let connection = bus.session();
        connection
            .object_server()
            .at(SHELL_OBJECT_PATH, shell)
            .expect("serve fake Shell");
        prove_dispatch_registered(&connection);
        connection
            .request_name(SHELL_INTERFACE)
            .expect("claim org.gnome.Shell on private bus");
        connection
    }

    fn live_status(connection: &Connection, host: Host) -> CompositorStatus {
        async_io::block_on(compositor_status(connection.inner(), host, None, None))
    }

    fn wait_for_disconnect(connection: &Connection, host: Host) {
        let start = Instant::now();
        loop {
            if live_status(connection, host).connected == Some(false) {
                return;
            }
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "disconnected owner name must be released"
            );
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    #[test]
    fn health_shell_version_is_tied_to_the_connected_owner() {
        let bus = PrivateBus::start();
        let serving = bus.session();

        // No owner at all: known-disconnected, no version.
        assert_eq!(
            live_status(&serving, Host::Gnome),
            CompositorStatus {
                connected: Some(false),
                version: None,
            }
        );

        // Connected GNOME owner: its own ShellVersion, nothing probed.
        let shell = serve_fake_shell(
            &bus,
            FakeShell {
                version: "47.2".to_owned(),
                on_get: None,
                hang: false,
            },
        );
        assert_eq!(
            live_status(&serving, Host::Gnome),
            CompositorStatus {
                connected: Some(true),
                version: Some("47.2".to_owned()),
            }
        );
        // The KDE selection invents no version probe for the same owner.
        assert_eq!(
            live_status(&serving, Host::Kde),
            CompositorStatus {
                connected: Some(false),
                version: None,
            }
        );

        // Owner disconnects: the version goes with it, connected flips.
        drop(shell);
        wait_for_disconnect(&serving, Host::Gnome);
        assert_eq!(
            live_status(&serving, Host::Gnome),
            CompositorStatus {
                connected: Some(false),
                version: None,
            }
        );
    }

    #[test]
    fn health_malformed_shell_version_evidence_is_omitted() {
        let bus = PrivateBus::start();
        let serving = bus.session();

        // Empty version string: connected, but no usable version.
        let shell = serve_fake_shell(
            &bus,
            FakeShell {
                version: String::new(),
                on_get: None,
                hang: false,
            },
        );
        assert_eq!(
            live_status(&serving, Host::Gnome),
            CompositorStatus {
                connected: Some(true),
                version: None,
            }
        );
        drop(shell);
        wait_for_disconnect(&serving, Host::Gnome);

        // No ShellVersion property at all: the Get call fails closed.
        let bare = bus.session();
        bare.object_server()
            .at(SHELL_OBJECT_PATH, FakeShellWithoutVersion)
            .expect("serve bare fake Shell");
        prove_dispatch_registered(&bare);
        bare.request_name(SHELL_INTERFACE)
            .expect("claim org.gnome.Shell on private bus");
        assert_eq!(
            live_status(&serving, Host::Gnome),
            CompositorStatus {
                connected: Some(true),
                version: None,
            }
        );
        drop(bare);
    }

    fn get_id_position(connection: &Connection) -> Sequence {
        connection
            .call_method(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                Some("org.freedesktop.DBus"),
                "GetId",
                &(),
            )
            .expect("GetId on private bus")
            .recv_position()
    }

    #[test]
    fn health_armed_owner_transition_and_uid_suppress_the_stale_version() {
        let bus = PrivateBus::start();
        let serving = bus.session();
        let (auth, messages) =
            crate::serving_auth::arm(&serving, SHELL_INTERFACE).expect("arm serving observer");
        let drainer_auth = auth.clone();
        let drainer = std::thread::spawn(move || {
            for message in messages.flatten() {
                drainer_auth.mark_processed(message.recv_position());
            }
        });

        let status_at = |target: Sequence| {
            async_io::block_on(compositor_status(
                serving.inner(),
                Host::Gnome,
                Some(&auth),
                Some(target),
            ))
        };

        // Record `owner` as the selected owner at a fresh target: the
        // change position orders before the target, so `owner_at`
        // resolves it without a stored baseline.
        let target_for = |owner: &str| {
            let change = get_id_position(&serving);
            auth.note_selected_owner_change(change, Some(owner));
            get_id_position(&serving)
        };

        // A cached UID that is not ours makes the owner unauthenticated:
        // presence and version are both omitted, even though the owner
        // snapshot itself is intact. The poison must land before any
        // status read caches the real UID (`store_uid` never overwrites).
        let shell = serve_fake_shell(
            &bus,
            FakeShell {
                version: "47.2".to_owned(),
                on_get: None,
                hang: false,
            },
        );
        let shell_unique = shell
            .unique_name()
            .expect("fake Shell connection has a unique name")
            .to_string();
        auth.store_uid(
            &shell_unique,
            rustix::process::geteuid().as_raw().wrapping_add(1),
            auth.uid_epoch(),
        );
        assert_eq!(
            status_at(target_for(&shell_unique)),
            CompositorStatus::default()
        );
        drop(shell);
        wait_for_disconnect(&serving, Host::Gnome);

        // Control: a stable same-UID armed owner yields its version.
        let shell = serve_fake_shell(
            &bus,
            FakeShell {
                version: "47.2".to_owned(),
                on_get: None,
                hang: false,
            },
        );
        let shell_unique = shell
            .unique_name()
            .expect("fake Shell connection has a unique name")
            .to_string();
        assert_eq!(
            status_at(target_for(&shell_unique)),
            CompositorStatus {
                connected: Some(true),
                version: Some("47.2".to_owned()),
            }
        );
        drop(shell);
        wait_for_disconnect(&serving, Host::Gnome);

        // Stale: the owner changes while its version is being read (the
        // property getter records the transition before returning), so
        // the fenced recheck suppresses the historical version.
        let hook_serving = serving.clone();
        let hook_auth = auth.clone();
        let on_get: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            let hook_serving = hook_serving.clone();
            let hook_auth = hook_auth.clone();
            std::thread::spawn(move || {
                let position = get_id_position(&hook_serving);
                hook_auth.note_selected_owner_change(position, Some(":1.999"));
            })
            .join()
            .expect("transition thread joins");
        });
        let shell = serve_fake_shell(
            &bus,
            FakeShell {
                version: "48.0".to_owned(),
                on_get: Some(on_get),
                hang: false,
            },
        );
        let shell_unique = shell
            .unique_name()
            .expect("fake Shell connection has a unique name")
            .to_string();
        // Fold the new owner in as of a fresh target. The getter's
        // transition lands after this target and must revoke the read.
        let target = target_for(&shell_unique);
        let status = status_at(target);
        assert_eq!(
            status,
            CompositorStatus {
                connected: Some(true),
                version: None,
            },
            "transition during the read suppresses the stale version"
        );
        // The same target stays revoked afterwards.
        assert_eq!(status_at(target), CompositorStatus::default());
        drop(shell);

        drop(serving);
        // Detach: clones of the serving connection (test hooks) can keep
        // the socket alive past this drop; the private-bus teardown at
        // scope exit ends the drainer stream.
        drop(drainer);
    }

    #[test]
    fn health_hung_shell_property_is_bounded_and_recovers_on_replacement() {
        let bus = PrivateBus::start();
        let serving = bus.session();
        let (auth, messages) =
            crate::serving_auth::arm(&serving, SHELL_INTERFACE).expect("arm serving observer");
        let drainer_auth = auth.clone();
        let drainer = std::thread::spawn(move || {
            for message in messages.flatten() {
                drainer_auth.mark_processed(message.recv_position());
            }
        });
        let target_for = |owner: &str| {
            let change = get_id_position(&serving);
            auth.note_selected_owner_change(change, Some(owner));
            get_id_position(&serving)
        };
        let status_at = |target: Sequence| {
            async_io::block_on(compositor_status(
                serving.inner(),
                Host::Gnome,
                Some(&auth),
                Some(target),
            ))
        };

        // The property read hangs past the resolution bound: the call
        // returns promptly with the already UID-verified owner still
        // proven current by the armed cache, and no version.
        let shell = serve_fake_shell(
            &bus,
            FakeShell {
                version: "47.2".to_owned(),
                on_get: None,
                hang: true,
            },
        );
        let shell_unique = shell
            .unique_name()
            .expect("fake Shell connection has a unique name")
            .to_string();
        let start = Instant::now();
        let status = status_at(target_for(&shell_unique));
        assert!(
            start.elapsed() < Duration::from_millis(1_500),
            "hung property must not wedge resolution: {:?}",
            start.elapsed()
        );
        assert_eq!(
            status,
            CompositorStatus {
                connected: Some(true),
                version: None,
            }
        );
        drop(shell);
        wait_for_disconnect(&serving, Host::Gnome);

        // A replacement owner is tied fresh: its version is reported.
        let shell = serve_fake_shell(
            &bus,
            FakeShell {
                version: "48.0".to_owned(),
                on_get: None,
                hang: false,
            },
        );
        let shell_unique = shell
            .unique_name()
            .expect("fake Shell connection has a unique name")
            .to_string();
        assert_eq!(
            status_at(target_for(&shell_unique)),
            CompositorStatus {
                connected: Some(true),
                version: Some("48.0".to_owned()),
            }
        );
        drop(shell);

        drop(serving);
        // Detach: clones of the serving connection (test hooks) can keep
        // the socket alive past this drop; the private-bus teardown at
        // scope exit ends the drainer stream.
        drop(drainer);
    }
}
