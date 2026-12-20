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
//! every edit goes through Rust. The platform-field lane covers only the
//! host-only `debug-logging` toggle; `focus-follows-cursor` is an ordinary
//! catalog field and belongs to the bulk lane
//! ([`SettingsHostBackend::save_ordinary`]). Host-OS mutations such as
//! Mutter's `org.gnome.mutter workspaces-only-on-primary` are never
//! written here. Foreign shortcut edits have a separate explicit Apply
//! and Restore lane.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::env;
use std::ffi::OsStr;
use std::fmt;
use std::fs;
use std::io::{Read, Write};
#[cfg(unix)]
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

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
mod shortcut_backend;
mod shortcut_ledger;

use shortcut_backend::GnomeShortcutBackend;
pub use shortcut_backend::{ReapplyOutcome, reapply_shortcuts_at_fenced};
use shortcut_ledger::GNOME_SHORTCUT_PREIMAGE_FILE;
pub use shortcut_ledger::{
    RecoverOutcome, gnome_shortcut_preimage_path, recover_orphaned_shortcuts,
    restore_shortcuts_at_fenced,
};

pub const GNOME_SCHEMA_ID: &str = "org.gnome.shell.extensions.omnitiler";
pub const GNOME_EXTENSION_UUID: &str = "omnitiler@omnitiler.com";
pub const SCHEMADIR_ENV: &str = "OMNITILER_GNOME_SCHEMADIR";

const DEBUG_LOGGING_KEY: &str = "debug-logging";
const FOCUS_FOLLOWS_CURSOR_KEY: &str = "focus-follows-cursor";
const FIRST_RUN_COMPLETED_KEY: &str = "first-run-completed";
const GSETTINGS_TIMEOUT: Duration = Duration::from_secs(5);
const SHELL_EXTENSIONS_BUS: &str = "org.gnome.Shell.Extensions";
const SHELL_EXTENSIONS_PATH: &str = "/org/gnome/Shell/Extensions";
const SHELL_EXTENSIONS_INTERFACE: &str = "org.gnome.Shell.Extensions";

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

/// One executed child process: exit state plus captured output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandOutput {
    pub success: bool,
    pub stdout: String,
    pub stderr: String,
}

/// Runs one external command. Production uses `std::process`; tests inject a
/// scripted fake so the `gsettings` read/write sequences stay hermetic.
pub trait CommandRunner: Send + Sync {
    fn run(&self, program: &str, args: &[&str]) -> Result<CommandOutput, String>;

    /// Run with per-child environment overrides. The default ignores
    /// `env` (scripted fakes do not need a backend), so existing
    /// runners keep working; [`ProcessRunner`] forwards every pair to
    /// the child. Foreign-schema primitives use this to pin an
    /// isolated backend without mutating this process's environment.
    fn run_with_env(
        &self,
        program: &str,
        args: &[&str],
        env: &[(String, String)],
    ) -> Result<CommandOutput, String> {
        let _ = (program, args, env);
        self.run(program, args)
    }
}

struct ProcessChild {
    child: Option<Child>,
}

impl ProcessChild {
    fn kill(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for ProcessChild {
    fn drop(&mut self) {
        self.kill();
    }
}

/// Production runner: `std::process::Command` with a hard timeout so a wedged
/// `gsettings` (or an unreachable D-Bus session behind it) can never hang the
/// Settings window. Both output pipes are drained concurrently while the
/// child runs, so pipe-sized output cannot deadlock against the deadline;
/// the reader threads are detached and never joined, so a descendant
/// holding a pipe open cannot extend the wait past the deadline either.
pub struct ProcessRunner;

impl CommandRunner for ProcessRunner {
    fn run(&self, program: &str, args: &[&str]) -> Result<CommandOutput, String> {
        self.run_with_env(program, args, &[])
    }

    fn run_with_env(
        &self,
        program: &str,
        args: &[&str],
        env: &[(String, String)],
    ) -> Result<CommandOutput, String> {
        let mut command = Command::new(program);
        command.args(args);
        for (name, value) in env {
            command.env(name, value);
        }
        let mut child = command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| format!("could not start {program}: {error}"))?;
        let deadline = std::time::Instant::now() + GSETTINGS_TIMEOUT;
        let result = (|child: &mut Child| -> Result<CommandOutput, String> {
            let timed_out = || format!("{program} timed out");
            let (stdout_tx, stdout_rx) = channel();
            let (stderr_tx, stderr_rx) = channel();
            let mut stdout_pipe = child
                .stdout
                .take()
                .ok_or_else(|| format!("could not read {program} stdout"))?;
            let mut stderr_pipe = child
                .stderr
                .take()
                .ok_or_else(|| format!("could not read {program} stderr"))?;
            std::thread::Builder::new()
                .spawn(move || {
                    let mut bytes = Vec::new();
                    let _ = stdout_pipe.read_to_end(&mut bytes);
                    let _ = stdout_tx.send(bytes);
                })
                .map_err(|error| error.to_string())?;
            std::thread::Builder::new()
                .spawn(move || {
                    let mut bytes = Vec::new();
                    let _ = stderr_pipe.read_to_end(&mut bytes);
                    let _ = stderr_tx.send(bytes);
                })
                .map_err(|error| error.to_string())?;
            let drain =
                |receiver: &Receiver<Vec<u8>>| -> Option<String> {
                    let remaining = deadline.checked_duration_since(std::time::Instant::now())?;
                    let bytes = receiver.recv_timeout(remaining).ok()?;
                    Some(String::from_utf8(bytes).unwrap_or_else(|error| {
                        String::from_utf8_lossy(error.as_bytes()).into_owned()
                    }))
                };
            loop {
                match child.try_wait() {
                    Ok(Some(status)) => {
                        let stdout = drain(&stdout_rx).ok_or_else(timed_out)?;
                        let stderr = drain(&stderr_rx).ok_or_else(timed_out)?;
                        return Ok(CommandOutput {
                            success: status.success(),
                            stdout,
                            stderr,
                        });
                    }
                    Ok(None) => {
                        if std::time::Instant::now() >= deadline {
                            return Err(timed_out());
                        }
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(error) => return Err(error.to_string()),
                }
            }
        })(&mut child);
        if result.is_err() {
            let _ = child.kill();
            let _ = child.wait();
        }
        result
    }
}

/// Spawn `gsettings monitor` and forward authentic GLib monitor lines
/// (`<key>: <value>`, see `monitor_line_is_owned`) for owned keys to the
/// external-change channel. Production-only: hermetic tests never spawn a
/// real monitor against a host backend.
fn spawn_gsettings_monitor(
    program: &str,
    args: &[String],
    owned: Vec<String>,
    tx: Sender<ExternalChange>,
    stop: Arc<AtomicBool>,
) -> Option<Mutex<Option<ProcessChild>>> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    std::thread::spawn(move || {
        let mut buf = [0u8; 4096];
        let mut pending = String::new();
        loop {
            match stdout.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    pending.push_str(&String::from_utf8_lossy(&buf[..n]));
                    while let Some(idx) = pending.find('\n') {
                        let line: String = pending.drain(..=idx).collect();
                        let line = line.trim_end();
                        if !stop.load(Ordering::Relaxed) && monitor_line_is_owned(line, &owned) {
                            let _ = tx.send(ExternalChange::SettingsChanged);
                        }
                    }
                }
                Err(_) => break,
            }
        }
    });
    Some(Mutex::new(Some(ProcessChild { child: Some(child) })))
}

/// GLib's `gsettings monitor` (gsettings-tool.c) prints one
/// `<key>: <gvariant>` line per change -- there is no `changed:` prefix
/// (that spelling belongs to `Gio.Settings` signal names). A line counts
/// only when the key before the first colon is an owned key.
fn monitor_line_is_owned(line: &str, owned: &[String]) -> bool {
    let Some((key, rest)) = line.split_once(':') else {
        return false;
    };
    rest.starts_with(' ') && owned.iter().any(|owned| owned == key)
}

/// Resolves the installed extension directory via `GetExtensionInfo`.
/// Production queries `org.gnome.Shell.Extensions`; tests inject a fixed
/// dictionary. Any failure (no bus, Shell without the interface, unknown
/// uuid) yields `None` so resolution falls through to the XDG/default
/// candidates and still fails closed if none carry the supported keys.
pub trait ExtensionInfoResolver: Send + Sync {
    fn extension_path(&self) -> Option<PathBuf>;
}

/// Extracts the `path` entry from a `GetExtensionInfo` reply. The reply
/// body is an `a{sv}` dictionary, not a bare variant, so callers
/// deserialize it as `HashMap<String, OwnedValue>`.
fn extension_path_from_info(info: &HashMap<String, zbus::zvariant::OwnedValue>) -> Option<PathBuf> {
    let path = info.get("path")?.downcast_ref::<&str>().ok()?;
    Some(PathBuf::from(path))
}

pub struct DBusExtensionInfoResolver;

impl ExtensionInfoResolver for DBusExtensionInfoResolver {
    fn extension_path(&self) -> Option<PathBuf> {
        self.extension_path_inner(&|| true).ok().flatten()
    }
}

impl DBusExtensionInfoResolver {
    /// Gate-checked discovery for the fenced reapply entry: the gate
    /// runs before the session connection, before the proxy is
    /// built, and before the `GetExtensionInfo` call is dispatched,
    /// so an already-superseded caller performs no D-Bus I/O.
    /// `Err(())` means the gate closed; `Ok(None)` keeps the ungated
    /// failure semantics (no bus, no interface, unknown uuid).
    fn extension_path_gated(&self, gate: &dyn Fn() -> bool) -> Result<Option<PathBuf>, ()> {
        self.extension_path_inner(gate)
    }

    fn extension_path_inner(&self, gate: &dyn Fn() -> bool) -> Result<Option<PathBuf>, ()> {
        if !gate() {
            return Err(());
        }
        let Ok(connection) = zbus::blocking::Connection::session() else {
            return Ok(None);
        };
        if !gate() {
            return Err(());
        }
        let Ok(proxy) = zbus::blocking::Proxy::new(
            &connection,
            SHELL_EXTENSIONS_BUS,
            SHELL_EXTENSIONS_PATH,
            SHELL_EXTENSIONS_INTERFACE,
        ) else {
            return Ok(None);
        };
        if !gate() {
            return Err(());
        }
        let Ok(reply) = proxy.call_method("GetExtensionInfo", &(GNOME_EXTENSION_UUID,)) else {
            return Ok(None);
        };
        let Ok(info) = reply
            .body()
            .deserialize::<HashMap<String, zbus::zvariant::OwnedValue>>()
        else {
            return Ok(None);
        };
        Ok(extension_path_from_info(&info))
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
    }
}

/// Why gated schema resolution stopped: the caller's gate closed
/// (ownership lost), or no candidate carried the supported keys.
enum ResolveFailure {
    GateClosed,
    SchemaMissing(GnomeSettingsError),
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
    for candidate in schema_dir_candidates(env) {
        if !gate() {
            return Err(ResolveFailure::GateClosed);
        }
        let location = SchemaLocation::Dir(candidate);
        if supports_owned_keys(runner, program, &location) {
            return Ok(location);
        }
    }
    if !gate() {
        return Err(ResolveFailure::GateClosed);
    }
    if supports_owned_keys(runner, program, &SchemaLocation::SystemDefault) {
        return Ok(SchemaLocation::SystemDefault);
    }
    Err(ResolveFailure::SchemaMissing(
        GnomeSettingsError::SchemaMissing {
            detail: format!(
                "no compiled {GNOME_SCHEMA_ID} schema carrying the supported keys found (set {SCHEMADIR_ENV} or install the GNOME extension)"
            ),
        },
    ))
}

/// Backend-owned keys in digest order is not required; the digest covers the
/// exact raw text of every owned key (plus `debug-logging` and
/// `first-run-completed`), so any external write changes the token.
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

fn catalog_default_value(field: &FieldDef) -> PortableValue {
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

/// The platform-field lane covers only the host-only debug toggle.
/// `focus-follows-cursor` is an ordinary catalog field and is written by
/// the bulk lane, so it refuses here instead of duplicating that path.
fn plan_debug_toggle(id: &str, value: &PlatformFieldValue) -> Result<bool, String> {
    if id != "debug-logging" {
        return Err(format!(
            "field {id} is not writable through the GNOME platform-field lane"
        ));
    }
    match value {
        PlatformFieldValue::Toggle(enabled) => Ok(*enabled),
        PlatformFieldValue::Select(_) => Err("debug logging takes a boolean value".to_owned()),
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
        })
    }

    /// Test constructor over an injected runner/env/control. Still runs the
    /// fail-closed probe.
    pub fn with_parts(
        store: GnomeSettingsStore,
        env: GnomeEnv,
        control: Arc<dyn DaemonControlClient>,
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
                        kind: PlatformFieldKind::Toggle {
                            value: self.debug_logging().unwrap_or(false),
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
            SettingsPageId::Workspaces => vec![PlatformSettingsSection {
                id: "gnome-workspaces".to_owned(),
                page,
                title: "GNOME workspaces".to_owned(),
                subtitle: None,
                fields: vec![PlatformFieldDescriptor {
                    id: "workspaces-only-on-primary".to_owned(),
                    label: "Workspaces only on primary".to_owned(),
                    description:
                        "Read from Mutter; change it in GNOME Settings. OmniTiler never writes it silently."
                            .to_owned(),
                    kind: {
                        let (badge, severity) = match self.workspaces_only_on_primary() {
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
                }],
                actions: Vec::new(),
            }],
            _ => Vec::new(),
        }
    }

    fn set_platform_field(
        &self,
        id: &str,
        value: PlatformFieldValue,
    ) -> Result<(), SettingsBackendError> {
        let enabled = plan_debug_toggle(id, &value)
            .map_err(|detail| boxed(GnomeSettingsError::InvalidValue { detail }))?;
        self.store
            .set_and_verify_bool(DEBUG_LOGGING_KEY, enabled)
            .map_err(boxed)?;
        // Best-effort broker mirror: the GSettings key is authoritative
        // for the extension; a stopped broker must not fail the save.
        let _ = self.control.set_log_level(if enabled {
            crate::diagnostics::ActiveLogLevel::Debug
        } else {
            crate::diagnostics::ActiveLogLevel::Info
        });
        Ok(())
    }

    fn plan_platform_field(
        &self,
        id: &str,
        value: PlatformFieldValue,
    ) -> Result<PlatformMutationPlan, SettingsBackendError> {
        let enabled = plan_debug_toggle(id, &value)
            .map_err(|detail| boxed(GnomeSettingsError::InvalidValue { detail }))?;
        let before = self.store.get_raw(DEBUG_LOGGING_KEY).map_err(boxed)?;
        let after = format_bool_header(enabled).to_owned();
        // The token binds the observed native state and the exact proposed
        // value; execution re-checks both before writing.
        let token = SnapshotToken(format!("{DEBUG_LOGGING_KEY}={before}->{after}"));
        let changes = vec![PlatformMutationPreview {
            label: DEBUG_LOGGING_KEY.to_owned(),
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
        let enabled = plan_debug_toggle(&plan.field_id, &plan.value)
            .map_err(|detail| boxed(GnomeSettingsError::InvalidValue { detail }))?;
        let after = format_bool_header(enabled);
        let first = plan
            .changes
            .first()
            .ok_or_else(|| boxed(GnomeSettingsError::StaleRevision))?;
        if plan.token.0 != format!("{DEBUG_LOGGING_KEY}={}->{}", first.before, after) {
            return Err(boxed(GnomeSettingsError::StaleRevision));
        }
        let current = self.store.get_raw(DEBUG_LOGGING_KEY).map_err(boxed)?;
        if current != first.before {
            return Err(boxed(GnomeSettingsError::StaleRevision));
        }
        self.store
            .set_and_verify_bool(DEBUG_LOGGING_KEY, enabled)
            .map_err(boxed)?;
        let _ = self.control.set_log_level(if enabled {
            crate::diagnostics::ActiveLogLevel::Debug
        } else {
            crate::diagnostics::ActiveLogLevel::Info
        });
        Ok(format!("{DEBUG_LOGGING_KEY} set to {after}"))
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
                detail:
                    "Mutter is set to workspaces-only-on-primary. OmniTiler uses the primary-only scope."
                        .to_owned(),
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
    fn debug_logging(&self) -> Result<bool, String> {
        let raw = self
            .store
            .get_raw(DEBUG_LOGGING_KEY)
            .map_err(|error| error.to_string())?;
        parse_bool_raw(&raw)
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex as StdMutex;

    #[derive(Default)]
    struct FakeRunner {
        values: StdMutex<BTreeMap<String, String>>,
        set_calls: StdMutex<Vec<String>>,
        /// Key whose `set` exits successfully without storing (the
        /// gsettings/dconf split-brain the read-back verify must catch).
        silent_fail_for: StdMutex<Option<String>>,
        fail_get: StdMutex<bool>,
    }

    impl FakeRunner {
        fn with_values(entries: &[(&str, &str)]) -> Self {
            let runner = Self::default();
            for (key, value) in entries {
                runner
                    .values
                    .lock()
                    .expect("fake lock")
                    .insert((*key).to_owned(), (*value).to_owned());
            }
            runner
        }

        fn raw_for(&self, key: &str) -> String {
            if let Some(value) = self.values.lock().expect("fake lock").get(key) {
                return value.clone();
            }
            if key == DEBUG_LOGGING_KEY || key == FIRST_RUN_COMPLETED_KEY {
                return "false".to_owned();
            }
            for field in catalog::ALL_FIELDS {
                if gsettings_key_for_field(field.id).as_deref() == Some(key) {
                    return format_value(&catalog_default_value(field));
                }
            }
            "false".to_owned()
        }
    }

    impl CommandRunner for FakeRunner {
        fn run(&self, _program: &str, args: &[&str]) -> Result<CommandOutput, String> {
            let joined: Vec<String> = args.iter().map(|s| (*s).to_owned()).collect();
            if joined.iter().any(|a| a == "list-keys") {
                let mut out = String::new();
                for key in owned_keys() {
                    out.push_str(&key);
                    out.push('\n');
                }
                return Ok(CommandOutput {
                    success: true,
                    stdout: out,
                    stderr: String::new(),
                });
            }
            if joined.iter().any(|a| a == "list-recursively") {
                let mut out = String::new();
                for key in owned_keys() {
                    out.push_str(&format!("{GNOME_SCHEMA_ID} {key} {}\n", self.raw_for(&key)));
                }
                // Non-owned lines the parser must drop: a shortcut strv in
                // our own schema and a foreign schema entirely.
                out.push_str(&format!(
                    "{GNOME_SCHEMA_ID} shortcuts-toggle ['<Primary><Alt>t']\n"
                ));
                out.push_str("org.gnome.mutter dynamic-workspaces false\n");
                return Ok(CommandOutput {
                    success: true,
                    stdout: out,
                    stderr: String::new(),
                });
            }
            if joined.iter().any(|a| a == "get") {
                if *self.fail_get.lock().expect("fake lock") {
                    return Ok(CommandOutput {
                        success: false,
                        stdout: String::new(),
                        stderr: "injected get failure".to_owned(),
                    });
                }
                let key = joined.last().expect("key").clone();
                return Ok(CommandOutput {
                    success: true,
                    stdout: format!("{}\n", self.raw_for(&key)),
                    stderr: String::new(),
                });
            }
            if joined.iter().any(|a| a == "set") {
                let key = joined[joined.len() - 2].clone();
                let value = joined.last().expect("value").clone();
                self.set_calls.lock().expect("fake lock").push(key.clone());
                if self.silent_fail_for.lock().expect("fake lock").as_deref() == Some(key.as_str())
                {
                    // Exit success, store nothing: read-back must refuse.
                    return Ok(CommandOutput {
                        success: true,
                        stdout: String::new(),
                        stderr: String::new(),
                    });
                }
                self.values.lock().expect("fake lock").insert(key, value);
                return Ok(CommandOutput {
                    success: true,
                    stdout: String::new(),
                    stderr: String::new(),
                });
            }
            if joined.iter().any(|a| a == "reset") {
                let key = joined.last().expect("key").clone();
                self.values.lock().expect("fake lock").remove(&key);
                return Ok(CommandOutput {
                    success: true,
                    stdout: String::new(),
                    stderr: String::new(),
                });
            }
            Ok(CommandOutput {
                success: true,
                stdout: String::new(),
                stderr: String::new(),
            })
        }
    }

    fn fake_backend(fake: Arc<FakeRunner>) -> GnomeSettingsBackend {
        let store = GnomeSettingsStore::with_runner(
            fake,
            "gsettings",
            SchemaLocation::Dir(PathBuf::from("/fake/schemas")),
        );
        GnomeSettingsBackend::with_parts(store, GnomeEnv::default(), Arc::new(OfflineControl))
            .expect("fake backend constructs")
    }

    #[test]
    fn schema_resolution_requires_every_supported_key() {
        // A candidate whose compiled schema lacks supported keys (an
        // older extension build) must not shadow a later candidate, and
        // the system-default tail goes through the same key probe.
        struct KeysStub;
        impl CommandRunner for KeysStub {
            fn run(&self, _program: &str, args: &[&str]) -> Result<CommandOutput, String> {
                let joined: Vec<&str> = args.to_vec();
                if !joined.iter().any(|a| a == &"list-keys") {
                    return Ok(CommandOutput {
                        success: true,
                        stdout: String::new(),
                        stderr: String::new(),
                    });
                }
                if joined.iter().any(|a| a.contains("stale-ext")) {
                    // Compiled but missing a supported key.
                    let stdout = owned_keys()
                        .into_iter()
                        .filter(|key| key != "border-width")
                        .collect::<Vec<_>>()
                        .join("\n");
                    return Ok(CommandOutput {
                        success: true,
                        stdout,
                        stderr: String::new(),
                    });
                }
                if !joined.iter().any(|a| a == &"--schemadir") {
                    // System default without our schema.
                    return Ok(CommandOutput {
                        success: false,
                        stdout: String::new(),
                        stderr: "No such schema".to_owned(),
                    });
                }
                Ok(CommandOutput {
                    success: true,
                    stdout: owned_keys().join("\n"),
                    stderr: String::new(),
                })
            }
        }
        let stub = KeysStub;
        let tmp = tempfile::tempdir().expect("tempdir");
        let stale = tmp.path().join("stale-ext").join("schemas");
        let good = tmp.path().join("good-ext").join("schemas");
        let env = GnomeEnv {
            schemadir_override: Some(stale.clone()),
            extension_schemas_dir: Some(good.clone()),
            ..GnomeEnv::default()
        };
        assert_eq!(
            resolve_schema_location(&env, &stub, "gsettings").expect("resolves"),
            SchemaLocation::Dir(good)
        );

        let env2 = GnomeEnv {
            schemadir_override: Some(stale),
            ..GnomeEnv::default()
        };
        let err = resolve_schema_location(&env2, &stub, "gsettings").expect_err("fails closed");
        assert!(matches!(err, GnomeSettingsError::SchemaMissing { .. }));
    }

    #[test]
    fn gated_schema_resolution_checks_before_each_probe() {
        struct CountingRunner {
            runs: std::sync::atomic::AtomicU64,
        }
        impl CommandRunner for CountingRunner {
            fn run(&self, _program: &str, _args: &[&str]) -> Result<CommandOutput, String> {
                self.runs.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok(CommandOutput {
                    success: false,
                    stdout: String::new(),
                    stderr: "No such schema".to_owned(),
                })
            }
        }
        let runner = CountingRunner {
            runs: std::sync::atomic::AtomicU64::new(0),
        };
        let env = GnomeEnv {
            schemadir_override: Some(PathBuf::from("/fake/stale")),
            ..GnomeEnv::default()
        };
        // Already superseded: no candidate probe runs at all.
        let refused = resolve_schema_location_gated(&env, &runner, "gsettings", &|| false);
        assert!(matches!(refused, Err(ResolveFailure::GateClosed)));
        assert_eq!(
            runner.runs.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "stale gate must not probe any schema candidate"
        );

        // Cancellation is keyed to the probe event, not a check
        // count: once the first candidate has been probed, the
        // gate closes before the next candidate (system default).
        let gate = || runner.runs.load(std::sync::atomic::Ordering::SeqCst) == 0;
        let refused = resolve_schema_location_gated(&env, &runner, "gsettings", &gate);
        assert!(matches!(refused, Err(ResolveFailure::GateClosed)));
        assert_eq!(
            runner.runs.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "only the admitted candidate may be probed"
        );
    }

    #[test]
    fn fake_round_trip_load_save_and_stale_refusal() {
        let fake = Arc::new(FakeRunner::with_values(&[
            ("gaps-inner", "8"),
            ("gaps-outer", "8"),
            ("focus-follows-cursor", "false"),
            // Hand-written float spelling: parsed comparison must treat
            // it as equal to the catalog 3.0 and not rewrite it.
            ("border-width", "3"),
            ("debug-logging", "false"),
            ("first-run-completed", "false"),
            ("shortcuts-toggle", "['<Super>t']"),
        ]));
        let backend = fake_backend(Arc::clone(&fake));
        let loaded = backend.load_portable().expect("load");
        assert_eq!(loaded.settings.get_int("gaps.inner"), Some(8));
        assert_eq!(loaded.settings.get_float("border.width"), Some(3.0));

        let mut draft = loaded.settings.ordinary_draft();
        draft.set_int("gaps.inner", 12).expect("set draft");
        let token = backend.save_ordinary(&loaded.token, &draft).expect("save");
        assert_ne!(token, loaded.token);
        let reloaded = backend.load_portable().expect("reload");
        assert_eq!(reloaded.settings.get_int("gaps.inner"), Some(12));
        assert_eq!(
            fake.set_calls.lock().expect("lock").as_slice(),
            ["gaps-inner".to_owned()],
            "only the changed key is written; 3 vs 3.0 does not rewrite"
        );
        assert_eq!(
            fake.values
                .lock()
                .expect("lock")
                .get("shortcuts-toggle")
                .map(String::as_str),
            Some("['<Super>t']"),
            "shortcut strvs survive the ordinary lane untouched"
        );

        let stale = backend
            .save_ordinary(&loaded.token, &draft)
            .expect_err("stale save refuses");
        assert!(stale.to_string().contains("changed after"));
    }

    #[test]
    fn debug_toggle_writes_key_and_invalid_field_refuses() {
        let fake = Arc::new(FakeRunner::default());
        let backend = fake_backend(Arc::clone(&fake));
        backend
            .set_platform_field("debug-logging", PlatformFieldValue::Toggle(true))
            .expect("debug on");
        assert_eq!(
            fake.values.lock().expect("lock").get("debug-logging"),
            Some(&"true".to_owned())
        );
        // Ordinary fields refuse here: they belong to the bulk lane.
        for refused in ["bogus", "focus-follows-cursor"] {
            let err = backend
                .set_platform_field(refused, PlatformFieldValue::Toggle(true))
                .expect_err("refuses");
            assert!(err.to_string().contains(refused), "{refused}: {err}");
        }
    }

    #[test]
    fn silent_set_failure_is_caught_by_read_back() {
        let fake = Arc::new(FakeRunner::default());
        *fake.silent_fail_for.lock().expect("lock") = Some("debug-logging".to_owned());
        let backend = fake_backend(Arc::clone(&fake));
        let err = backend
            .set_platform_field("debug-logging", PlatformFieldValue::Toggle(true))
            .expect_err("unverified write refuses");
        assert!(err.to_string().contains("did not take"), "{err}");
    }

    #[test]
    fn first_run_fails_closed_without_a_working_store() {
        let fake = Arc::new(FakeRunner::default());
        let backend = fake_backend(Arc::clone(&fake));
        *fake.fail_get.lock().expect("lock") = true;
        assert!(backend.first_run_completed().is_err());
        assert!(backend.set_first_run_completed(true).is_err());
    }

    #[test]
    fn reset_without_config_dir_refuses_instead_of_using_cwd() {
        let backend = fake_backend(Arc::new(FakeRunner::default()));
        let err = backend.backup_and_reset().expect_err("no config dir");
        assert!(err.to_string().contains("config directory"), "{err}");
    }

    #[test]
    fn monitor_line_recognises_authentic_glib_format_only() {
        let owned = owned_keys();
        // gsettings-tool.c prints `<key>: <gvariant>` per change.
        assert!(monitor_line_is_owned("debug-logging: true", &owned));
        assert!(monitor_line_is_owned("border-width: 3.0", &owned));
        // `changed::` is a Gio signal name, never monitor output.
        assert!(!monitor_line_is_owned("changed::debug-logging", &owned));
        assert!(!monitor_line_is_owned(
            "changed: debug-logging: true",
            &owned
        ));
        assert!(!monitor_line_is_owned(
            "shortcuts-toggle: ['<Primary><Alt>t']",
            &owned
        ));
        assert!(!monitor_line_is_owned("debug-logging true", &owned));
    }

    #[test]
    fn extension_info_dictionary_decodes_path() {
        use zbus::zvariant::{OwnedValue, Value};
        let info: HashMap<String, OwnedValue> = [(
            "path".to_owned(),
            OwnedValue::try_from(Value::from("/tmp/ext/omnitiler@omnitiler.com"))
                .expect("owned value"),
        )]
        .into_iter()
        .collect();
        assert_eq!(
            extension_path_from_info(&info),
            Some(PathBuf::from("/tmp/ext/omnitiler@omnitiler.com"))
        );
        let empty: HashMap<String, OwnedValue> = [(
            "state".to_owned(),
            OwnedValue::try_from(Value::from(2_i32)).expect("owned value"),
        )]
        .into_iter()
        .collect();
        assert_eq!(extension_path_from_info(&empty), None);
    }

    #[cfg(unix)]
    #[test]
    fn reset_backup_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().expect("tempdir");
        let dir = tmp.path().join("omnitiler");
        let mut raw = BTreeMap::new();
        raw.insert("debug-logging".to_owned(), "false".to_owned());
        let path = write_backup(&raw, &dir).expect("backup");
        assert_eq!(
            fs::metadata(&path).expect("meta").permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            fs::metadata(&dir).expect("meta").permissions().mode() & 0o777,
            0o700
        );
    }

    #[test]
    fn plan_execute_platform_field_is_stale_safe() {
        let fake = Arc::new(FakeRunner::with_values(&[("debug-logging", "false")]));
        let backend = fake_backend(Arc::clone(&fake));
        let plan = backend
            .plan_platform_field("debug-logging", PlatformFieldValue::Toggle(true))
            .expect("plan");
        assert!(
            plan.token.0.contains("false->true"),
            "token binds observed state and proposal: {}",
            plan.token.0
        );
        fake.values
            .lock()
            .expect("lock")
            .insert("debug-logging".to_owned(), "true".to_owned());
        let err = backend
            .execute_platform_field(&plan)
            .expect_err("stale plan refuses");
        assert!(err.to_string().contains("changed after"));

        // Happy path on a fresh fake: execute writes and verifies.
        let fake2 = Arc::new(FakeRunner::with_values(&[("debug-logging", "false")]));
        let backend2 = fake_backend(Arc::clone(&fake2));
        let plan2 = backend2
            .plan_platform_field("debug-logging", PlatformFieldValue::Toggle(true))
            .expect("plan2");
        backend2.execute_platform_field(&plan2).expect("execute");
        assert_eq!(
            fake2.values.lock().expect("lock").get("debug-logging"),
            Some(&"true".to_owned())
        );
    }

    #[test]
    fn schema_xml_matches_catalog_and_owned_declarations() {
        // Drift pin: every GSchema key is declared exactly once by the
        // authoritative Rust tables (catalog fields, the two host-only
        // keys, the GNOME-supported shortcut actions, and the shortcut
        // backend state key), with matching GVariant type, default, and
        // range. Shortcut `as` defaults are owned by the extension
        // binder (gnome/src/shortcuts.ts), so only their presence and
        // type are pinned here.
        struct XmlKey {
            name: String,
            ty: String,
            default: Option<String>,
            range: Option<(String, String)>,
        }
        fn attr(segment: &str, name: &str) -> String {
            let marker = format!("{name}=\"");
            let start = segment
                .find(&marker)
                .unwrap_or_else(|| panic!("attribute {name} in {segment:?}"))
                + marker.len();
            let rest = &segment[start..];
            rest[..rest.find('"').expect("closing quote")].to_owned()
        }
        let xml = fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../gnome/schemas/org.gnome.shell.extensions.omnitiler.gschema.xml"),
        )
        .expect("schema xml");
        let mut keys = Vec::new();
        let mut rest = xml.as_str();
        while let Some(start) = rest.find("<key name=\"") {
            let segment = &rest[start..];
            let end = segment.find("</key>").expect("key close");
            let body = &segment[..end];
            let default = body.find("<default>").map(|open| {
                let after = &body[open + "<default>".len()..];
                after[..after.find("</default>").expect("default close")].to_owned()
            });
            let range = body.find("<range ").map(|open| {
                let tag = &body[open..];
                let tag = &tag[..tag.find("/>").expect("range close") + 2];
                (attr(tag, "min"), attr(tag, "max"))
            });
            keys.push(XmlKey {
                name: attr(body, "name"),
                ty: attr(body, "type"),
                default,
                range,
            });
            rest = &segment[end + "</key>".len()..];
        }
        let by_name: BTreeMap<&str, &XmlKey> =
            keys.iter().map(|key| (key.name.as_str(), key)).collect();
        assert_eq!(by_name.len(), keys.len(), "schema keys are unique");

        let mut expected: Vec<String> = Vec::new();
        for field in catalog::ALL_FIELDS {
            let key = gsettings_key_for_field(field.id).expect("key");
            expected.push(key.clone().into_owned());
            let entry = by_name
                .get(key.as_ref())
                .unwrap_or_else(|| panic!("schema missing key {key}"));
            let expected_type = match field.field_type {
                FieldType::Bool => "b",
                FieldType::Int => "i",
                FieldType::Float => "d",
                FieldType::Enum | FieldType::ColorRgb | FieldType::ColorArgb => "s",
            };
            assert_eq!(entry.ty, expected_type, "type drift for {key}");
            let default = entry
                .default
                .as_deref()
                .unwrap_or_else(|| panic!("default drift for {key}: missing"));
            let matches = match catalog_default_value(field) {
                PortableValue::Bool(value) => default == if value { "true" } else { "false" },
                PortableValue::Int(value) => default.parse::<i64>() == Ok(i64::from(value)),
                PortableValue::Float(value) => default.parse::<f64>() == Ok(value),
                PortableValue::Text(value) => default == format!("'{value}'"),
            };
            assert!(matches, "default drift for {key}: schema {default:?}");
            let expected_range = match (field.min_int, field.max_int) {
                (Some(min), Some(max)) => Some((f64::from(min), f64::from(max))),
                _ => match (field.min_float, field.max_float) {
                    (Some(min), Some(max)) => Some((min, max)),
                    _ => None,
                },
            };
            match (&entry.range, expected_range) {
                (Some((min, max)), Some((want_min, want_max))) => {
                    assert_eq!(
                        min.parse::<f64>(),
                        Ok(want_min),
                        "range min drift for {key}"
                    );
                    assert_eq!(
                        max.parse::<f64>(),
                        Ok(want_max),
                        "range max drift for {key}"
                    );
                }
                (None, None) => {}
                (range, want) => panic!("range drift for {key}: schema {range:?} catalog {want:?}"),
            }
        }
        for host_key in [DEBUG_LOGGING_KEY, FIRST_RUN_COMPLETED_KEY] {
            expected.push(host_key.to_owned());
            let entry = by_name
                .get(host_key)
                .unwrap_or_else(|| panic!("schema missing key {host_key}"));
            assert_eq!(entry.ty, "b", "type drift for {host_key}");
            assert_eq!(
                entry.default.as_deref(),
                Some("false"),
                "default drift for {host_key}"
            );
            assert!(entry.range.is_none(), "range drift for {host_key}");
        }
        for action in HostPlatform::Gnome.capabilities().supported_actions {
            expected.push(action.as_str().to_owned());
            let entry = by_name
                .get(action.as_str())
                .unwrap_or_else(|| panic!("schema missing shortcut key {}", action.as_str()));
            assert_eq!(
                entry.ty,
                "as",
                "type drift for shortcut {}",
                action.as_str()
            );
            assert!(
                entry.default.is_some(),
                "shortcut {} carries a default",
                action.as_str()
            );
            assert!(
                entry.range.is_none(),
                "range drift for shortcut {}",
                action.as_str()
            );
        }
        let state_key = shortcut_backend::SHORTCUT_BACKEND_STATE_KEY;
        expected.push(state_key.to_owned());
        let entry = by_name
            .get(state_key)
            .unwrap_or_else(|| panic!("schema missing key {state_key}"));
        assert_eq!(entry.ty, "s", "type drift for {state_key}");
        assert_eq!(
            entry.default.as_deref(),
            Some("''"),
            "default drift for {state_key}"
        );
        assert!(entry.range.is_none(), "range drift for {state_key}");

        expected.sort();
        let actual: Vec<String> = by_name.keys().map(|key| (*key).to_owned()).collect();
        assert_eq!(actual, expected, "schema key set drift (both directions)");
    }

    #[test]
    fn key_mapping_covers_catalog() {
        for field in catalog::ALL_FIELDS {
            let key = gsettings_key_for_field(field.id).expect("key");
            assert_eq!(field_id_for_gsettings_key(&key), Some(field.id));
        }
    }

    /// Manual interoperability proof against a private fixture: compile
    /// the repo schema into a temp schemadir, then run with
    /// `OMNITILER_GNOME_SCHEMADIR=<dir>` and an isolated backend
    /// (`GSETTINGS_BACKEND=keyfile` with `XDG_CONFIG_HOME` pointed at the
    /// fixture, or the memory backend). Refuses to run without both.
    #[test]
    #[ignore = "needs an isolated GSETTINGS_BACKEND fixture with the compiled repo schema"]
    fn live_fixture_round_trip_and_monitor() {
        let schemadir = env::var_os(SCHEMADIR_ENV)
            .filter(|value| !value.is_empty())
            .expect("OMNITILER_GNOME_SCHEMADIR must point at the fixture");
        assert!(
            env::var_os("GSETTINGS_BACKEND").is_some_and(|v| !v.is_empty()),
            "refusing to run against the host dconf backend"
        );
        let store = GnomeSettingsStore::with_runner(
            Arc::new(ProcessRunner),
            "gsettings",
            SchemaLocation::Dir(PathBuf::from(schemadir)),
        );
        store.probe().expect("fixture schema probes");
        let snapshot = store.read_all_raw().expect("recursive snapshot");
        assert!(snapshot.contains_key("debug-logging"));
        assert_eq!(
            snapshot.get("debug-logging").map(String::as_str),
            Some("false")
        );

        let (tx, rx) = channel();
        let stop = Arc::new(AtomicBool::new(false));
        let monitor = spawn_gsettings_monitor(
            "gsettings",
            &store.monitor_args(),
            owned_keys(),
            tx,
            Arc::clone(&stop),
        )
        .expect("monitor spawns");
        store
            .set_and_verify_bool(DEBUG_LOGGING_KEY, true)
            .expect("write lands");
        let noticed = rx.recv_timeout(Duration::from_secs(10));
        store
            .set_and_verify_bool(DEBUG_LOGGING_KEY, false)
            .expect("fixture restored");
        stop.store(true, Ordering::Relaxed);
        drop(monitor);
        assert_eq!(
            noticed.expect("monitor must notice the fixture write"),
            ExternalChange::SettingsChanged
        );
    }

    #[test]
    fn foreign_strv_round_trip_preserves_unknown_entries() {
        // The fake stores raw text per (schema, key); get/set for the
        // foreign schema must produce GVariant `as` text and read it
        // back verbatim, including entries this codec does not know.
        type ObservedInvocation = (String, Vec<(String, String)>);
        struct StrvFake {
            values: StdMutex<BTreeMap<(String, String), String>>,
            seen_env: StdMutex<Vec<ObservedInvocation>>,
        }
        impl CommandRunner for StrvFake {
            fn run(&self, _program: &str, args: &[&str]) -> Result<CommandOutput, String> {
                self.run_with_env(_program, args, &[])
            }
            fn run_with_env(
                &self,
                _program: &str,
                args: &[&str],
                env: &[(String, String)],
            ) -> Result<CommandOutput, String> {
                let joined: Vec<String> = args.iter().map(|s| (*s).to_owned()).collect();
                let tag = joined.first().cloned().unwrap_or_default();
                self.seen_env
                    .lock()
                    .expect("lock")
                    .push((tag, env.to_vec()));
                if joined.iter().any(|a| a == "get") {
                    let schema = joined[joined.len() - 2].clone();
                    let key = joined.last().expect("key").clone();
                    let value = self
                        .values
                        .lock()
                        .expect("lock")
                        .get(&(schema, key))
                        .cloned()
                        .unwrap_or_else(|| "[]".to_owned());
                    return Ok(CommandOutput {
                        success: true,
                        stdout: format!("{value}\n"),
                        stderr: String::new(),
                    });
                }
                if joined.iter().any(|a| a == "set") {
                    let schema = joined[joined.len() - 3].clone();
                    let key = joined[joined.len() - 2].clone();
                    let value = joined.last().expect("value").clone();
                    self.values
                        .lock()
                        .expect("lock")
                        .insert((schema, key), value);
                    return Ok(CommandOutput {
                        success: true,
                        stdout: String::new(),
                        stderr: String::new(),
                    });
                }
                Ok(CommandOutput {
                    success: false,
                    stdout: String::new(),
                    stderr: "unhandled".to_owned(),
                })
            }
        }
        let fake = Arc::new(StrvFake {
            values: StdMutex::new(BTreeMap::from([(
                (
                    "org.gnome.mutter.keybindings".to_owned(),
                    "switch-windows".to_owned(),
                ),
                "['<Alt>Tab', 'mystery-entry', '']".to_owned(),
            )])),
            seen_env: StdMutex::new(Vec::new()),
        });
        let store = GnomeSettingsStore::with_runner(
            fake.clone(),
            "gsettings",
            SchemaLocation::SystemDefault,
        );
        let env = vec![("GSETTINGS_BACKEND".to_owned(), "keyfile".to_owned())];
        let current = store
            .get_strv("org.gnome.mutter.keybindings", "switch-windows", &env)
            .expect("foreign read");
        assert_eq!(current, vec!["<Alt>Tab", "mystery-entry", ""]);
        // Rewrite with the known entry stripped, unknown entries kept.
        let kept: Vec<String> = current
            .iter()
            .filter(|entry| entry.as_str() != "<Alt>Tab")
            .cloned()
            .collect();
        store
            .set_strv_verified(
                "org.gnome.mutter.keybindings",
                "switch-windows",
                &kept,
                &env,
            )
            .expect("verified write");
        let stored = fake
            .values
            .lock()
            .expect("lock")
            .get(&(
                "org.gnome.mutter.keybindings".to_owned(),
                "switch-windows".to_owned(),
            ))
            .expect("stored")
            .clone();
        assert_eq!(stored, "['mystery-entry', '']");
        assert_eq!(
            store
                .get_strv("org.gnome.mutter.keybindings", "switch-windows", &env)
                .expect("read back"),
            kept
        );
        // Per-child env reached every child.
        assert!(
            fake.seen_env
                .lock()
                .expect("lock")
                .iter()
                .all(|(_, seen)| seen == &env)
        );
        // Empty vector writes `[]`.
        store
            .set_strv_verified("org.gnome.mutter.keybindings", "switch-windows", &[], &env)
            .expect("empty write");
        assert_eq!(
            store
                .get_strv("org.gnome.mutter.keybindings", "switch-windows", &env)
                .expect("empty read"),
            Vec::<String>::new()
        );
    }

    /// Compiled-fixture round-trip for the `as` seam: compiles the repo
    /// schema into a temp dir and uses a per-child `keyfile` backend
    /// under a temp `XDG_CONFIG_HOME`. Skips (does not fail) when the
    /// host lacks `glib-compile-schemas`/`gsettings` or when
    /// `GSETTINGS_BACKEND` is already set in this process, so no run
    /// can touch foreign desktop state.
    #[test]
    fn compiled_fixture_strv_round_trip_isolated() {
        if env::var_os("GSETTINGS_BACKEND").is_some_and(|v| !v.is_empty()) {
            return;
        }
        let compile = Command::new("glib-compile-schemas")
            .arg("--version")
            .output();
        let gsettings_ok = Command::new("gsettings")
            .arg("--version")
            .output()
            .is_ok_and(|output| output.status.success());
        if compile.is_err() || !gsettings_ok {
            return;
        }
        let schema_dir = tempfile::tempdir().expect("schema tempdir");
        let config_dir = tempfile::tempdir().expect("config tempdir");
        let schema_xml = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../gnome/schemas/org.gnome.shell.extensions.omnitiler.gschema.xml");
        fs::copy(
            &schema_xml,
            schema_dir
                .path()
                .join("org.gnome.shell.extensions.omnitiler.gschema.xml"),
        )
        .expect("copy schema xml");
        let compiled = Command::new("glib-compile-schemas")
            .arg(schema_dir.path())
            .output()
            .expect("compile schemas");
        assert!(
            compiled.status.success(),
            "glib-compile-schemas failed: {}",
            String::from_utf8_lossy(&compiled.stderr)
        );
        let store = GnomeSettingsStore::with_runner(
            Arc::new(ProcessRunner),
            "gsettings",
            SchemaLocation::Dir(schema_dir.path().to_path_buf()),
        );
        let env = vec![
            ("GSETTINGS_BACKEND".to_owned(), "keyfile".to_owned()),
            (
                "XDG_CONFIG_HOME".to_owned(),
                config_dir.path().to_string_lossy().into_owned(),
            ),
        ];
        let defaults = store
            .get_strv(GNOME_SCHEMA_ID, "focus-left", &env)
            .expect("compiled default reads");
        assert_eq!(defaults, vec!["<Super>h", "<Super>Left"]);
        let authored = vec!["<Super>h".to_owned(), "weird'\\entry".to_owned()];
        store
            .set_strv_verified(GNOME_SCHEMA_ID, "focus-left", &authored, &env)
            .expect("compiled write verifies");
        assert_eq!(
            store
                .get_strv(GNOME_SCHEMA_ID, "focus-left", &env)
                .expect("compiled read back"),
            authored
        );
        store
            .set_strv_verified(GNOME_SCHEMA_ID, "focus-left", &defaults, &env)
            .expect("compiled restore");
    }

    #[test]
    fn process_runner_drains_pipe_sized_stdout_and_stderr() {
        // Both streams exceed the 64 KiB pipe buffer: a runner that waits
        // for exit before reading deadlocks until its deadline instead of
        // returning the child's output.
        let output = ProcessRunner
            .run(
                "sh",
                &[
                    "-c",
                    "head -c 262144 /dev/zero; head -c 262144 /dev/zero >&2",
                ],
            )
            .expect("pipe-sized output completes");
        assert!(output.success, "child failed: {}", output.stderr.len());
        assert_eq!(output.stdout.len(), 262_144);
        assert_eq!(output.stderr.len(), 262_144);
    }

    #[test]
    fn process_runner_keeps_output_after_invalid_utf8() {
        let output = ProcessRunner
            .run("sh", &["-c", "printf 'a\\377b'; printf 'c\\377d' >&2"])
            .expect("read both pipes");
        assert!(output.success);
        assert_eq!(output.stdout, "a\u{fffd}b");
        assert_eq!(output.stderr, "c\u{fffd}d");
    }

    #[test]
    fn workspaces_field_label_and_read_failure_severity() {
        let fake = Arc::new(FakeRunner::with_values(&[(
            "workspaces-only-on-primary",
            "true",
        )]));
        let backend = fake_backend(Arc::clone(&fake));
        let sections = backend.platform_sections(catalog::SettingsPageId::Workspaces);
        let field = &sections[0].fields[0];
        assert_eq!(field.label, "Workspaces only on primary");
        assert_eq!(
            field.kind,
            PlatformFieldKind::ReadOnlyStatus {
                badge: "Primary only".to_owned(),
                severity: HealthSeverity::Healthy,
            }
        );
        *fake.fail_get.lock().expect("lock") = true;
        let sections = backend.platform_sections(catalog::SettingsPageId::Workspaces);
        let field = &sections[0].fields[0];
        assert_eq!(
            field.kind,
            PlatformFieldKind::ReadOnlyStatus {
                badge: "Unavailable".to_owned(),
                severity: HealthSeverity::Advisory,
            },
            "a failed Mutter read is not healthy"
        );
        let item = backend
            .health_items()
            .into_iter()
            .find(|item| item.id == "gnome-workspaces-only-on-primary")
            .expect("scope health item on read failure");
        assert_eq!(item.severity, HealthSeverity::Advisory);
    }
}
