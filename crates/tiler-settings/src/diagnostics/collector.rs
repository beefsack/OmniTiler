//! Shared local collection for diagnostics exports (spec section 4).
//!
//! The GNOME journal lane and the host metadata helpers live here so
//! the `omnitiler diagnostics` CLI and the Settings System export
//! share one bounded, sanitised input path instead of drifting
//! copies. Collection is read-only: journalctl with exact Shell user
//! units and an anchored marker grep, a two-second process deadline,
//! and tiler-log's exact unit/message predicates applied before any
//! record is handed to the builder (which re-applies its own closed
//! field projection as defence in depth).

use std::env;
#[cfg(target_os = "linux")]
use std::process::Command;

use serde_json::{Map, Value};

#[cfg(target_os = "linux")]
use tiler_log::scrub::gnome_journal_record_allowed;
use time::OffsetDateTime;

use super::{
    ActiveLogLevel, BuildProfile, BuiltArchive, ExportError, ExportMetadata, ExportRequest,
    JournalRecord, Platform, ScrubIdentity, archive_file_name, build_archive,
};
use crate::daemon_control::DaemonControlClient;
use crate::host_backend::{HealthCheckItem, HealthSeverity, SettingsHostBackend};

/// Same two-second budget as the D-Bus summary call.
#[cfg(target_os = "linux")]
const JOURNALCTL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);
#[cfg(target_os = "linux")]
const JOURNAL_FIELDS: &str = "--output-fields=__REALTIME_TIMESTAMP,MESSAGE,QT_CATEGORY,_SYSTEMD_USER_UNIT,_SYSTEMD_UNIT,_COMM";
/// Marker-first journalctl filter. Anchored: the marker is the leading
/// MESSAGE token, never an incidental later mention.
#[cfg(target_os = "linux")]
const GNOME_JOURNAL_GREP: &str = r"--grep=^\[omnitiler\]";
#[cfg(target_os = "linux")]
const JOURNAL_MAX_RECORDS: usize = 2_000;
#[cfg(target_os = "linux")]
const OS_RELEASE_MAX_CHARS: usize = 200;

/// Collect allowlisted GNOME Shell journal records for the last 15
/// minutes. Returns `None` when journalctl fails or exceeds its
/// deadline, matching the spec's omission behaviour.
#[cfg(target_os = "linux")]
#[must_use]
pub fn collect_gnome_journal() -> Option<Vec<JournalRecord>> {
    let mut command = Command::new("journalctl");
    command.args(gnome_journalctl_args());
    let stdout = output_with_deadline(&mut command, JOURNALCTL_TIMEOUT)?;
    Some(parse_gnome_journal_records(&stdout))
}

#[cfg(not(target_os = "linux"))]
#[must_use]
pub fn collect_gnome_journal() -> Option<Vec<JournalRecord>> {
    None
}

#[cfg(target_os = "linux")]
fn gnome_journalctl_args() -> Vec<String> {
    // `--grep` with an ordinary `--lines` makes journalctl imply
    // `--reverse` (newest first). Capping at exactly the retained
    // record count keeps the newest rows and makes the parser cap a
    // no-op for them.
    let mut args = vec![
        "--user".to_owned(),
        "--quiet".to_owned(),
        "--no-pager".to_owned(),
        "--output=json".to_owned(),
        JOURNAL_FIELDS.to_owned(),
        "--lines".to_owned(),
        JOURNAL_MAX_RECORDS.to_string(),
        "--since".to_owned(),
        "-15 min".to_owned(),
    ];
    // Exactly the two supported user units, never a unit pattern:
    // the active journal's exact unit match is the discovery seam,
    // because Shell may run as either template unit. The marker grep
    // runs inside journalctl, before its line cap, so unrelated
    // Shell rows cannot crowd marked OmniTiler rows out.
    for unit in tiler_log::scrub::GNOME_SHELL_UNITS {
        args.push("--user-unit".to_owned());
        args.push(unit.to_owned());
    }
    args.push(GNOME_JOURNAL_GREP.to_owned());
    args
}

#[cfg(target_os = "linux")]
fn parse_gnome_journal_records(bytes: &[u8]) -> Vec<JournalRecord> {
    let mut records = Vec::new();
    for line in bytes.split(|byte| *byte == b'\n') {
        if line.is_empty() {
            continue;
        }
        let Ok(value) = serde_json::from_slice::<Value>(line) else {
            continue;
        };
        let Some(object) = value.as_object() else {
            continue;
        };
        let Some(message) = object.get("MESSAGE").and_then(Value::as_str) else {
            continue;
        };
        let category = object.get("QT_CATEGORY").and_then(Value::as_str);
        let comm = object.get("_COMM").and_then(Value::as_str);
        let unit = object
            .get("_SYSTEMD_USER_UNIT")
            .or_else(|| object.get("_SYSTEMD_UNIT"))
            .and_then(Value::as_str);
        let Some(timestamp) = object.get("__REALTIME_TIMESTAMP").and_then(|value| {
            value
                .as_str()
                .and_then(|text| text.parse::<u64>().ok())
                .or_else(|| value.as_u64())
        }) else {
            continue;
        };
        if !gnome_journal_record_allowed(unit.unwrap_or_default(), message) {
            continue;
        }
        if message.chars().any(char::is_control) {
            // Keep every archived journal record on one line; a
            // producer emitting control bytes is outside the
            // approved diagnostic grammar.
            continue;
        }
        records.push(JournalRecord {
            timestamp_unix_seconds: (timestamp / 1_000_000) as i64,
            category: category.map(str::to_owned),
            unit: unit.map(str::to_owned),
            comm: comm.map(str::to_owned),
            message: message.to_owned(),
        });
    }
    // GNOME `--grep` rows arrive newest-first (journalctl implies
    // `--reverse`): keep the head (newest), then reverse so callers
    // always see chronological order.
    records.truncate(JOURNAL_MAX_RECORDS);
    records.reverse();
    records
}

/// Captures stdout from a successful command within one deadline. A
/// reader drains the pipe while the child runs; stderr is never
/// used. The caller never joins the reader, so a descendant holding
/// a pipe cannot delay it.
#[cfg(target_os = "linux")]
fn output_with_deadline(command: &mut Command, timeout: std::time::Duration) -> Option<Vec<u8>> {
    use std::io::Read as _;
    use std::process::Stdio;
    use std::sync::mpsc;
    use std::thread;
    use std::time::Instant;

    let deadline = Instant::now() + timeout;
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let output = (|| {
        let mut pipe = child.stdout.take()?;
        let (sender, receiver) = mpsc::channel();
        thread::Builder::new()
            .spawn(move || {
                let mut bytes = Vec::new();
                let result = pipe.read_to_end(&mut bytes).map(|_| bytes);
                let _ = sender.send(result);
            })
            .ok()?;
        loop {
            let remaining = deadline.checked_duration_since(Instant::now())?;
            if let Some(status) = child.try_wait().ok()? {
                return if status.success() {
                    receiver.recv_timeout(remaining).ok()?.ok()
                } else {
                    None
                };
            }
            thread::sleep(remaining.min(std::time::Duration::from_millis(10)));
        }
    })();
    if output.is_none() {
        let _ = child.kill();
        let _ = child.wait();
    }
    output
}

/// Scrub identity from the process environment and the local
/// hostname, shared by the CLI and the Settings exporter.
#[must_use]
pub fn scrub_identity() -> ScrubIdentity {
    ScrubIdentity {
        home: env::var("HOME")
            .ok()
            .filter(|value| !value.is_empty())
            .or_else(|| {
                env::var("USERPROFILE")
                    .ok()
                    .filter(|value| !value.is_empty())
            }),
        hostname: local_hostname(),
        username: env::var("USER")
            .ok()
            .filter(|value| !value.is_empty())
            .or_else(|| env::var("LOGNAME").ok().filter(|value| !value.is_empty()))
            .or_else(|| env::var("USERNAME").ok().filter(|value| !value.is_empty())),
    }
}

#[cfg(target_os = "linux")]
fn local_hostname() -> Option<String> {
    let system = rustix::system::uname();
    let name = system.nodename().to_string_lossy().into_owned();
    (!name.is_empty()).then_some(name)
}

#[cfg(not(target_os = "linux"))]
fn local_hostname() -> Option<String> {
    env::var("COMPUTERNAME")
        .ok()
        .filter(|value| !value.is_empty())
        .or_else(|| env::var("HOSTNAME").ok().filter(|value| !value.is_empty()))
}

/// Generic OS release string for `manifest.json`.
#[must_use]
pub fn os_version() -> String {
    #[cfg(target_os = "linux")]
    {
        std::fs::read_to_string("/etc/os-release")
            .ok()
            .and_then(|text| parse_os_release(&text))
            .unwrap_or_else(kernel_version)
    }
    #[cfg(not(target_os = "linux"))]
    {
        "unknown".to_owned()
    }
}

#[cfg(target_os = "linux")]
fn parse_os_release(text: &str) -> Option<String> {
    for line in text.lines() {
        let Some(value) = line.trim().strip_prefix("PRETTY_NAME=") else {
            continue;
        };
        let value = value.trim();
        let value = value
            .strip_prefix('"')
            .and_then(|inner| inner.strip_suffix('"'))
            .or_else(|| {
                value
                    .strip_prefix('\'')
                    .and_then(|inner| inner.strip_suffix('\''))
            })
            .unwrap_or(value);
        let cleaned: String = value
            .chars()
            .filter(|character| !character.is_control())
            .take(OS_RELEASE_MAX_CHARS)
            .collect();
        let cleaned = cleaned.trim();
        if !cleaned.is_empty() {
            return Some(cleaned.to_owned());
        }
    }
    None
}

#[cfg(target_os = "linux")]
fn kernel_version() -> String {
    let system = rustix::system::uname();
    let release = system.release().to_string_lossy();
    let release = release.trim();
    if release.is_empty() {
        "unknown".to_owned()
    } else {
        format!("Linux {release}")
    }
}

/// `release` / `debug` token from the build profile.
#[must_use]
pub const fn build_profile() -> BuildProfile {
    if cfg!(debug_assertions) {
        BuildProfile::Debug
    } else {
        BuildProfile::Release
    }
}

/// Current UTC instant for export timestamps.
#[must_use]
pub fn now_utc() -> OffsetDateTime {
    OffsetDateTime::now_utc()
}

/// Standard log directory for this host, or `None` when unavailable.
#[must_use]
pub fn default_log_dir() -> Option<std::path::PathBuf> {
    tiler_log::default_log_dir().ok()
}

/// First existing candidate download directory: `$XDG_DOWNLOAD_DIR`,
/// then `~/Downloads`, then `~/Desktop`. Pure apart from the
/// directory-existence probes, so tests can pass fixture homes.
fn pick_download_dir(
    xdg_download: Option<std::path::PathBuf>,
    home: Option<std::path::PathBuf>,
) -> Option<std::path::PathBuf> {
    let mut candidates = Vec::new();
    if let Some(dir) = xdg_download {
        candidates.push(dir);
    }
    if let Some(home) = home {
        candidates.push(home.join("Downloads"));
        candidates.push(home.join("Desktop"));
    }
    candidates.into_iter().find(|dir| dir.is_dir())
}

/// Default save destination for one GUI export: the timestamped
/// archive name under the first existing of `$XDG_DOWNLOAD_DIR`,
/// `~/Downloads`, `~/Desktop`, else the current directory.
#[must_use]
pub fn default_diagnostics_destination() -> std::path::PathBuf {
    let name = archive_file_name(now_utc());
    let xdg = env::var_os("XDG_DOWNLOAD_DIR")
        .filter(|value| !value.is_empty())
        .map(std::path::PathBuf::from);
    let home = env::var_os("HOME")
        .filter(|value| !value.is_empty())
        .map(std::path::PathBuf::from);
    match pick_download_dir(xdg, home) {
        Some(dir) => dir.join(name),
        None => std::path::PathBuf::from(name),
    }
}

/// Whether this host session selects GNOME, mirroring the broker
/// convention: `XDG_CURRENT_DESKTOP` split on `:` (ASCII
/// case-insensitive), KDE/Plasma wins over GNOME, and an explicit
/// GSettings schemadir override selects GNOME on its own so isolated
/// fixtures can run under any desktop. Used only to gate the
/// backend-less offline export; the healthy path composes through
/// the host backend instead.
#[must_use]
pub fn gnome_host_selected() -> bool {
    if env::var_os("OMNITILER_GNOME_SCHEMADIR").is_some_and(|value| !value.is_empty()) {
        return true;
    }
    let Some(desktop) = env::var("XDG_CURRENT_DESKTOP").ok() else {
        return false;
    };
    let mut saw_gnome = false;
    for component in desktop.split(':') {
        if component.eq_ignore_ascii_case("kde") || component.eq_ignore_ascii_case("plasma") {
            return false;
        }
        if component.eq_ignore_ascii_case("gnome") {
            saw_gnome = true;
        }
    }
    saw_gnome
}

/// One health checklist item as a plain JSON object. Only the
/// descriptive fields are written: remediation URIs, page targets and
/// host actions are UI navigation, not export content, and must not
/// leak into the archive.
fn health_item_json(item: &HealthCheckItem) -> Value {
    let mut object = Map::new();
    object.insert("id".to_owned(), Value::String(item.id.clone()));
    object.insert("title".to_owned(), Value::String(item.title.clone()));
    object.insert("detail".to_owned(), Value::String(item.detail.clone()));
    object.insert(
        "severity".to_owned(),
        Value::String(
            match item.severity {
                HealthSeverity::Healthy => "healthy",
                HealthSeverity::Advisory => "advisory",
                HealthSeverity::ActionRequired => "action-required",
            }
            .to_owned(),
        ),
    );
    object.insert("mandatory".to_owned(), Value::Bool(item.mandatory));
    Value::Object(object)
}

/// Assemble one GNOME export request from already-collected parts.
/// Callers collect the journal lane before calling, so the export
/// timestamp captured here is never older than a collected record.
#[allow(clippy::too_many_arguments)]
fn gnome_export_request(
    redact_apps: bool,
    omnitiler_version: &str,
    git_commit: Option<&str>,
    daemon_reachable: bool,
    active_log_level: Option<ActiveLogLevel>,
    health_snapshot: Option<Value>,
    settings_effective: Option<Value>,
    world_state_summary: Option<Value>,
    compositor_journal: Option<Vec<JournalRecord>>,
    log_dir: Option<std::path::PathBuf>,
) -> ExportRequest {
    ExportRequest {
        exported_at: now_utc(),
        metadata: ExportMetadata {
            omnitiler_version: omnitiler_version.to_owned(),
            git_commit: git_commit.map(str::to_owned),
            build_profile: build_profile(),
            platform: Platform::LinuxGnome,
            os_version: os_version(),
            // GNOME-selected hosts only: the caller gates on the
            // composed GNOME backend or `gnome_host_selected`.
            compositor: compositor_label(Platform::LinuxGnome, true),
            displays: Vec::new(),
            daemon_reachable,
            active_log_level,
            redact_apps,
        },
        identity: scrub_identity(),
        log_dir,
        health_snapshot,
        settings_effective,
        world_state_summary,
        compositor_journal,
        app_names: Vec::new(),
    }
}

/// The single GNOME collect/build path. `backend` supplies effective
/// settings (omitted when its load fails: a broken or missing schema
/// must not block the read-only export) and checklist items;
/// `control` supplies the daemon snapshot and sanitised world
/// summary when reachable. Either may be absent (the offline
/// wrapper passes no backend and a session-bus control client;
/// tests pass fakes and explicit empty journal/log sources, so no
/// real journalctl, log directory, or desktop service is touched).
#[allow(clippy::too_many_arguments)]
pub(crate) fn build_gnome_export_inner(
    backend: Option<&dyn SettingsHostBackend>,
    control: Option<&dyn DaemonControlClient>,
    redact_apps: bool,
    omnitiler_version: &str,
    git_commit: Option<&str>,
    compositor_journal: Option<Vec<JournalRecord>>,
    log_dir: Option<std::path::PathBuf>,
) -> Result<BuiltArchive, ExportError> {
    let settings_effective = backend.and_then(|backend| {
        backend
            .load_portable()
            .ok()
            .and_then(|loaded| serde_json::to_value(&loaded.settings).ok())
    });
    let items: Vec<Value> = backend.map_or_else(Vec::new, |backend| {
        backend
            .health_items()
            .iter()
            .map(health_item_json)
            .collect()
    });

    let (daemon_reachable, active_log_level, daemon_snapshot) = match control {
        Some(control) => match control.get_health_snapshot() {
            Ok(snapshot) => {
                let level = snapshot.active_log_level;
                let value = serde_json::to_value(&snapshot).ok();
                (true, Some(level), value)
            }
            Err(_) => (false, None, None),
        },
        None => (false, None, None),
    };
    let world_state_summary = match (daemon_reachable, control) {
        (true, Some(control)) => control
            .get_sanitized_world_summary()
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok()),
        _ => None,
    };

    // A health entry exists when a backend produced checklist items
    // or a daemon snapshot was actually read; the backend-less,
    // daemon-less export omits it entirely.
    let health_snapshot = if backend.is_some() || daemon_snapshot.is_some() {
        let mut health_object = Map::new();
        health_object.insert("daemon".to_owned(), daemon_snapshot.unwrap_or(Value::Null));
        health_object.insert("items".to_owned(), Value::Array(items));
        Some(Value::Object(health_object))
    } else {
        None
    };

    let request = gnome_export_request(
        redact_apps,
        omnitiler_version,
        git_commit,
        daemon_reachable,
        active_log_level,
        health_snapshot,
        settings_effective,
        world_state_summary,
        compositor_journal,
        log_dir,
    );
    build_archive(&request)
}

/// Build the GNOME diagnostics archive from the composed host
/// backend: effective settings when readable, health items, the
/// live daemon snapshot and sanitised world summary when reachable,
/// approved log tails, and the shared GNOME journal lane.
pub fn build_gnome_export(
    backend: &dyn SettingsHostBackend,
    redact_apps: bool,
    omnitiler_version: &str,
    git_commit: Option<&str>,
) -> Result<BuiltArchive, ExportError> {
    build_gnome_export_inner(
        Some(backend),
        Some(backend.control()),
        redact_apps,
        omnitiler_version,
        git_commit,
        collect_gnome_journal(),
        default_log_dir(),
    )
}

/// Backend-less GNOME export for hosts where no settings backend
/// could be composed (missing schema, failed composition): approved
/// log tails and the journal lane, plus the daemon health snapshot
/// and sanitised world summary when the session-bus client
/// (NoAutoStart calls) can reach the broker. Callers gate this on
/// `gnome_host_selected`.
pub fn build_gnome_export_offline(
    redact_apps: bool,
    omnitiler_version: &str,
    git_commit: Option<&str>,
) -> Result<BuiltArchive, ExportError> {
    #[cfg(target_os = "linux")]
    {
        let client = crate::daemon_control::DBusDaemonControlClient::connect_default().ok();
        let control: Option<&dyn DaemonControlClient> = client
            .as_ref()
            .map(|client| client as &dyn DaemonControlClient);
        build_gnome_export_inner(
            None,
            control,
            redact_apps,
            omnitiler_version,
            git_commit,
            collect_gnome_journal(),
            default_log_dir(),
        )
    }
    #[cfg(not(target_os = "linux"))]
    {
        build_gnome_export_inner(
            None,
            None,
            redact_apps,
            omnitiler_version,
            git_commit,
            collect_gnome_journal(),
            default_log_dir(),
        )
    }
}

/// Compositor label for `manifest.json`. Only the desktop token the
/// caller actually observed is named; an unconfirmed selection is
/// reported as unknown.
#[must_use]
pub fn compositor_label(platform: Platform, confirmed: bool) -> String {
    if !confirmed {
        return match platform {
            Platform::LinuxKde => "unknown (selected host: kde)".to_owned(),
            Platform::LinuxGnome => "unknown (selected host: gnome)".to_owned(),
            Platform::Windows | Platform::Macos => "unknown".to_owned(),
        };
    }
    let name = match platform {
        Platform::LinuxKde => "KWin",
        Platform::LinuxGnome => "GNOME Shell",
        Platform::Windows => "DWM",
        Platform::Macos => "WindowServer",
    };
    let session = env::var("XDG_SESSION_TYPE").ok().unwrap_or_default();
    if session.eq_ignore_ascii_case("wayland") {
        format!("{name} (Wayland)")
    } else if session.eq_ignore_ascii_case("x11") {
        format!("{name} (X11)")
    } else {
        name.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn gnome_journalctl_args_use_exact_user_units_and_anchored_marker() {
        let args = gnome_journalctl_args();
        let unit_values: Vec<&str> = args
            .windows(2)
            .filter(|pair| pair[0] == "--user-unit")
            .map(|pair| pair[1].as_str())
            .collect();
        assert_eq!(
            unit_values,
            vec![
                "org.gnome.Shell@wayland.service",
                "org.gnome.Shell@user.service",
            ]
        );
        assert!(!args.iter().any(|arg| arg == "--unit"));
        assert!(args.iter().any(|arg| arg == GNOME_JOURNAL_GREP));
        assert_eq!(GNOME_JOURNAL_GREP, r"--grep=^\[omnitiler\]");
        // `--grep` implies `--reverse`: cap at exactly the retained
        // record count so journalctl returns the newest rows.
        assert!(
            args.windows(2)
                .any(|pair| pair[0] == "--lines" && pair[1] == JOURNAL_MAX_RECORDS.to_string())
        );
        assert!(!args.iter().any(|arg| arg.contains('*')));
    }

    #[test]
    fn download_dir_prefers_existing_xdg_then_downloads_then_desktop() {
        let home = tempfile::tempdir().expect("tempdir");
        let missing = home.path().join("missing");
        // Nothing exists: no suggestion (caller falls back to cwd).
        assert_eq!(
            pick_download_dir(Some(missing.clone()), Some(home.path().to_path_buf())),
            None
        );
        // Desktop only.
        std::fs::create_dir(home.path().join("Desktop")).expect("Desktop dir");
        assert_eq!(
            pick_download_dir(Some(missing.clone()), Some(home.path().to_path_buf())),
            Some(home.path().join("Desktop"))
        );
        // Downloads beats Desktop; an existing XDG dir beats both.
        std::fs::create_dir(home.path().join("Downloads")).expect("Downloads dir");
        assert_eq!(
            pick_download_dir(None, Some(home.path().to_path_buf())),
            Some(home.path().join("Downloads"))
        );
        let xdg = tempfile::tempdir().expect("tempdir");
        assert_eq!(
            pick_download_dir(
                Some(xdg.path().to_path_buf()),
                Some(home.path().to_path_buf())
            ),
            Some(xdg.path().to_path_buf())
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn os_release_pretty_name_parses() {
        assert_eq!(
            parse_os_release("NAME=\"Fedora Linux\"\nPRETTY_NAME=\"Fedora Linux 42\""),
            Some("Fedora Linux 42".to_owned())
        );
        assert_eq!(parse_os_release("NAME=x"), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn gnome_parser_admits_exact_units_and_markers_only() {
        let row = |unit: &str, message: &str, ts: u64| {
            serde_json::json!({
                "__REALTIME_TIMESTAMP": ts.to_string(),
                "MESSAGE": message,
                "_SYSTEMD_USER_UNIT": unit,
                "_COMM": "gnome-shell",
            })
            .to_string()
        };
        let bytes = [
            row(
                "org.gnome.Shell@user.service",
                "[omnitiler] warn: event=x",
                2_000_000,
            ),
            row(
                "org.gnome.Shell@wayland.service",
                "unrelated shell noise",
                1_000_000,
            ),
            row("other.service", "[omnitiler] warn: event=x", 3_000_000),
            row(
                "org.gnome.Shell@wayland.service",
                "see [omnitiler] later",
                4_000_000,
            ),
        ]
        .join("\n");
        let records = parse_gnome_journal_records(bytes.as_bytes());
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].timestamp_unix_seconds, 2);
        assert_eq!(
            records[0].unit.as_deref(),
            Some("org.gnome.Shell@user.service")
        );
    }
}
