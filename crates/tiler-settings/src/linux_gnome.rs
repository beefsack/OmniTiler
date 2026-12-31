//! GNOME `SettingsHostBackend` over GSettings (`GN2`, `GN3`, `D6.1`).
//!
//! `org.gnome.shell.extensions.omnitiler` is the single persisted settings
//! store on GNOME. The portable model ([`PortableSettingsV2`]) keeps shared
//! semantics and defaults only; no JSON document is kept in parallel. Reads
//! and writes go through the `gsettings` CLI (read-compare-write, never
//! atomic across keys). The observed store state is bound to the
//! [`RevisionToken`] so a stale save can refuse before writing.
//!
//! Schema directory resolution follows `GN3`: an explicit override, then
//! `org.gnome.Shell.Extensions.GetExtensionInfo(uuid).path/schemas`, then
//! `$XDG_DATA_HOME`, then each `$XDG_DATA_DIRS` entry, then the compiled
//! system default (no `--schemadir`). A missing or uncompiled schema fails
//! closed with a `SchemaMissing` error; the backend never falls back to a
//! JSON document or another store.
//!
//! This module is Linux-only and is the only GSettings writer for these
//! keys. The GNOME Shell extension reads the same keys through
//! `Gio.Settings` and republishes ordinary values to the broker over the
//! existing v4 `Settings` message.
//!
//! Extension `prefs.js` is a read-only status/launcher surface (`D6.1`):
//! every edit goes through Rust. The platform-field lane covers the
//! host-only toggles (`debug-logging` and the two top-bar pager keys);
//! `focus-follows-cursor` is an ordinary catalog field and belongs to the
//! bulk lane ([`SettingsHostBackend::save_ordinary`]). Host-OS mutations such as
//! Mutter's `org.gnome.mutter workspaces-only-on-primary` are never
//! written here. Foreign shortcut edits have a separate explicit Apply
//! and Restore lane.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::env;
use std::ffi::OsStr;
use std::fmt;
use std::fs;
use std::io::Write;
#[cfg(unix)]
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
#[cfg(test)]
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};
use tiler_core::settings_catalog::{self as catalog, FieldDef, FieldType, SettingValue};

use crate::daemon_control::{DBusDaemonControlClient, DaemonControlClient, DaemonControlError};
use crate::host_backend::{
    ActionStyle, ExternalChange, ExternalChangeWatch, HealthCheckItem, HealthRemediation,
    HealthSeverity, PlatformActionDescriptor, PlatformFieldDescriptor, PlatformFieldKind,
    PlatformFieldValue, PlatformMutationPlan, PlatformMutationPreview, PlatformSettingsSection,
    SettingsBackendError, SettingsHostBackend, ShortcutHostBackend, SnapshotToken,
};
use crate::schema_v2::{
    OrdinarySettingsDraft, PortableSettingsV2, PortableValue, RevisionToken, SettingsRefusal,
};
use crate::shortcuts::HostPlatform;
use crate::storage::{LoadedSettings, SettingsLoadError, SettingsSource};

mod gnome_shortcuts;
mod process;
mod shortcut_backend;
mod shortcut_ledger;

#[cfg(test)]
use process::monitor_line_is_owned;
pub use process::{CommandOutput, CommandRunner, ProcessRunner};
use process::{ProcessChild, spawn_gsettings_monitor};

use shortcut_backend::GnomeShortcutBackend;
pub use shortcut_backend::{ReapplyOutcome, reapply_shortcuts_at_fenced};
use shortcut_ledger::GNOME_SHORTCUT_PREIMAGE_FILE;
pub use shortcut_ledger::{
    RecoverOutcome, gnome_shortcut_preimage_path, recover_orphaned_shortcuts,
    restore_shortcuts_at_fenced,
};

#[cfg(test)]
#[path = "linux_gnome_tests.rs"]
mod tests;

pub const GNOME_SCHEMA_ID: &str = "org.gnome.shell.extensions.omnitiler";
pub const GNOME_EXTENSION_UUID: &str = "omnitiler@omnitiler.com";
pub const SCHEMADIR_ENV: &str = "OMNITILER_GNOME_SCHEMADIR";

const DEBUG_LOGGING_KEY: &str = "debug-logging";
const TOP_BAR_PAGER_KEY: &str = "top-bar-pager";
const REPLACE_ACTIVITIES_BUTTON_KEY: &str = "replace-activities-button";
const TOP_BAR_PAGER_FIELD_ID: &str = "desktop.top-bar-pager";
const REPLACE_ACTIVITIES_BUTTON_FIELD_ID: &str = "desktop.replace-activities-button";
const PER_DISPLAY_WORKSPACES_KEY: &str = "per-display-workspaces";
const PER_DISPLAY_WORKSPACES_FIELD_ID: &str = "workspaces.per-display";
/// First Shell major carrying `Meta.Window.inhibit_mapped`.
const PER_DISPLAY_WORKSPACES_MIN_MAJOR: u32 = 50;
const FOCUS_FOLLOWS_CURSOR_KEY: &str = "focus-follows-cursor";
const FIRST_RUN_COMPLETED_KEY: &str = "first-run-completed";
const SHELL_EXTENSIONS_BUS: &str = "org.gnome.Shell.Extensions";
const SHELL_EXTENSIONS_PATH: &str = "/org/gnome/Shell/Extensions";
const SHELL_EXTENSIONS_INTERFACE: &str = "org.gnome.Shell.Extensions";
const SHELL_BUS: &str = "org.gnome.Shell";
const SHELL_OBJECT_PATH: &str = "/org/gnome/Shell";
const SHELL_VERSION_TIMEOUT: Duration = Duration::from_millis(500);

#[derive(Debug)]
pub enum GnomeSettingsError {
    SchemaMissing { detail: String },
    CommandFailed { detail: String },
    StaleRevision,
    InvalidDraft { refusals: Vec<SettingsRefusal> },
    InvalidValue { detail: String },
    UnsupportedField { field_id: String },
    Io { detail: String },
}

impl fmt::Display for GnomeSettingsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SchemaMissing { detail } => {
                write!(f, "GNOME settings schema is unavailable: {detail}")
            }
            Self::CommandFailed { detail } => write!(f, "gsettings failed: {detail}"),
            Self::StaleRevision => f.write_str(
                "GNOME settings changed after this draft was loaded; reload before saving",
            ),
            Self::InvalidDraft { refusals } => {
                write!(f, "settings draft is invalid: ")?;
                for (index, refusal) in refusals.iter().enumerate() {
                    if index > 0 {
                        f.write_str("; ")?;
                    }
                    write!(f, "{refusal}")?;
                }
                Ok(())
            }
            Self::InvalidValue { detail } => write!(f, "refusing invalid GNOME setting: {detail}"),
            Self::UnsupportedField { field_id } => {
                write!(
                    f,
                    "field {field_id} is not writable through the GNOME backend"
                )
            }
            Self::Io { detail } => write!(f, "GNOME settings I/O failed: {detail}"),
        }
    }
}

impl std::error::Error for GnomeSettingsError {}

impl From<GnomeSettingsError> for SettingsLoadError {
    fn from(error: GnomeSettingsError) -> Self {
        match error {
            GnomeSettingsError::SchemaMissing { detail } => SettingsLoadError::Corrupt {
                path: PathBuf::from(GNOME_SCHEMA_ID),
                reason: detail,
            },
            GnomeSettingsError::CommandFailed { detail } => SettingsLoadError::Corrupt {
                path: PathBuf::from(GNOME_SCHEMA_ID),
                reason: detail,
            },
            other => SettingsLoadError::Corrupt {
                path: PathBuf::from(GNOME_SCHEMA_ID),
                reason: other.to_string(),
            },
        }
    }
}

type BoxError = SettingsBackendError;

fn boxed(error: GnomeSettingsError) -> BoxError {
    Box::new(error)
}

/// Resolves the installed extension directory via `GetExtensionInfo`.
/// Production queries `org.gnome.Shell.Extensions`; tests inject a fixed
/// dictionary. Any failure (no bus, Shell without the interface, unknown
/// uuid) yields `None` so resolution falls through to the XDG/default
/// candidates and still fails closed if none carry the supported keys.
pub trait ExtensionInfoResolver: Send + Sync {
    fn extension_path(&self) -> Option<PathBuf>;
}

/// Source of the running Shell's `ShellVersion` string. Production
/// reads it from the running `org.gnome.Shell` over the session bus;
/// tests inject a fixed value (or failure) so no bus is touched.
pub trait ShellVersionProvider: Send + Sync {
    fn shell_version(&self) -> Result<String, String>;
}

/// Blocking-proxy read of `org.gnome.Shell` `ShellVersion` at
/// `/org/gnome/Shell`, bounded by [`SHELL_VERSION_TIMEOUT`] (the
/// same 500ms bound the broker health path uses). Any failure -
/// no bus, no such property, non-string value - is an error the
/// caller treats as unproved, never as a guessed version.
pub struct DBusShellVersionProvider;

/// ShellVersion single in-flight slot with Condvar handoff:
/// claimants wait without polling until the slot frees or
/// their deadline passes. Only the worker releases (via
/// [`ShellVersionSlotGuard`], so panics release too, before
/// the result is sent), or the caller when spawning fails. A
/// timed-out caller never frees.
struct ShellVersionSlot {
    in_flight: Mutex<bool>,
    released: Condvar,
}

impl ShellVersionSlot {
    const fn new() -> Self {
        Self {
            in_flight: Mutex::new(false),
            released: Condvar::new(),
        }
    }

    fn state(&self) -> MutexGuard<'_, bool> {
        self.in_flight
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn claim_until(&self, deadline: Instant) -> bool {
        let mut in_flight = self.state();
        loop {
            // Deadline before claiming: a waiter reacquiring
            // the mutex after expiry must not claim a freed
            // slot and spawn a needless worker.
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                return false;
            };
            if remaining.is_zero() {
                return false;
            }
            if !*in_flight {
                *in_flight = true;
                return true;
            }
            let (guard, _timed_out) = self
                .released
                .wait_timeout(in_flight, remaining)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            in_flight = guard;
        }
    }

    fn release(&self) {
        let mut in_flight = self.state();
        if *in_flight {
            *in_flight = false;
            drop(in_flight);
            self.released.notify_all();
        }
    }
}

struct ShellVersionSlotGuard<'a>(&'a ShellVersionSlot);

impl Drop for ShellVersionSlotGuard<'_> {
    fn drop(&mut self) {
        self.0.release();
    }
}

static SHELL_VERSION_SLOT: ShellVersionSlot = ShellVersionSlot::new();

/// Blocking lookup on the worker. Establishment inside `build`
/// has no zbus timeout, so `deadline` is rechecked between
/// phases instead of re-budgeting each one.
fn shell_version_via_session_bus(deadline: Instant) -> Result<String, String> {
    let remaining = deadline
        .checked_duration_since(Instant::now())
        .filter(|remaining| !remaining.is_zero())
        .ok_or_else(|| "ShellVersion lookup timed out".to_owned())?;
    let connection = zbus::blocking::connection::Builder::session()
        .and_then(|builder| builder.method_timeout(remaining).build())
        .map_err(|error| error.to_string())?;
    if deadline
        .checked_duration_since(Instant::now())
        .is_none_or(|left| left.is_zero())
    {
        return Err("ShellVersion lookup timed out".to_owned());
    }
    let proxy = zbus::blocking::Proxy::new(
        &connection,
        SHELL_BUS,
        SHELL_OBJECT_PATH,
        "org.freedesktop.DBus.Properties",
    )
    .map_err(|error| error.to_string())?;
    if deadline
        .checked_duration_since(Instant::now())
        .is_none_or(|left| left.is_zero())
    {
        return Err("ShellVersion lookup timed out".to_owned());
    }
    let reply = proxy
        .call_method("Get", &("org.gnome.Shell", "ShellVersion"))
        .map_err(|error| error.to_string())?;
    let value: zbus::zvariant::OwnedValue = reply
        .body()
        .deserialize()
        .map_err(|error| error.to_string())?;
    String::try_from(value).map_err(|_| "ShellVersion is not a string".to_owned())
}

impl ShellVersionProvider for DBusShellVersionProvider {
    fn shell_version(&self) -> Result<String, String> {
        // The one deadline covers the slot wait, spawn, and the
        // lookup itself. On timeout the worker keeps the slot
        // until it exits; a later call then retries.
        let deadline = Instant::now() + SHELL_VERSION_TIMEOUT;
        if !SHELL_VERSION_SLOT.claim_until(deadline) {
            return Err("ShellVersion lookup timed out waiting for in-flight lookup".to_owned());
        }
        let (sender, receiver) = channel();
        let spawned = std::thread::Builder::new()
            .name("shell-version-connect".to_owned())
            .spawn(move || {
                let guard = ShellVersionSlotGuard(&SHELL_VERSION_SLOT);
                let result = shell_version_via_session_bus(deadline);
                // Release before sending: a caller woken by the
                // send must never observe a still-held slot.
                drop(guard);
                let _ = sender.send(result);
            });
        if spawned.is_err() {
            SHELL_VERSION_SLOT.release();
            return Err("ShellVersion lookup worker spawn failed".to_owned());
        }
        match receiver.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(result) => result,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                Err("ShellVersion lookup timed out".to_owned())
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                Err("ShellVersion lookup worker exited without a result".to_owned())
            }
        }
    }
}

/// Provider for test-constructed backends that never proved a
/// version: every read fails closed.
struct UnavailableShellVersionProvider;

impl ShellVersionProvider for UnavailableShellVersionProvider {
    fn shell_version(&self) -> Result<String, String> {
        Err("no Shell version provider injected".to_owned())
    }
}

/// Extracts the `path` entry from a `GetExtensionInfo` reply. The reply
/// body is an `a{sv}` dictionary, not a bare variant, so callers
/// deserialize it as `HashMap<String, OwnedValue>`.
fn extension_path_from_info(info: &HashMap<String, zbus::zvariant::OwnedValue>) -> Option<PathBuf> {
    let path = info.get("path")?.downcast_ref::<&str>().ok()?;
    Some(PathBuf::from(path))
}

/// Extension-info build slot: held from before a build worker is
/// spawned until that worker exits. Only the worker clears it (via
/// [`ExtensionBuildGuard`], so panic exits clear it too), or the
/// spawn helper when spawning itself fails. The caller that times
/// out waiting for the result never stores to it: a caller-side
/// store raced the worker's clear and could stick at `true`
/// forever, disabling discovery until restart.
static EXTENSION_BUILD_IN_FLIGHT: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

struct ExtensionBuildGuard;

impl Drop for ExtensionBuildGuard {
    fn drop(&mut self) {
        EXTENSION_BUILD_IN_FLIGHT.store(false, std::sync::atomic::Ordering::SeqCst);
    }
}

/// Claim the single build slot, waiting for any in-flight build to
/// finish until `deadline`. A concurrent caller therefore waits
/// for a healthy in-flight build and then builds itself, instead
/// of getting a false no-discovery result; only a build still in
/// flight at the deadline makes this return `Ok(false)` (no second
/// build worker is ever stacked). The gate is consulted before
/// every claim attempt, so a superseded caller stops promptly
/// (`Err(())`) instead of waiting out the deadline, and never
/// claims the slot.
fn claim_extension_build(deadline: Instant, gate: &dyn Fn() -> bool) -> Result<bool, ()> {
    loop {
        if !gate() {
            return Err(());
        }
        // Deadline before claiming, and sleep capped to what
        // remains: a claim is never taken, nor a spawn handed
        // back, past the caller's budget.
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return Ok(false);
        };
        if remaining.is_zero() {
            return Ok(false);
        }
        if !EXTENSION_BUILD_IN_FLIGHT.swap(true, std::sync::atomic::Ordering::SeqCst) {
            return Ok(true);
        }
        std::thread::sleep(remaining.min(Duration::from_millis(5)));
    }
}

/// Claim the build slot and spawn `work` on a worker that owns the
/// slot until it exits. `Err(())` means the gate closed (before
/// the claim, during the slot wait, or just after claiming, in
/// which last case the just-claimed slot is handed back because
/// no worker exists to clear it yet). `Ok(None)` means another
/// build was still in flight at `deadline`, or spawning failed
/// (the slot is likewise cleared by this helper, no worker
/// existing to clear it).
fn spawn_extension_build<T: Send + 'static>(
    deadline: Instant,
    gate: &dyn Fn() -> bool,
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<Option<std::sync::mpsc::Receiver<T>>, ()> {
    match claim_extension_build(deadline, gate) {
        Err(()) => return Err(()),
        Ok(false) => return Ok(None),
        Ok(true) => {}
    }
    if !gate() {
        EXTENSION_BUILD_IN_FLIGHT.store(false, std::sync::atomic::Ordering::SeqCst);
        return Err(());
    }
    let (sender, receiver) = std::sync::mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("extension-info-connect".to_owned())
        .spawn(move || {
            let _guard = ExtensionBuildGuard;
            let _ = sender.send(work());
        });
    match spawned {
        Ok(_) => Ok(Some(receiver)),
        Err(_) => {
            EXTENSION_BUILD_IN_FLIGHT.store(false, std::sync::atomic::Ordering::SeqCst);
            Ok(None)
        }
    }
}

pub struct DBusExtensionInfoResolver;

impl ExtensionInfoResolver for DBusExtensionInfoResolver {
    fn extension_path(&self) -> Option<PathBuf> {
        self.extension_path_inner(&|| true).ok().flatten()
    }
}

impl DBusExtensionInfoResolver {
    /// Gate-checked discovery for the fenced reapply entry: the gate
    /// runs before the lookup, throughout the build-slot wait, and
    /// repeatedly while the lookup worker runs, so a superseded
    /// caller stops promptly and dispatches no further D-Bus I/O.
    /// `Err(())` means the gate closed; `Ok(None)` keeps the ungated
    /// failure semantics (no bus, no interface, unknown uuid).
    fn extension_path_gated(&self, gate: &dyn Fn() -> bool) -> Result<Option<PathBuf>, ()> {
        self.extension_path_inner(gate)
    }

    fn extension_path_inner(&self, gate: &dyn Fn() -> bool) -> Result<Option<PathBuf>, ()> {
        const DBUS_TIMEOUT: Duration = Duration::from_secs(2);
        if !gate() {
            return Err(());
        }
        // One deadline bounds the whole lookup (slot wait, build,
        // call); no phase re-budgets. Build and call run on the
        // single slot-owning worker because a `zbus` build has no
        // timeout of its own and its method timeout is fixed at
        // build time, so neither alone holds the caller's bound.
        // The caller polls gate and deadline; on either it sets
        // `abort` (the worker then dispatches nothing further) and
        // returns promptly. A call genuinely already dispatched
        // may still finish on the worker after the caller returns,
        // bounded by the method timeout set from the remaining
        // budget; the worker clears the slot when it exits.
        let deadline = Instant::now() + DBUS_TIMEOUT;
        let abort = Arc::new(AtomicBool::new(false));
        let worker_abort = Arc::clone(&abort);
        let receiver = match spawn_extension_build(deadline, gate, move || {
            let aborted = || worker_abort.load(Ordering::SeqCst);
            let remaining = deadline.checked_duration_since(Instant::now())?;
            if remaining.is_zero() || aborted() {
                return None;
            }
            let Ok(connection) = zbus::blocking::connection::Builder::session()
                .and_then(|builder| builder.method_timeout(remaining).build())
            else {
                return None;
            };
            if aborted() {
                return None;
            }
            let remaining = deadline.checked_duration_since(Instant::now())?;
            if remaining.is_zero() {
                return None;
            }
            let Ok(proxy) = zbus::blocking::Proxy::new(
                &connection,
                SHELL_EXTENSIONS_BUS,
                SHELL_EXTENSIONS_PATH,
                SHELL_EXTENSIONS_INTERFACE,
            ) else {
                return None;
            };
            let remaining = deadline.checked_duration_since(Instant::now())?;
            if remaining.is_zero() || aborted() {
                return None;
            }
            let Ok(reply) = proxy.call_method("GetExtensionInfo", &(GNOME_EXTENSION_UUID,)) else {
                return None;
            };
            let Ok(info) = reply
                .body()
                .deserialize::<HashMap<String, zbus::zvariant::OwnedValue>>()
            else {
                return None;
            };
            extension_path_from_info(&info)
        }) {
            Err(()) => return Err(()),
            Ok(None) => return Ok(None),
            Ok(Some(receiver)) => receiver,
        };
        loop {
            if !gate() {
                abort.store(true, Ordering::SeqCst);
                return Err(());
            }
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                abort.store(true, Ordering::SeqCst);
                return Ok(None);
            };
            // A disconnect is a finished worker with no result,
            // so it takes the same post-receive recheck as a
            // value: the gate may have closed, or the deadline
            // crossed, while the receive was in flight, and
            // neither may publish a success. No abort is set on
            // either path - the worker has already finished.
            let received = match receiver.recv_timeout(remaining.min(Duration::from_millis(5))) {
                Ok(path) => path,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => None,
            };
            if !gate() {
                return Err(());
            }
            if deadline.checked_duration_since(Instant::now()).is_none() {
                return Ok(None);
            }
            return Ok(received);
        }
    }
}

/// Environment snapshot used for resolution. Tests inject fixed values so
/// resolution never depends on the host session.
#[derive(Debug, Clone, Default)]
pub struct GnomeEnv {
    pub schemadir_override: Option<PathBuf>,
    pub extension_schemas_dir: Option<PathBuf>,
    pub xdg_data_home: Option<PathBuf>,
    pub xdg_data_dirs: Vec<PathBuf>,
    /// Directory for reset backups (`$XDG_CONFIG_HOME/omnitiler` or
    /// `~/.config/omnitiler`); `None` when neither is derivable, in which
    /// case backup and reset refuses instead of falling back to the cwd.
    pub config_dir: Option<PathBuf>,
}

fn config_dir_for(xdg_config_home: Option<&OsStr>, home: Option<&OsStr>) -> Option<PathBuf> {
    xdg_config_home
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            home.filter(|dir| !dir.is_empty())
                .map(|dir| Path::new(dir).join(".config"))
        })
        .map(|dir| dir.join("omnitiler"))
}

fn config_dir_from_process() -> Option<PathBuf> {
    config_dir_for(
        env::var_os("XDG_CONFIG_HOME").as_deref(),
        env::var_os("HOME").as_deref(),
    )
}

impl GnomeEnv {
    #[must_use]
    pub fn from_process() -> Self {
        let override_dir = env::var_os(SCHEMADIR_ENV)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from);
        let xdg_data_home = env::var_os("XDG_DATA_HOME")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                env::var_os("HOME")
                    .filter(|value| !value.is_empty())
                    .map(|home| PathBuf::from(home).join(".local/share"))
            });
        let xdg_data_dirs = env::var_os("XDG_DATA_DIRS")
            .filter(|value| !value.is_empty())
            .map(|value| {
                env::split_paths(&value)
                    .filter(|path| !path.as_os_str().is_empty())
                    .collect()
            })
            .unwrap_or_else(|| {
                vec![
                    PathBuf::from("/usr/local/share"),
                    PathBuf::from("/usr/share"),
                ]
            });
        let config_dir = config_dir_from_process();
        Self {
            schemadir_override: override_dir,
            extension_schemas_dir: None,
            xdg_data_home,
            xdg_data_dirs,
            config_dir,
        }
    }
}

fn schema_dir_candidates(env: &GnomeEnv) -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(dir) = &env.schemadir_override {
        candidates.push(dir.clone());
    }
    if let Some(dir) = &env.extension_schemas_dir {
        candidates.push(dir.clone());
    }
    if let Some(home) = &env.xdg_data_home {
        candidates.push(
            home.join("gnome-shell/extensions")
                .join(GNOME_EXTENSION_UUID)
                .join("schemas"),
        );
    }
    for base in &env.xdg_data_dirs {
        candidates.push(
            base.join("gnome-shell/extensions")
                .join(GNOME_EXTENSION_UUID)
                .join("schemas"),
        );
        candidates.push(base.join("glib-2.0/schemas"));
    }
    candidates
}

/// True when `gsettings list-keys` at `location` reports every owned key.
/// A directory holding any `gschemas.compiled` is not enough: an older or
/// foreign extension build earlier in the chain must not shadow the
/// supported schema. The system-default candidate goes through the same
/// probe without `--schemadir`, so no hard-coded compile directory is
/// consulted.
fn supports_owned_keys(
    runner: &dyn CommandRunner,
    program: &str,
    location: &SchemaLocation,
) -> bool {
    let mut args: Vec<String> = Vec::new();
    if let SchemaLocation::Dir(dir) = location {
        args.push("--schemadir".to_owned());
        args.push(dir.to_string_lossy().into_owned());
    }
    args.push("list-keys".to_owned());
    args.push(GNOME_SCHEMA_ID.to_owned());
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let Ok(output) = runner.run(program, &refs) else {
        return false;
    };
    if !output.success {
        return false;
    }
    let listed: Vec<&str> = output
        .stdout
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    owned_keys()
        .iter()
        .all(|key| listed.contains(&key.as_str()))
}

/// Resolved schema location: `Some(dir)` passes `--schemadir <dir>`; `None`
/// is the compiled system default.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SchemaLocation {
    Dir(PathBuf),
    SystemDefault,
}

fn resolve_schema_location(
    env: &GnomeEnv,
    runner: &dyn CommandRunner,
    program: &str,
) -> Result<SchemaLocation, GnomeSettingsError> {
    match resolve_schema_location_gated(env, runner, program, &|| true) {
        Ok(location) => Ok(location),
        Err(ResolveFailure::SchemaMissing(error)) => Err(error),
        // Unreachable: the always-true gate above never closes.
        Err(ResolveFailure::GateClosed) => Err(GnomeSettingsError::SchemaMissing {
            detail: "schema resolution gate closed unexpectedly".to_owned(),
        }),
        // Unreachable: this entry point reads no payload.
        Err(ResolveFailure::PayloadInvalid(error)) => Err(error),
    }
}

/// Why gated schema resolution stopped: the caller's gate closed
/// (ownership lost), or no candidate carried the supported keys.
#[derive(Debug)]
enum ResolveFailure {
    GateClosed,
    SchemaMissing(GnomeSettingsError),
    PayloadInvalid(GnomeSettingsError),
}

/// Candidate locations in resolution priority order: every directory
/// candidate, then the compiled system default.
fn schema_locations(env: &GnomeEnv) -> impl Iterator<Item = SchemaLocation> {
    schema_dir_candidates(env)
        .into_iter()
        .map(SchemaLocation::Dir)
        .chain(std::iter::once(SchemaLocation::SystemDefault))
}

fn schema_missing() -> ResolveFailure {
    ResolveFailure::SchemaMissing(GnomeSettingsError::SchemaMissing {
        detail: format!(
            "no compiled {GNOME_SCHEMA_ID} schema carrying the supported keys found (set {SCHEMADIR_ENV} or install the GNOME extension)"
        ),
    })
}

/// Gate-checked resolution for the fenced reapply entry: the gate is
/// consulted before each candidate probe (`gsettings list-keys`), so
/// an already-superseded caller performs no probe I/O at all, and a
/// caller superseded mid-chain stops before the next probe.
fn resolve_schema_location_gated(
    env: &GnomeEnv,
    runner: &dyn CommandRunner,
    program: &str,
    gate: &dyn Fn() -> bool,
) -> Result<SchemaLocation, ResolveFailure> {
    for location in schema_locations(env) {
        if !gate() {
            return Err(ResolveFailure::GateClosed);
        }
        if supports_owned_keys(runner, program, &location) {
            return Ok(location);
        }
    }
    Err(schema_missing())
}

/// One borrowed scan of a candidate's `list-recursively` output:
/// `Ok(None)` when any supported key is absent (unsupported
/// candidate), otherwise the payload string parsed from the single
/// own-schema `payload_key` line. A supported candidate whose
/// payload line is missing, duplicated or malformed is an error
/// there, never a reason to fall through to a later candidate.
fn payload_if_supported(
    stdout: &str,
    payload_key: &str,
) -> Result<Option<String>, GnomeSettingsError> {
    let owned = owned_keys();
    let mut seen = vec![false; owned.len()];
    let mut payload: Option<&str> = None;
    let mut duplicated = false;
    for line in stdout.lines() {
        let mut parts = line.splitn(3, ' ');
        let (Some(schema), Some(key), Some(value)) = (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        if schema != GNOME_SCHEMA_ID {
            continue;
        }
        if key == payload_key {
            duplicated |= payload.replace(value).is_some();
        } else if let Ok(index) = owned.binary_search_by(|probe| probe.as_str().cmp(key)) {
            seen[index] = true;
        }
    }
    if seen.iter().any(|present| !present) {
        return Ok(None);
    }
    let invalid = |detail: String| GnomeSettingsError::InvalidValue { detail };
    match payload {
        Some(value) if !duplicated => parse_gvariant_string(value.trim())
            .map(Some)
            .map_err(|detail| invalid(format!("{GNOME_SCHEMA_ID} {payload_key}: {detail}"))),
        Some(_) => Err(invalid(format!(
            "{GNOME_SCHEMA_ID} {payload_key}: duplicated in list-recursively output"
        ))),
        None => Err(invalid(format!(
            "{GNOME_SCHEMA_ID} {payload_key}: missing from list-recursively output"
        ))),
    }
}

/// Combined gated resolution for the fenced reapply entry: one
/// `list-recursively` per candidate (same priority and supported-key
/// requirement as [`resolve_schema_location_gated`]) both proves the
/// candidate and carries the payload, replacing the standalone
/// `list-keys` probe plus a separate payload `get`. The gate is
/// consulted before each candidate command exactly as in the probe
/// chain.
fn resolve_schema_location_with_payload_gated(
    env: &GnomeEnv,
    runner: &dyn CommandRunner,
    program: &str,
    gate: &dyn Fn() -> bool,
    payload_key: &str,
) -> Result<(SchemaLocation, String), ResolveFailure> {
    for location in schema_locations(env) {
        if !gate() {
            return Err(ResolveFailure::GateClosed);
        }
        let mut args: Vec<String> = Vec::new();
        if let SchemaLocation::Dir(dir) = &location {
            args.push("--schemadir".to_owned());
            args.push(dir.to_string_lossy().into_owned());
        }
        args.push("list-recursively".to_owned());
        args.push(GNOME_SCHEMA_ID.to_owned());
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        let Ok(output) = runner.run(program, &refs) else {
            continue;
        };
        if !output.success {
            continue;
        }
        let Some(payload) = payload_if_supported(&output.stdout, payload_key)
            .map_err(ResolveFailure::PayloadInvalid)?
        else {
            continue;
        };
        return Ok((location, payload));
    }
    Err(schema_missing())
}

/// Backend-owned keys in digest order is not required; the digest covers the
/// exact raw text of every owned key (plus the host-only keys:
/// `debug-logging`, the two pager keys, and `first-run-completed`), so any
/// external write changes the token.
fn gsettings_key_for_field(field_id: &str) -> Option<Cow<'_, str>> {
    if field_id == catalog::FIELD_FOCUS_FOLLOWS_CURSOR {
        return Some(Cow::Borrowed(FOCUS_FOLLOWS_CURSOR_KEY));
    }
    if field_id == catalog::FIELD_CURSOR_WARP {
        return Some(Cow::Borrowed("cursor-warp"));
    }
    Some(Cow::Owned(field_id.replace('.', "-")))
}

#[cfg(test)]
fn field_id_for_gsettings_key(key: &str) -> Option<&'static str> {
    if key == FOCUS_FOLLOWS_CURSOR_KEY {
        return Some(catalog::FIELD_FOCUS_FOLLOWS_CURSOR);
    }
    if key == "cursor-warp" {
        return Some(catalog::FIELD_CURSOR_WARP);
    }
    catalog::ALL_FIELDS
        .iter()
        .find(|field| field.id.replace('.', "-") == key)
        .map(|field| field.id)
}

/// All GSettings keys this backend owns for digest and load purposes:
/// every mapped catalog key plus the two host-only keys.
fn owned_keys() -> Vec<String> {
    let mut keys: Vec<String> = catalog::ALL_FIELDS
        .iter()
        .filter_map(|field| gsettings_key_for_field(field.id).map(|key| key.into_owned()))
        .collect();
    keys.push(DEBUG_LOGGING_KEY.to_owned());
    keys.push(TOP_BAR_PAGER_KEY.to_owned());
    keys.push(REPLACE_ACTIVITIES_BUTTON_KEY.to_owned());
    keys.push(PER_DISPLAY_WORKSPACES_KEY.to_owned());
    keys.push(FIRST_RUN_COMPLETED_KEY.to_owned());
    keys.sort();
    keys.dedup();
    keys
}

fn escape_gvariant_string(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\'' => out.push_str("\\'"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            _ => out.push(ch),
        }
    }
    out
}

fn format_value(value: &PortableValue) -> String {
    match value {
        PortableValue::Bool(v) => v.to_string(),
        PortableValue::Int(v) => v.to_string(),
        PortableValue::Float(v) => {
            if v.is_finite() {
                format!("{v}")
            } else {
                "0.0".to_owned()
            }
        }
        PortableValue::Text(v) => format!("'{}'", escape_gvariant_string(v)),
    }
}

fn format_bool_header(value: bool) -> &'static str {
    if value { "true" } else { "false" }
}

/// Minimal `gsettings get` text decoding, one type at a time.
fn parse_value(field: &FieldDef, raw: &str) -> Result<PortableValue, String> {
    let text = raw.trim();
    match field.field_type {
        FieldType::Bool => match text {
            "true" => Ok(PortableValue::Bool(true)),
            "false" => Ok(PortableValue::Bool(false)),
            _ => Err(format!("expected boolean, got {text:?}")),
        },
        FieldType::Int => text
            .parse::<i32>()
            .map(PortableValue::Int)
            .map_err(|_| format!("expected integer, got {text:?}")),
        FieldType::Float => text
            .parse::<f64>()
            .map(PortableValue::Float)
            .map_err(|_| format!("expected number, got {text:?}")),
        FieldType::Enum | FieldType::ColorRgb | FieldType::ColorArgb => {
            parse_gvariant_string(text).map(PortableValue::Text)
        }
    }
}

fn parse_gvariant_string(text: &str) -> Result<String, String> {
    let bytes = text.as_bytes();
    if bytes.len() < 2 || bytes[0] != b'\'' || bytes[bytes.len() - 1] != b'\'' {
        return Err(format!("expected quoted string, got {text:?}"));
    }
    let inner = &text[1..text.len() - 1];
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('\\') => out.push('\\'),
                Some('\'') => out.push('\''),
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some('t') => out.push('\t'),
                Some(other) => {
                    out.push(other);
                }
                None => return Err("trailing escape in string value".to_owned()),
            }
        } else {
            out.push(ch);
        }
    }
    Ok(out)
}

fn parse_bool_raw(raw: &str) -> Result<bool, String> {
    match raw.trim() {
        "true" => Ok(true),
        "false" => Ok(false),
        other => Err(format!("expected boolean, got {other:?}")),
    }
}

/// GNOME's border-radius default (the schema default above): GNOME
/// reads 10 where the shared catalog default is 6. Saved gsettings
/// values always win on load; this only seeds missing/invalid reads
/// and the save fallback.
const GNOME_DEFAULT_BORDER_RADIUS: f64 = 10.0;

fn catalog_default_value(field: &FieldDef) -> PortableValue {
    if field.id == catalog::FIELD_BORDER_RADIUS {
        return PortableValue::Float(GNOME_DEFAULT_BORDER_RADIUS);
    }
    match field.default {
        SettingValue::Bool(v) => PortableValue::Bool(v),
        SettingValue::Int(v) => PortableValue::Int(v),
        SettingValue::Float(v) => PortableValue::Float(v),
        SettingValue::Text(v) => PortableValue::Text(v.to_owned()),
    }
}

fn digest_of(raw_values: &BTreeMap<String, String>) -> [u8; 32] {
    let mut hasher = Sha256::new();
    for (key, value) in raw_values {
        hasher.update(key.as_bytes());
        hasher.update(b"=");
        hasher.update(value.as_bytes());
        hasher.update(b"\n");
    }
    hasher.finalize().into()
}

fn refusal(field_id: &str, reason: impl Into<String>) -> SettingsRefusal {
    SettingsRefusal::new(field_id.to_owned(), reason.into())
}

/// GSettings key behind one host-only platform boolean field, if this
/// lane owns the field at all.
fn platform_bool_key(id: &str) -> Option<&'static str> {
    match id {
        "debug-logging" => Some(DEBUG_LOGGING_KEY),
        TOP_BAR_PAGER_FIELD_ID => Some(TOP_BAR_PAGER_KEY),
        REPLACE_ACTIVITIES_BUTTON_FIELD_ID => Some(REPLACE_ACTIVITIES_BUTTON_KEY),
        PER_DISPLAY_WORKSPACES_FIELD_ID => Some(PER_DISPLAY_WORKSPACES_KEY),
        _ => None,
    }
}

/// Major version from a `ShellVersion` string such as `50.2`.
/// Strict: the whole string must be dot-separated numeric
/// components, so `50foo`, `50.`, `.5`, and empty input all
/// prove nothing (`None`).
fn parse_shell_major(version: &str) -> Option<u32> {
    let mut parts = version.split('.');
    let major = parts.next()?;
    if major.is_empty() || !major.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if parts.any(|part| part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit())) {
        return None;
    }
    major.parse().ok()
}

/// The platform-field lane covers only the host-only boolean toggles.
/// `focus-follows-cursor` is an ordinary catalog field and is written by
/// the bulk lane, so it refuses here instead of duplicating that path.
fn plan_platform_bool(
    id: &str,
    value: &PlatformFieldValue,
) -> Result<(&'static str, bool), String> {
    let Some(key) = platform_bool_key(id) else {
        return Err(format!(
            "field {id} is not writable through the GNOME platform-field lane"
        ));
    };
    match value {
        PlatformFieldValue::Toggle(enabled) => Ok((key, *enabled)),
        PlatformFieldValue::Select(_) => Err(format!("field {id} takes a boolean value")),
    }
}

/// The `gsettings` read/write seam over one resolved schema location.
#[derive(Clone)]
pub struct GnomeSettingsStore {
    runner: Arc<dyn CommandRunner>,
    program: String,
    location: SchemaLocation,
}

impl GnomeSettingsStore {
    #[must_use]
    pub fn new(location: SchemaLocation) -> Self {
        Self {
            runner: Arc::new(ProcessRunner),
            program: "gsettings".to_owned(),
            location,
        }
    }

    #[must_use]
    pub fn with_runner(
        runner: Arc<dyn CommandRunner>,
        program: impl Into<String>,
        location: SchemaLocation,
    ) -> Self {
        Self {
            runner,
            program: program.into(),
            location,
        }
    }

    fn args(&self, tail: Vec<String>) -> Vec<String> {
        let mut args = Vec::new();
        if let SchemaLocation::Dir(dir) = &self.location {
            args.push("--schemadir".to_owned());
            args.push(dir.to_string_lossy().into_owned());
        }
        args.extend(tail);
        args
    }

    fn run(&self, tail: Vec<String>) -> Result<CommandOutput, GnomeSettingsError> {
        self.run_with_env(tail, &[])
    }

    fn run_with_env(
        &self,
        tail: Vec<String>,
        env: &[(String, String)],
    ) -> Result<CommandOutput, GnomeSettingsError> {
        let args = self.args(tail);
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        let output = self
            .runner
            .run_with_env(&self.program, &refs, env)
            .map_err(|detail| GnomeSettingsError::CommandFailed { detail })?;
        if !output.success {
            let detail = {
                let stderr = output.stderr.trim();
                if stderr.is_empty() {
                    format!("{} exited unsuccessfully", self.program)
                } else {
                    // Bound the message so a hostile path or key cannot grow
                    // error text without limit.
                    stderr.chars().take(240).collect()
                }
            };
            return Err(GnomeSettingsError::CommandFailed { detail });
        }
        Ok(output)
    }

    fn get_raw(&self, key: &str) -> Result<String, GnomeSettingsError> {
        let output = self.run(vec![
            "get".to_owned(),
            GNOME_SCHEMA_ID.to_owned(),
            key.to_owned(),
        ])?;
        Ok(output.stdout.trim().to_owned())
    }

    fn set_raw(&self, key: &str, value_text: &str) -> Result<(), GnomeSettingsError> {
        self.run(vec![
            "set".to_owned(),
            GNOME_SCHEMA_ID.to_owned(),
            key.to_owned(),
            value_text.to_owned(),
        ])?;
        Ok(())
    }

    fn reset_key(&self, key: &str) -> Result<(), GnomeSettingsError> {
        self.run(vec![
            "reset".to_owned(),
            GNOME_SCHEMA_ID.to_owned(),
            key.to_owned(),
        ])?;
        Ok(())
    }

    /// Read one `as` (string vector) key from an arbitrary schema and
    /// decode it with [`gnome_shortcuts::parse_strv_value`]. The schema
    /// id is caller-supplied (foreign schemas such as
    /// `org.gnome.mutter` have no `--schemadir`); the resolved location
    /// still controls `--schemadir` for our own schema. `env` carries
    /// per-child backend isolation when a caller needs it.
    pub fn get_strv(
        &self,
        schema_id: &str,
        key: &str,
        env: &[(String, String)],
    ) -> Result<Vec<String>, GnomeSettingsError> {
        let output = self.run_with_env(
            vec!["get".to_owned(), schema_id.to_owned(), key.to_owned()],
            env,
        )?;
        gnome_shortcuts::parse_strv_value(output.stdout.trim()).map_err(|error| {
            GnomeSettingsError::InvalidValue {
                detail: format!("{schema_id} {key}: {error}"),
            }
        })
    }

    /// Write one `as` key and read it back, refusing when the read-back
    /// does not equal the requested entries. `gsettings set` can exit
    /// successfully while the backend write fails, so a success exit
    /// alone is not proof the value landed (same rule as the owned
    /// scalar lane). The requested entries are handed back verbatim on
    /// success through the read-back comparison; unknown entries the
    /// caller preserved therefore survive exactly as written.
    pub fn set_strv_verified(
        &self,
        schema_id: &str,
        key: &str,
        entries: &[String],
        env: &[(String, String)],
    ) -> Result<(), GnomeSettingsError> {
        self.run_with_env(
            vec![
                "set".to_owned(),
                schema_id.to_owned(),
                key.to_owned(),
                gnome_shortcuts::format_strv_value(entries),
            ],
            env,
        )?;
        let current = self.get_strv(schema_id, key, env)?;
        if current.as_slice() == entries {
            Ok(())
        } else {
            Err(GnomeSettingsError::CommandFailed {
                detail: format!(
                    "gsettings reported success but {schema_id} {key} did not take the written value"
                ),
            })
        }
    }

    /// One `list-recursively` snapshot of an arbitrary schema as raw
    /// `key -> gvariant text`, scoped to exact schema lines. A
    /// duplicated key line is malformed output and fails closed.
    pub(crate) fn list_recursively_raw(
        &self,
        schema_id: &str,
        env: &[(String, String)],
    ) -> Result<BTreeMap<String, String>, GnomeSettingsError> {
        let output = self.run_with_env(
            vec!["list-recursively".to_owned(), schema_id.to_owned()],
            env,
        )?;
        let mut raw = BTreeMap::new();
        for line in output.stdout.lines() {
            let mut parts = line.splitn(3, ' ');
            let (Some(schema), Some(key), Some(value)) = (parts.next(), parts.next(), parts.next())
            else {
                continue;
            };
            if schema != schema_id {
                continue;
            }
            if raw
                .insert(key.to_owned(), value.trim().to_owned())
                .is_some()
            {
                return Err(GnomeSettingsError::InvalidValue {
                    detail: format!("{schema_id} {key}: duplicated in list-recursively output"),
                });
            }
        }
        Ok(raw)
    }

    /// One `list-recursively` snapshot of the owned keys. Shortcut `strv`
    /// keys are not owned here: the ordinary lane neither reads them into
    /// the digest nor writes them, so they survive untouched.
    fn read_all_raw(&self) -> Result<BTreeMap<String, String>, GnomeSettingsError> {
        let output = self.run(vec![
            "list-recursively".to_owned(),
            GNOME_SCHEMA_ID.to_owned(),
        ])?;
        parse_recursive_snapshot(&output.stdout)
    }

    /// Write one catalog value and read it back. `gsettings set` can exit
    /// successfully while the backend write fails, so a success exit alone
    /// is not proof the value landed.
    fn set_and_verify_field(
        &self,
        field: &FieldDef,
        key: &str,
        desired: &PortableValue,
    ) -> Result<(), GnomeSettingsError> {
        self.set_raw(key, &format_value(desired))?;
        let current = self.get_raw(key)?;
        match parse_value(field, &current) {
            Ok(value) if &value == desired => Ok(()),
            _ => Err(GnomeSettingsError::CommandFailed {
                detail: format!(
                    "gsettings reported success but {key} did not take the written value"
                ),
            }),
        }
    }

    fn set_and_verify_bool(&self, key: &str, enabled: bool) -> Result<(), GnomeSettingsError> {
        self.set_raw(key, format_bool_header(enabled))?;
        let current = self.get_raw(key)?;
        match parse_bool_raw(&current) {
            Ok(value) if value == enabled => Ok(()),
            _ => Err(GnomeSettingsError::CommandFailed {
                detail: format!(
                    "gsettings reported success but {key} did not take the written value"
                ),
            }),
        }
    }

    fn monitor_args(&self) -> Vec<String> {
        self.args(vec!["monitor".to_owned(), GNOME_SCHEMA_ID.to_owned()])
    }
}

/// Test seam holder: the store plus the env/resolver used to build it, so
/// unit tests can assert the exact `--schemadir` resolution without touching
/// the host session.
pub struct GnomeSettingsBackend {
    store: GnomeSettingsStore,
    control: Arc<dyn DaemonControlClient>,
    env: GnomeEnv,
    location: SchemaLocation,
    monitor: MonitorHandle,
    shortcuts: GnomeShortcutBackend,
    shell_version_provider: Arc<dyn ShellVersionProvider>,
}

struct MonitorHandle {
    stop: Option<Arc<AtomicBool>>,
    child: Option<Mutex<Option<ProcessChild>>>,
    watch: Option<Mutex<Option<Receiver<ExternalChange>>>>,
}

impl MonitorHandle {
    fn stopped() -> Self {
        Self {
            stop: None,
            child: None,
            watch: None,
        }
    }

    fn subscribe(&self) -> Option<ExternalChangeWatch> {
        self.watch
            .as_ref()
            .and_then(|slot| slot.lock().ok())
            .and_then(|mut guard| guard.take())
    }
}

impl Drop for MonitorHandle {
    fn drop(&mut self) {
        if let Some(stop) = &self.stop {
            stop.store(true, Ordering::Relaxed);
        }
        if let Some(slot) = &self.child
            && let Ok(mut guard) = slot.lock()
            && let Some(mut child) = guard.take()
        {
            child.kill();
        }
    }
}

/// Offline control client used when no session bus is configured. Every call
/// reports `Transport` (unreachable daemon); the Settings window still opens
/// in offline-config mode, matching the shared control-plane contract.
struct OfflineControl;

impl DaemonControlClient for OfflineControl {
    fn get_health_snapshot(
        &self,
    ) -> Result<crate::daemon_control::DaemonHealthSnapshot, DaemonControlError> {
        Err(DaemonControlError::Transport)
    }
    fn notify_settings_changed(&self, _revision: u64) -> Result<(), DaemonControlError> {
        Err(DaemonControlError::UnsupportedOperation)
    }
    fn begin_capture_pause(
        &self,
        _client_pid: u32,
        _lease_id: std::num::NonZeroU64,
        _ttl_ms: u32,
    ) -> Result<crate::daemon_control::CapturePauseMode, DaemonControlError> {
        Err(DaemonControlError::Transport)
    }
    fn renew_capture_pause(
        &self,
        _lease_id: std::num::NonZeroU64,
        _ttl_ms: u32,
    ) -> Result<(), DaemonControlError> {
        Err(DaemonControlError::Transport)
    }
    fn end_capture_pause(&self, _lease_id: std::num::NonZeroU64) -> Result<(), DaemonControlError> {
        Err(DaemonControlError::Transport)
    }
    fn set_log_level(
        &self,
        _level: crate::diagnostics::ActiveLogLevel,
    ) -> Result<crate::diagnostics::ActiveLogLevel, DaemonControlError> {
        Err(DaemonControlError::Transport)
    }
    fn get_sanitized_world_summary(&self) -> Result<String, DaemonControlError> {
        Err(DaemonControlError::Transport)
    }
    fn restore_shortcut_preimage(&self) -> Result<(), DaemonControlError> {
        Err(DaemonControlError::Transport)
    }
}

fn load_from_raw(raw: &BTreeMap<String, String>) -> (PortableSettingsV2, Vec<SettingsRefusal>) {
    let mut settings = PortableSettingsV2::platform_default(HostPlatform::Gnome);
    let mut refusals = Vec::new();
    // Seed the GNOME radius default so a missing or refused raw
    // value falls back to 10, not the shared catalog 6; a valid
    // raw value (saved or schema default) overwrites it below.
    if let Err(error) = settings.set(
        catalog::FIELD_BORDER_RADIUS,
        PortableValue::Float(GNOME_DEFAULT_BORDER_RADIUS),
    ) {
        refusals.push(error);
    }
    for field in catalog::ALL_FIELDS {
        let Some(key) = gsettings_key_for_field(field.id) else {
            continue;
        };
        let Some(raw_value) = raw.get(key.as_ref()) else {
            continue;
        };
        match parse_value(field, raw_value) {
            Ok(value) => {
                if let Err(error) = settings.set(field.id, value) {
                    refusals.push(error);
                }
            }
            Err(reason) => refusals.push(refusal(
                if field.id == catalog::FIELD_FOCUS_FOLLOWS_CURSOR {
                    catalog::FIELD_FOCUS_FOLLOWS_CURSOR
                } else {
                    field.id
                },
                reason,
            )),
        }
    }
    (settings, refusals)
}

/// Create `dir` (and tighten it to owner-only on Unix) so reset backups,
/// which contain the full settings snapshot, stay private.
fn ensure_private_dir(dir: &Path) -> Result<(), GnomeSettingsError> {
    fs::create_dir_all(dir).map_err(|error| GnomeSettingsError::Io {
        detail: format!("could not create {}: {error}", dir.display()),
    })?;
    #[cfg(unix)]
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).map_err(|error| {
        GnomeSettingsError::Io {
            detail: format!("could not restrict {}: {error}", dir.display()),
        }
    })?;
    Ok(())
}

fn write_backup(raw: &BTreeMap<String, String>, dir: &Path) -> Result<PathBuf, GnomeSettingsError> {
    ensure_private_dir(dir)?;
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let mut text = String::new();
    for (key, value) in raw {
        text.push_str(&format!("{key}={value}\n"));
    }
    let mut attempt: u32 = 0;
    loop {
        let name = if attempt == 0 {
            format!("gnome-settings.reset.{seconds}.bak")
        } else {
            format!("gnome-settings.reset.{seconds}.{attempt}.bak")
        };
        let path = dir.join(name);
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        options.mode(0o600);
        match options.open(&path) {
            Ok(mut file) => {
                file.write_all(text.as_bytes())
                    .and_then(|()| file.sync_all())
                    .map_err(|error| GnomeSettingsError::Io {
                        detail: format!("could not write {}: {error}", path.display()),
                    })?;
                return Ok(path);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                attempt += 1;
                if attempt > 1000 {
                    return Err(GnomeSettingsError::Io {
                        detail: "could not allocate a unique backup name".to_owned(),
                    });
                }
            }
            Err(error) => {
                return Err(GnomeSettingsError::Io {
                    detail: format!("could not create {}: {error}", path.display()),
                });
            }
        }
    }
}

impl GnomeSettingsBackend {
    /// Production constructor: resolve the schema directory (`GN3`), probe
    /// that `gsettings` can read the schema, then connect the session-bus
    /// control client (lazily; a missing bus yields the offline client) and
    /// start the external-change monitor.
    pub fn new() -> Result<Self, GnomeSettingsError> {
        let mut env = GnomeEnv::from_process();
        // An explicit override wins without a D-Bus round trip.
        if env.schemadir_override.is_none()
            && env.extension_schemas_dir.is_none()
            && let Some(path) = DBusExtensionInfoResolver.extension_path()
        {
            env.extension_schemas_dir = Some(path.join("schemas"));
        }
        let runner: Arc<dyn CommandRunner> = Arc::new(ProcessRunner);
        let location = resolve_schema_location(&env, &*runner, "gsettings")?;
        let store = GnomeSettingsStore::with_runner(runner, "gsettings", location.clone());
        store.probe()?;
        let control: Arc<dyn DaemonControlClient> = match DBusDaemonControlClient::connect_default()
        {
            Ok(client) => Arc::new(client),
            Err(_) => Arc::new(OfflineControl),
        };
        let monitor = start_monitor(&store);
        let shortcuts = Self::shortcuts_for(&store, &env);
        Ok(Self {
            store,
            control,
            env,
            location,
            monitor,
            shortcuts,
            shell_version_provider: Arc::new(DBusShellVersionProvider),
        })
    }

    /// Test constructor over an injected runner/env/control. Still runs the
    /// fail-closed probe. No Shell version is proved through this
    /// constructor; use [`Self::with_parts_and_shell_version`]
    /// where a version matters.
    pub fn with_parts(
        store: GnomeSettingsStore,
        env: GnomeEnv,
        control: Arc<dyn DaemonControlClient>,
    ) -> Result<Self, GnomeSettingsError> {
        Self::with_parts_and_shell_version(
            store,
            env,
            control,
            Arc::new(UnavailableShellVersionProvider),
        )
    }

    /// Test constructor with an injected Shell-version provider.
    pub fn with_parts_and_shell_version(
        store: GnomeSettingsStore,
        env: GnomeEnv,
        control: Arc<dyn DaemonControlClient>,
        shell_version_provider: Arc<dyn ShellVersionProvider>,
    ) -> Result<Self, GnomeSettingsError> {
        store.probe()?;
        let location = store.location.clone();
        let shortcuts = Self::shortcuts_for(&store, &env);
        Ok(Self {
            store,
            control,
            env,
            location,
            monitor: MonitorHandle::stopped(),
            shortcuts,
            shell_version_provider,
        })
    }

    fn shortcuts_for(store: &GnomeSettingsStore, env: &GnomeEnv) -> GnomeShortcutBackend {
        let ledger_path = env
            .config_dir
            .as_ref()
            .map(|dir| dir.join(GNOME_SHORTCUT_PREIMAGE_FILE));
        GnomeShortcutBackend::new(store.clone(), ledger_path)
    }

    #[must_use]
    pub fn schema_location(&self) -> &SchemaLocation {
        &self.location
    }

    #[must_use]
    pub fn env(&self) -> &GnomeEnv {
        &self.env
    }

    fn load_raw(&self) -> Result<BTreeMap<String, String>, GnomeSettingsError> {
        self.store.read_all_raw()
    }

    fn token_for(&self, raw: &BTreeMap<String, String>) -> RevisionToken {
        RevisionToken::gnome_schema_digest(digest_of(raw))
    }

    fn save_draft(
        &self,
        expected: &RevisionToken,
        draft: &OrdinarySettingsDraft,
    ) -> Result<BTreeMap<String, String>, GnomeSettingsError> {
        // Compare and diff against one snapshot. GSettings does not make
        // the subsequent writes atomic with that comparison. Compare parsed
        // values so alternate text representations do not cause rewrites.
        let current = self.load_raw()?;
        if self.token_for(&current) != *expected {
            return Err(GnomeSettingsError::StaleRevision);
        }
        for field in catalog::ALL_FIELDS {
            let Some(key) = gsettings_key_for_field(field.id) else {
                continue;
            };
            let desired = draft
                .get(field.id)
                .unwrap_or_else(|| catalog_default_value(field));
            let observed = current
                .get(key.as_ref())
                .and_then(|raw| parse_value(field, raw).ok());
            if observed.as_ref() != Some(&desired) {
                self.store.set_and_verify_field(field, &key, &desired)?;
            }
        }
        self.load_raw()
    }
}

impl GnomeSettingsStore {
    fn probe(&self) -> Result<(), GnomeSettingsError> {
        // `list-keys` must report every owned key at the resolved location;
        // the SystemDefault tail of the chain fails closed here too.
        if supports_owned_keys(&*self.runner, &self.program, &self.location) {
            Ok(())
        } else {
            Err(GnomeSettingsError::SchemaMissing {
                detail: format!(
                    "schema {GNOME_SCHEMA_ID} is not available at the resolved location"
                ),
            })
        }
    }
}

/// Parse `gsettings list-recursively <schema>` output. GLib prints one
/// `<schema> <key> <gvariant>` line per key; only owned keys are kept and
/// every owned key must be present or the schema is the wrong build.
fn parse_recursive_snapshot(stdout: &str) -> Result<BTreeMap<String, String>, GnomeSettingsError> {
    let owned = owned_keys();
    let mut raw = BTreeMap::new();
    for line in stdout.lines() {
        let mut parts = line.splitn(3, ' ');
        let (Some(schema), Some(key), Some(value)) = (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        if schema != GNOME_SCHEMA_ID {
            continue;
        }
        if owned.iter().any(|owned| owned == key) {
            raw.insert(key.to_owned(), value.trim().to_owned());
        }
    }
    if let Some(missing) = owned.iter().find(|key| !raw.contains_key(key.as_str())) {
        return Err(GnomeSettingsError::SchemaMissing {
            detail: format!("schema {GNOME_SCHEMA_ID} is missing key {missing}"),
        });
    }
    Ok(raw)
}

fn start_monitor(store: &GnomeSettingsStore) -> MonitorHandle {
    let args = store.monitor_args();
    let (tx, rx): (Sender<ExternalChange>, Receiver<ExternalChange>) = channel();
    let stop = Arc::new(AtomicBool::new(false));
    match spawn_gsettings_monitor(&store.program, &args, owned_keys(), tx, Arc::clone(&stop)) {
        Some(child) => MonitorHandle {
            stop: Some(stop),
            child: Some(child),
            watch: Some(Mutex::new(Some(rx))),
        },
        None => MonitorHandle::stopped(),
    }
}

impl SettingsHostBackend for GnomeSettingsBackend {
    fn platform_name(&self) -> &'static str {
        "GNOME"
    }

    fn load_portable(&self) -> Result<LoadedSettings, SettingsLoadError> {
        let raw = self.load_raw().map_err(SettingsLoadError::from)?;
        let token = self.token_for(&raw);
        let (settings, refusals) = load_from_raw(&raw);
        Ok(LoadedSettings {
            settings,
            token,
            source: SettingsSource::Existing,
            refusals,
            backup_path: None,
        })
    }

    fn save_ordinary(
        &self,
        expected: &RevisionToken,
        draft: &OrdinarySettingsDraft,
    ) -> Result<RevisionToken, SettingsBackendError> {
        let refusals = draft.validate();
        if !refusals.is_empty() {
            return Err(boxed(GnomeSettingsError::InvalidDraft { refusals }));
        }
        // Preserve the live shortcut strvs verbatim: the ordinary lane
        // never writes them.
        let after = self.save_draft(expected, draft).map_err(boxed)?;
        Ok(self.token_for(&after))
    }

    fn backup_and_reset(&self) -> Result<LoadedSettings, SettingsBackendError> {
        let current = self.load_raw().map_err(boxed)?;
        let config_dir = self.env.config_dir.clone().ok_or_else(|| {
            boxed(GnomeSettingsError::Io {
                detail: "no config directory is derivable for the reset backup".to_owned(),
            })
        })?;
        let backup_path = write_backup(&current, &config_dir).map_err(boxed)?;
        for field in catalog::ALL_FIELDS {
            let Some(key) = gsettings_key_for_field(field.id) else {
                continue;
            };
            self.store.reset_key(&key).map_err(boxed)?;
        }
        self.store.reset_key(DEBUG_LOGGING_KEY).map_err(boxed)?;
        self.store.reset_key(TOP_BAR_PAGER_KEY).map_err(boxed)?;
        self.store
            .reset_key(REPLACE_ACTIVITIES_BUTTON_KEY)
            .map_err(boxed)?;
        self.store
            .reset_key(PER_DISPLAY_WORKSPACES_KEY)
            .map_err(boxed)?;
        self.store
            .reset_key(FIRST_RUN_COMPLETED_KEY)
            .map_err(boxed)?;
        let raw = self.load_raw().map_err(boxed)?;
        let token = self.token_for(&raw);
        let (settings, refusals) = load_from_raw(&raw);
        Ok(LoadedSettings {
            settings,
            token,
            source: SettingsSource::Existing,
            refusals,
            backup_path: Some(backup_path),
        })
    }

    fn platform_sections(
        &self,
        page: tiler_core::settings_catalog::SettingsPageId,
    ) -> Vec<PlatformSettingsSection> {
        use tiler_core::settings_catalog::SettingsPageId;
        match page {
            SettingsPageId::System => vec![PlatformSettingsSection {
                id: "gnome-system".to_owned(),
                page,
                title: "GNOME".to_owned(),
                subtitle: Some("Extension settings live in GSettings.".to_owned()),
                fields: vec![
                    PlatformFieldDescriptor {
                        id: "debug-logging".to_owned(),
                        label: "Debug logging".to_owned(),
                        description:
                            "Verbose extension diagnostics. Applies live via GSettings."
                                .to_owned(),
                        // A failed read is unknown, never a fabricated
                        // "off": surface it as an unavailable status so
                        // the UI cannot present false-off live success.
                        kind: match self.debug_logging() {
                            Ok(value) => PlatformFieldKind::Toggle { value },
                            Err(_) => PlatformFieldKind::ReadOnlyStatus {
                                badge: "Unavailable".to_owned(),
                                severity: HealthSeverity::Advisory,
                            },
                        },
                        mutates_host_os: false,
                        advanced: false,
                    },
                    PlatformFieldDescriptor {
                        id: TOP_BAR_PAGER_FIELD_ID.to_owned(),
                        label: "Top-bar pager".to_owned(),
                        description:
                            "Show the workspace pager in the top bar. Applies live via GSettings."
                                .to_owned(),
                        kind: match self.bool_key(TOP_BAR_PAGER_KEY) {
                            Ok(value) => PlatformFieldKind::Toggle { value },
                            Err(_) => PlatformFieldKind::ReadOnlyStatus {
                                badge: "Unavailable".to_owned(),
                                severity: HealthSeverity::Advisory,
                            },
                        },
                        mutates_host_os: false,
                        advanced: false,
                    },
                    PlatformFieldDescriptor {
                        id: REPLACE_ACTIVITIES_BUTTON_FIELD_ID.to_owned(),
                        label: "Replace Activities button".to_owned(),
                        description:
                            "Replace the Activities button with the top-bar pager. Applies live via GSettings."
                                .to_owned(),
                        kind: match self.bool_key(REPLACE_ACTIVITIES_BUTTON_KEY) {
                            Ok(value) => PlatformFieldKind::Toggle { value },
                            Err(_) => PlatformFieldKind::ReadOnlyStatus {
                                badge: "Unavailable".to_owned(),
                                severity: HealthSeverity::Advisory,
                            },
                        },
                        mutates_host_os: false,
                        advanced: false,
                    },
                ],
                actions: vec![PlatformActionDescriptor {
                    id: "restore-os-defaults".to_owned(),
                    label: "Restore OS defaults before uninstall".to_owned(),
                    style: ActionStyle::Destructive,
                    enabled: self.env.config_dir.is_some(),
                    confirmation_preview: Some(
                        "Restore owned GNOME shortcut changes, leaving later edits alone."
                            .to_owned(),
                    ),
                }],
            }],
            SettingsPageId::Workspaces => {
                // One snapshot per render: the badge claim and the toggle
                // gating must agree even if the provider's answer changes
                // between calls.
                let shell_major = self.shell_major_version();
                vec![PlatformSettingsSection {
                    id: "gnome-workspaces".to_owned(),
                    page,
                    title: "GNOME workspaces".to_owned(),
                    subtitle: None,
                    fields: vec![
                        PlatformFieldDescriptor {
                            id: "workspaces-only-on-primary".to_owned(),
                            label: "Workspaces only on primary".to_owned(),
                            description:
                                "Read from Mutter; change it in GNOME Settings. OmniTiler never writes it silently."
                                    .to_owned(),
                            kind: {
                                let (badge, severity) = match self.workspaces_only_on_primary() {
                                    Ok(true)
                                        if self.per_display_workspaces_enabled_for(&shell_major) =>
                                    {
                                        (
                                            "OmniTiler manages workspaces on each display",
                                            HealthSeverity::Healthy,
                                        )
                                    }
                                    Ok(true) => ("Primary only", HealthSeverity::Healthy),
                                    Ok(false) => ("All displays", HealthSeverity::Healthy),
                                    // An unread Mutter scope is unknown, not healthy.
                                    Err(_) => ("Unavailable", HealthSeverity::Advisory),
                                };
                                PlatformFieldKind::ReadOnlyStatus {
                                    badge: badge.to_owned(),
                                    severity,
                                }
                            },
                            mutates_host_os: false,
                            advanced: false,
                        },
                        PlatformFieldDescriptor {
                            id: PER_DISPLAY_WORKSPACES_FIELD_ID.to_owned(),
                            label: "Workspaces per display (GNOME 50+)".to_owned(),
                            description: "Experimental: lock and unlock are untested".to_owned(),
                            kind: match &shell_major {
                                Ok(major) if *major >= PER_DISPLAY_WORKSPACES_MIN_MAJOR => {
                                    match self.bool_key(PER_DISPLAY_WORKSPACES_KEY) {
                                        Ok(value) => PlatformFieldKind::Toggle { value },
                                        Err(_) => PlatformFieldKind::ReadOnlyStatus {
                                            badge: "Unavailable".to_owned(),
                                            severity: HealthSeverity::Advisory,
                                        },
                                    }
                                }
                                Ok(_) => PlatformFieldKind::ReadOnlyStatus {
                                    badge: "Needs GNOME 50".to_owned(),
                                    severity: HealthSeverity::Advisory,
                                },
                                Err(_) => PlatformFieldKind::ReadOnlyStatus {
                                    badge: "Unavailable".to_owned(),
                                    severity: HealthSeverity::Advisory,
                                },
                            },
                            mutates_host_os: false,
                            advanced: false,
                        },
                    ],
                    actions: Vec::new(),
                }]
            }
            _ => Vec::new(),
        }
    }

    fn set_platform_field(
        &self,
        id: &str,
        value: PlatformFieldValue,
    ) -> Result<(), SettingsBackendError> {
        let (key, enabled) = plan_platform_bool(id, &value)
            .map_err(|detail| boxed(GnomeSettingsError::InvalidValue { detail }))?;
        self.ensure_per_display_writable(key)?;
        self.store
            .set_and_verify_bool(key, enabled)
            .map_err(boxed)?;
        if key == DEBUG_LOGGING_KEY {
            // Best-effort broker mirror: the GSettings key is authoritative
            // for the extension; a stopped broker must not fail the save.
            let _ = self.control.set_log_level(if enabled {
                crate::diagnostics::ActiveLogLevel::Debug
            } else {
                crate::diagnostics::ActiveLogLevel::Info
            });
        }
        // The pager keys need no mirror here: the extension applies them
        // live from its own GSettings changed signals.
        Ok(())
    }

    fn plan_platform_field(
        &self,
        id: &str,
        value: PlatformFieldValue,
    ) -> Result<PlatformMutationPlan, SettingsBackendError> {
        let (key, enabled) = plan_platform_bool(id, &value)
            .map_err(|detail| boxed(GnomeSettingsError::InvalidValue { detail }))?;
        self.ensure_per_display_writable(key)?;
        let before = self.store.get_raw(key).map_err(boxed)?;
        let after = format_bool_header(enabled).to_owned();
        // The token binds the observed native state and the exact proposed
        // value; execution re-checks both before writing.
        let token = SnapshotToken(format!("{key}={before}->{after}"));
        let changes = vec![PlatformMutationPreview {
            label: key.to_owned(),
            before,
            after,
        }];
        Ok(PlatformMutationPlan {
            token,
            field_id: id.to_owned(),
            value,
            changes,
        })
    }

    fn execute_platform_field(
        &self,
        plan: &PlatformMutationPlan,
    ) -> Result<String, SettingsBackendError> {
        let (key, enabled) = plan_platform_bool(&plan.field_id, &plan.value)
            .map_err(|detail| boxed(GnomeSettingsError::InvalidValue { detail }))?;
        self.ensure_per_display_writable(key)?;
        let after = format_bool_header(enabled);
        let first = plan
            .changes
            .first()
            .ok_or_else(|| boxed(GnomeSettingsError::StaleRevision))?;
        if plan.token.0 != format!("{key}={}->{}", first.before, after) {
            return Err(boxed(GnomeSettingsError::StaleRevision));
        }
        let current = self.store.get_raw(key).map_err(boxed)?;
        if current != first.before {
            return Err(boxed(GnomeSettingsError::StaleRevision));
        }
        self.store
            .set_and_verify_bool(key, enabled)
            .map_err(boxed)?;
        if key == DEBUG_LOGGING_KEY {
            let _ = self.control.set_log_level(if enabled {
                crate::diagnostics::ActiveLogLevel::Debug
            } else {
                crate::diagnostics::ActiveLogLevel::Info
            });
        }
        Ok(format!("{key} set to {after}"))
    }

    fn run_platform_action(&self, action_id: &str) -> Result<String, SettingsBackendError> {
        if action_id == "restore-os-defaults" {
            return self
                .shortcuts
                .restore_all_for_uninstall()
                .map(|outcome| outcome.summary)
                .map_err(|error| Box::new(error) as SettingsBackendError);
        }
        Err(boxed(GnomeSettingsError::UnsupportedField {
            field_id: action_id.to_owned(),
        }))
    }

    fn debug_logging_enabled(&self) -> Result<Option<bool>, SettingsBackendError> {
        // Propagate read failures: the UI must show "unavailable", not
        // a fabricated off state.
        self.debug_logging()
            .map(Some)
            .map_err(|detail| boxed(GnomeSettingsError::CommandFailed { detail }))
    }

    fn health_items(&self) -> Vec<HealthCheckItem> {
        let mut items = vec![HealthCheckItem {
            id: "gnome-schema".to_owned(),
            title: "GNOME settings schema".to_owned(),
            detail: format!("Settings are stored in GSettings schema {GNOME_SCHEMA_ID}."),
            severity: HealthSeverity::Healthy,
            mandatory: true,
            remediation: HealthRemediation::None,
        }];
        match self.workspaces_only_on_primary() {
            Ok(true) => items.push(HealthCheckItem {
                id: "gnome-workspaces-only-on-primary".to_owned(),
                title: "Workspaces on primary display only".to_owned(),
                detail: if self.per_display_workspaces_enabled() {
                    "Mutter is set to workspaces-only-on-primary. OmniTiler manages workspaces on each display."
                        .to_owned()
                } else {
                    "Mutter is set to workspaces-only-on-primary. OmniTiler uses the primary-only scope."
                        .to_owned()
                },
                severity: HealthSeverity::Advisory,
                mandatory: false,
                remediation: HealthRemediation::None,
            }),
            Ok(false) => {}
            Err(_) => items.push(HealthCheckItem {
                id: "gnome-workspaces-only-on-primary".to_owned(),
                title: "Workspace scope unavailable".to_owned(),
                detail:
                    "Could not read org.gnome.mutter workspaces-only-on-primary."
                        .to_owned(),
                severity: HealthSeverity::Advisory,
                mandatory: false,
                remediation: HealthRemediation::None,
            }),
        }
        items
    }

    fn shortcuts(&self) -> &dyn ShortcutHostBackend {
        &self.shortcuts
    }

    fn control(&self) -> &dyn DaemonControlClient {
        self.control.as_ref()
    }

    fn first_run_completed(&self) -> Result<bool, SettingsBackendError> {
        let raw = self.store.get_raw(FIRST_RUN_COMPLETED_KEY).map_err(boxed)?;
        parse_bool_raw(&raw).map_err(|detail| boxed(GnomeSettingsError::InvalidValue { detail }))
    }

    fn set_first_run_completed(&self, completed: bool) -> Result<(), SettingsBackendError> {
        self.store
            .set_and_verify_bool(FIRST_RUN_COMPLETED_KEY, completed)
            .map_err(boxed)
    }

    fn update_check_supported(&self) -> bool {
        false
    }

    fn update_check_enabled(&self) -> Result<bool, SettingsBackendError> {
        Ok(false)
    }

    fn set_update_check_enabled(&self, _enabled: bool) -> Result<(), SettingsBackendError> {
        Err(boxed(GnomeSettingsError::UnsupportedField {
            field_id: "update-check".to_owned(),
        }))
    }

    fn subscribe_external_changes(&self) -> Option<ExternalChangeWatch> {
        self.monitor.subscribe()
    }
}

impl GnomeSettingsBackend {
    fn bool_key(&self, key: &str) -> Result<bool, String> {
        let raw = self.store.get_raw(key).map_err(|error| error.to_string())?;
        parse_bool_raw(&raw)
    }

    fn debug_logging(&self) -> Result<bool, String> {
        self.bool_key(DEBUG_LOGGING_KEY)
    }

    fn shell_major_version(&self) -> Result<u32, String> {
        let version = self.shell_version_provider.shell_version()?;
        parse_shell_major(&version).ok_or_else(|| format!("unparseable ShellVersion: {version}"))
    }

    /// Effective per-display state: the GSettings key AND a proved
    /// GNOME 50+. Callers only use this for the management claim
    /// under Mutter `workspaces-only-on-primary = true`.
    fn per_display_workspaces_enabled(&self) -> bool {
        let shell_major = self.shell_major_version();
        self.per_display_workspaces_enabled_for(&shell_major)
    }

    fn per_display_workspaces_enabled_for(&self, shell_major: &Result<u32, String>) -> bool {
        matches!(shell_major, Ok(major) if *major >= PER_DISPLAY_WORKSPACES_MIN_MAJOR)
            && self.bool_key(PER_DISPLAY_WORKSPACES_KEY).unwrap_or(false)
    }

    /// The per-display toggle only exists on GNOME 50+; refuse writes
    /// from any other lane (the section renders it read-only there).
    fn ensure_per_display_writable(&self, key: &str) -> Result<(), SettingsBackendError> {
        if key == PER_DISPLAY_WORKSPACES_KEY
            && !matches!(self.shell_major_version(), Ok(major) if major >= PER_DISPLAY_WORKSPACES_MIN_MAJOR)
        {
            return Err(boxed(GnomeSettingsError::InvalidValue {
                detail: "Workspaces per display needs GNOME 50".to_owned(),
            }));
        }
        Ok(())
    }

    fn workspaces_only_on_primary(&self) -> Result<bool, GnomeSettingsError> {
        // Read-only probe of the foreign Mutter key (`org.gnome.mutter`).
        // Deliberately outside the owned store: no schemadir, no writes,
        // no digest coverage.
        let output = self
            .store
            .runner
            .run(
                &self.store.program,
                &["get", "org.gnome.mutter", "workspaces-only-on-primary"],
            )
            .map_err(|detail| GnomeSettingsError::CommandFailed { detail })?;
        if !output.success {
            return Err(GnomeSettingsError::CommandFailed {
                detail: output.stderr.trim().to_owned(),
            });
        }
        parse_bool_raw(output.stdout.trim())
            .map_err(|detail| GnomeSettingsError::InvalidValue { detail })
    }
}
