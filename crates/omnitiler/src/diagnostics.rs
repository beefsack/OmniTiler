#![forbid(unsafe_code)]
//! `omnitiler diagnostics` platform collector.
//!
//! The archive builder lives in `tiler-settings`; this module only resolves the
//! destination, gathers bounded local inputs, and prints the saved archive
//! summary. Collection never writes settings, never calls the daemon's
//! mutating control methods, and never opens a non-Unix session bus.

use std::env;
#[cfg(all(test, target_os = "linux"))]
use std::path::Path;
use std::path::PathBuf;
#[cfg(target_os = "linux")]
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;
#[cfg(target_os = "linux")]
use tiler_broker::host::{Host, HostReason, resolve_auto};
use tiler_settings::diagnostics::{
    self as export, BuildProfile, ExportMetadata, ExportRequest, JournalRecord, Platform,
    ScrubIdentity,
    cli::{Options, Report, destination},
};

/// Planner service identity on the Linux session bus.
const PLANNER_SERVICE: &str = "com.omnitiler.Planner";
const PLANNER_OBJECT: &str = "/com/omnitiler/Planner";
const PLANNER_INTERFACE: &str = "com.omnitiler.Planner1";
const SUMMARY_METHOD: &str = "GetSanitizedWorldSummary";

const DBUS_METHOD_TIMEOUT: Duration = Duration::from_secs(2);
#[cfg(target_os = "linux")]
const JOURNAL_LOOKBACK_ARGS: &[&str] = &["--since", "-15 min"];
#[cfg(target_os = "linux")]
const JOURNAL_FIELDS: &str = "--output-fields=__REALTIME_TIMESTAMP,MESSAGE,QT_CATEGORY,_SYSTEMD_USER_UNIT,_SYSTEMD_UNIT,_COMM";
#[cfg(target_os = "linux")]
const JOURNAL_MAX_RUNNER_LINES: &str = "20000";
#[cfg(target_os = "linux")]
const JOURNAL_MAX_RECORDS: usize = 2000;
/// Same 2 s budget as the D-Bus summary call.
#[cfg(target_os = "linux")]
const JOURNALCTL_TIMEOUT: Duration = Duration::from_secs(2);

/// Selected desktop plus whether the desktop token was actually observed.
#[derive(Clone, Copy)]
struct DetectedDesktop {
    kind: DesktopKind,
    confirmed: bool,
}

/// Per-target detection constructs only that target's variant; the other
/// variants remain for the shared `platform`/`compositor` mapping.
#[allow(dead_code)]
#[derive(Clone, Copy, PartialEq, Eq)]
enum DesktopKind {
    Kde,
    Gnome,
    Windows,
    Macos,
}

#[cfg(target_os = "linux")]
fn detect_desktop() -> DetectedDesktop {
    let selection = resolve_auto(env::var("XDG_CURRENT_DESKTOP").ok().as_deref());
    let kind = match selection.host {
        Host::Kde => DesktopKind::Kde,
        Host::Gnome => DesktopKind::Gnome,
    };
    DetectedDesktop {
        kind,
        confirmed: selection.reason != HostReason::AutoFallback,
    }
}

#[cfg(target_os = "windows")]
fn detect_desktop() -> DetectedDesktop {
    DetectedDesktop {
        kind: DesktopKind::Windows,
        confirmed: false,
    }
}

#[cfg(target_os = "macos")]
fn detect_desktop() -> DetectedDesktop {
    DetectedDesktop {
        kind: DesktopKind::Macos,
        confirmed: false,
    }
}

#[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
fn detect_desktop() -> DetectedDesktop {
    DetectedDesktop {
        kind: DesktopKind::Kde,
        confirmed: false,
    }
}

/// Run `omnitiler diagnostics`. Returns an error suitable for the CLI error
/// prefix and exits through the shared `main` failure path.
pub fn run(args: &[String]) -> Result<(), String> {
    let options = Options::parse(args)?;
    let desktop = detect_desktop();
    let world = fetch_world_summary();
    let journal = if options.no_journal {
        None
    } else {
        collect_journal(desktop.kind)
    };
    // Capture the export time after collection so records observed during the
    // bounded journal read are not considered newer than the export.
    let exported_at = time::OffsetDateTime::now_utc();
    let archive_name = export::archive_file_name(exported_at);
    let destination = destination(options.out.as_deref(), &archive_name)?;

    let request = ExportRequest {
        exported_at,
        metadata: ExportMetadata {
            omnitiler_version: env!("CARGO_PKG_VERSION").to_owned(),
            git_commit: option_env!("OMNITILER_SOURCE_REV")
                .filter(|value| !value.is_empty())
                .map(str::to_owned),
            build_profile: build_profile(),
            platform: platform(desktop.kind),
            os_version: os_version(),
            compositor: compositor(desktop),
            displays: Vec::new(),
            daemon_reachable: world.reachable,
            active_log_level: None,
            redact_apps: options.redact_apps,
        },
        identity: scrub_identity(),
        log_dir: log_dir(),
        health_snapshot: None,
        settings_effective: None,
        world_state_summary: world.summary,
        compositor_journal: journal,
        app_names: Vec::new(),
    };

    let report =
        export::write_archive(&request, &destination).map_err(|error| error.to_string())?;
    println!("{}", Report(&report));
    Ok(())
}

fn platform(kind: DesktopKind) -> Platform {
    match kind {
        DesktopKind::Kde => Platform::LinuxKde,
        DesktopKind::Gnome => Platform::LinuxGnome,
        DesktopKind::Windows => Platform::Windows,
        DesktopKind::Macos => Platform::Macos,
    }
}

// Host metadata and scrub identity are shared with the Settings
// exporter through `tiler-settings` (see `diagnostics::collector`);
// the local wrappers keep the call sites below unchanged.
fn build_profile() -> BuildProfile {
    export::collector::build_profile()
}

fn compositor(desktop: DetectedDesktop) -> String {
    export::collector::compositor_label(platform(desktop.kind), desktop.confirmed)
}

fn os_version() -> String {
    export::collector::os_version()
}

fn scrub_identity() -> ScrubIdentity {
    export::collector::scrub_identity()
}

fn log_dir() -> Option<PathBuf> {
    tiler_log::default_log_dir().ok()
}

struct WorldSummary {
    reachable: bool,
    summary: Option<Value>,
}

fn unreachable_world_summary() -> WorldSummary {
    WorldSummary {
        reachable: false,
        summary: None,
    }
}

fn fetch_world_summary() -> WorldSummary {
    let Some(address) = local_session_bus_address() else {
        return unreachable_world_summary();
    };
    // The whole fetch runs on a worker under one deadline: a `zbus`
    // build has no timeout of its own, and `call_with_flags` bypasses
    // the `method_timeout` path (see the settings D-Bus client). On
    // timeout the handed connection clone is closed so the worker's
    // parked call returns; a worker still building sees the flag and
    // never starts the call. This runs once per diagnostics export,
    // so no repeat-call guard is needed.
    let abandoned = Arc::new(AtomicBool::new(false));
    let (ready_sender, ready_receiver) = mpsc::channel::<zbus::blocking::Connection>();
    let (done_sender, done_receiver) = mpsc::channel::<WorldSummary>();
    let worker_abandoned = Arc::clone(&abandoned);
    let spawned = thread::Builder::new()
        .name("diagnostics-world-summary".to_owned())
        .spawn(move || {
            let connection = zbus::blocking::connection::Builder::address(address.as_str())
                .and_then(|builder| builder.method_timeout(DBUS_METHOD_TIMEOUT).build());
            let Ok(connection) = connection else {
                let _ = done_sender.send(unreachable_world_summary());
                return;
            };
            if ready_sender.send(connection.clone()).is_err()
                || worker_abandoned.load(Ordering::SeqCst)
            {
                return;
            }
            let _ = done_sender.send(fetch_summary_on_connection(&connection));
        });
    if spawned.is_err() {
        return unreachable_world_summary();
    }
    let deadline = Instant::now() + DBUS_METHOD_TIMEOUT;
    let remaining = |deadline: Instant| deadline.checked_duration_since(Instant::now());
    let handed = match remaining(deadline) {
        Some(remaining) => ready_receiver.recv_timeout(remaining).ok(),
        None => None,
    };
    let done = match remaining(deadline) {
        Some(remaining) => done_receiver.recv_timeout(remaining),
        None => Err(mpsc::RecvTimeoutError::Timeout),
    };
    match done {
        Ok(summary) => summary,
        Err(mpsc::RecvTimeoutError::Disconnected) => unreachable_world_summary(),
        Err(mpsc::RecvTimeoutError::Timeout) => {
            abandoned.store(true, Ordering::SeqCst);
            let to_close = handed.or_else(|| ready_receiver.try_recv().ok());
            if let Some(connection) = to_close {
                // Close on a detached thread, never here: close()
                // can block past the deadline when the worker is
                // parked in send holding zbus's socket-write lock
                // (peer not reading). This fetch runs once per
                // diagnostics export in a short-lived CLI, so a
                // detached closer (or a dropped clone if even that
                // spawn fails) is sufficient.
                let _ = thread::Builder::new()
                    .name("diagnostics-world-summary-close".to_owned())
                    .spawn(move || {
                        let _ = connection.close();
                    });
            }
            unreachable_world_summary()
        }
    }
}

fn fetch_summary_on_connection(connection: &zbus::blocking::Connection) -> WorldSummary {
    let proxy = zbus::blocking::Proxy::new(
        connection,
        PLANNER_SERVICE,
        PLANNER_OBJECT,
        PLANNER_INTERFACE,
    );
    let Ok(proxy) = proxy else {
        return unreachable_world_summary();
    };
    match proxy.call_with_flags::<_, _, String>(
        SUMMARY_METHOD,
        zbus::proxy::MethodFlags::NoAutoStart.into(),
        &(),
    ) {
        Ok(Some(summary)) => WorldSummary {
            reachable: true,
            summary: serde_json::from_str(&summary).ok(),
        },
        Ok(None) => unreachable_world_summary(),
        Err(error) => {
            let method_error = match &error {
                zbus::Error::MethodError(name, _, _) => Some(name.as_str()),
                _ => None,
            };
            let reachable = matches!(
                method_error,
                Some("com.omnitiler.Planner1.Unavailable" | "com.omnitiler.Planner1.Unauthorized")
            );
            WorldSummary {
                reachable,
                summary: None,
            }
        }
    }
}

/// Only a configured Unix session bus is contacted. `zbus` would otherwise
/// honor a TCP address or an autolaunch policy; diagnostics must stay local.
fn local_session_bus_address() -> Option<String> {
    if let Some(value) = env::var_os("DBUS_SESSION_BUS_ADDRESS") {
        let value = value.to_str()?;
        if value.is_empty() {
            return None;
        }
        let mut saw_transport = false;
        for entry in value.split(';') {
            if entry.is_empty() {
                continue;
            }
            if !entry.starts_with("unix:") {
                return None;
            }
            saw_transport = true;
        }
        return saw_transport.then(|| value.to_owned());
    }
    let runtime = env::var("XDG_RUNTIME_DIR").ok()?;
    if !runtime.starts_with('/') {
        return None;
    }
    Some(format!("unix:path={runtime}/bus"))
}

/// Captures stdout from a successful command within one deadline. A reader
/// drains the pipe while the child runs; stderr is never used. The caller
/// never joins the reader, so a descendant holding a pipe cannot delay it.
#[cfg(target_os = "linux")]
fn output_with_deadline(command: &mut Command, timeout: Duration) -> Option<Vec<u8>> {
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
            thread::sleep(remaining.min(Duration::from_millis(10)));
        }
    })();
    if output.is_none() {
        let _ = child.kill();
        let _ = child.wait();
    }
    output
}

#[cfg(target_os = "linux")]
fn journalctl_args(kind: DesktopKind) -> Vec<String> {
    // The GNOME lane is collected by the shared collector in
    // `tiler-settings` (exact user units, anchored marker grep);
    // this builder now serves only the KDE lane's comm filters.
    debug_assert!(kind == DesktopKind::Kde);
    let mut args = vec![
        "--user".to_owned(),
        "--quiet".to_owned(),
        "--no-pager".to_owned(),
        "--output=json".to_owned(),
        JOURNAL_FIELDS.to_owned(),
        "--lines".to_owned(),
        JOURNAL_MAX_RUNNER_LINES.to_owned(),
    ];
    args.extend(JOURNAL_LOOKBACK_ARGS.iter().map(|arg| (*arg).to_owned()));
    // KWin owns the native-effect and script diagnostics. Shared `js`
    // rows are admitted only from the Wayland comms: `kwin_wayland`
    // and `.kwin_wayland-w`, the comm journald records for Nix's
    // wrapped KWin. `kwin_x11` stays for the native categories. The
    // `omnitiler.*` category prefix has no journalctl match
    // expression, so the process filter bounds ingestion and the
    // exact category allowlist plus 2,000-record cap are applied after
    // parsing.
    args.extend(
        [
            "_COMM=kwin_wayland",
            "_COMM=.kwin_wayland-w",
            "_COMM=kwin_x11",
        ]
        .into_iter()
        .map(str::to_owned),
    );
    args
}

#[cfg(target_os = "linux")]
fn collect_journal(kind: DesktopKind) -> Option<Vec<JournalRecord>> {
    match kind {
        // Shared with the Settings System export: one bounded,
        // sanitised collection path for the GNOME lane.
        DesktopKind::Gnome => export::collector::collect_gnome_journal(),
        DesktopKind::Kde => {
            let mut command = Command::new("journalctl");
            command.args(journalctl_args(kind));
            let stdout = output_with_deadline(&mut command, JOURNALCTL_TIMEOUT)?;
            Some(parse_journal_records(&stdout, kind))
        }
        DesktopKind::Windows | DesktopKind::Macos => None,
    }
}

#[cfg(not(target_os = "linux"))]
fn collect_journal(_kind: DesktopKind) -> Option<Vec<JournalRecord>> {
    None
}

#[cfg(target_os = "linux")]
fn parse_journal_records(bytes: &[u8], kind: DesktopKind) -> Vec<JournalRecord> {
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
        let timestamp_unix_seconds = (timestamp / 1_000_000) as i64;
        let allowed = match kind {
            DesktopKind::Kde => tiler_log::scrub::kde_journal_record_allowed(
                category.unwrap_or_default(),
                comm.unwrap_or_default(),
                message,
            ),
            DesktopKind::Gnome => {
                tiler_log::scrub::gnome_journal_record_allowed(unit.unwrap_or_default(), message)
            }
            DesktopKind::Windows | DesktopKind::Macos => false,
        };
        if !allowed {
            continue;
        }
        if message.chars().any(char::is_control) {
            // Keep every archived journal record on one line; a producer that
            // emits control bytes is outside the approved diagnostic grammar.
            continue;
        }
        records.push(JournalRecord {
            timestamp_unix_seconds,
            category: category.map(str::to_owned),
            unit: unit.map(str::to_owned),
            comm: comm.map(str::to_owned),
            message: message.to_owned(),
        });
    }
    if kind == DesktopKind::Gnome {
        // GNOME `--grep` rows arrive newest-first (journalctl implies
        // `--reverse`): keep the head (newest), never the tail, then
        // reverse so callers always see chronological order.
        records.truncate(JOURNAL_MAX_RECORDS);
        records.reverse();
    } else if records.len() > JOURNAL_MAX_RECORDS {
        // KDE rows arrive oldest-first: keep the newest tail.
        records.drain(..records.len() - JOURNAL_MAX_RECORDS);
    }
    records
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TestDir(PathBuf);

    impl TestDir {
        fn new(tag: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "omnitiler-diagnostics-{}-{tag}",
                std::process::id()
            ));
            std::fs::create_dir(&path).expect("create test directory");
            Self(path)
        }

        fn path(&self) -> &PathBuf {
            &self.0
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn parse_args(values: &[&str]) -> Result<Options, String> {
        let args = values
            .iter()
            .map(|value| (*value).to_owned())
            .collect::<Vec<_>>();
        Options::parse(&args)
    }

    #[test]
    fn parses_flags_and_refuses_invalid_arguments() {
        let options = parse_args(&["--out", "custom.zip", "--redact-apps", "--no-journal"])
            .expect("valid arguments");
        assert_eq!(options.out, Some(PathBuf::from("custom.zip")));
        assert!(options.redact_apps);
        assert!(options.no_journal);

        let defaults = parse_args(&[]).expect("default arguments");
        assert_eq!(defaults.out, None);
        assert!(!defaults.redact_apps);
        assert!(!defaults.no_journal);

        for arguments in [
            &["--out"][..],
            &["--out", ""],
            &["--out", "a.zip", "--out", "b.zip"],
            &["--redact-apps", "--redact-apps"],
            &["--no-journal", "--no-journal"],
            &["--unknown"],
            &["--out=path.zip"],
        ] {
            assert!(parse_args(arguments).is_err(), "accepted {arguments:?}");
        }
    }

    #[test]
    fn destination_resolves_files_directories_and_explicit_separators() {
        let temp = TestDir::new("destination");
        let archive = "omnitiler-diagnostics-20261202-041502.zip";
        let out_dir = temp.path().join("out");
        std::fs::create_dir(&out_dir).expect("create output directory");
        assert_eq!(
            destination(Some(&out_dir), archive).expect("existing directory"),
            out_dir.join(archive)
        );
        let explicit_dir = PathBuf::from(format!(
            "{}{}",
            out_dir.display(),
            std::path::MAIN_SEPARATOR
        ));
        assert_eq!(
            destination(Some(&explicit_dir), archive).expect("explicit directory"),
            out_dir.join(archive)
        );

        let archive_path = temp.path().join("custom.zip");
        assert_eq!(
            destination(Some(&archive_path), archive).expect("archive path"),
            archive_path
        );
        std::fs::write(&archive_path, b"existing").expect("write archive");
        assert_eq!(
            destination(Some(&archive_path), archive).expect("existing archive"),
            archive_path
        );

        let missing = temp.path().join("missing");
        let missing_with_separator = PathBuf::from(format!(
            "{}{}",
            missing.display(),
            std::path::MAIN_SEPARATOR
        ));
        let error = destination(Some(&missing_with_separator), archive)
            .expect_err("missing explicit directory");
        assert!(error.contains("directory separator"), "{error}");

        let file_with_separator = PathBuf::from(format!(
            "{}{}",
            archive_path.display(),
            std::path::MAIN_SEPARATOR
        ));
        let error = destination(Some(&file_with_separator), archive)
            .expect_err("file with explicit directory separator");
        assert!(error.contains("not an existing directory"), "{error}");

        let current = std::env::current_dir().expect("current directory");
        assert_eq!(
            destination(None, archive).expect("default destination"),
            current.join(archive)
        );
    }

    #[cfg(target_os = "linux")]
    fn journal_bytes(rows: &[Value]) -> Vec<u8> {
        let mut bytes = Vec::new();
        for row in rows {
            bytes.extend_from_slice(&serde_json::to_vec(row).expect("serialize journal row"));
            bytes.push(b'\n');
        }
        bytes
    }

    #[cfg(target_os = "linux")]
    fn journal_row(timestamp: u64, category: &str, comm: Option<&str>, message: &str) -> Value {
        let mut row = serde_json::json!({
            "__REALTIME_TIMESTAMP": timestamp.to_string(),
            "MESSAGE": message,
            "QT_CATEGORY": category,
        });
        if let Some(comm) = comm {
            row["_COMM"] = Value::String(comm.to_owned());
        }
        row
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn journal_parser_extracts_comm_and_filters_kde_js_rows() {
        let rows = vec![
            journal_row(
                1_800_000_000_000_000,
                "js",
                Some("kwin_wayland"),
                "omnitiler:world:ready ev=ready",
            ),
            journal_row(
                1_800_000_000_000_001,
                "js",
                Some(".kwin_wayland-w"),
                "omnitiler:world:ready ev=wrapped",
            ),
            journal_row(
                1_800_000_000_000_002,
                "js",
                Some("kwin_x11"),
                "omnitiler:world:ready ev=omitted-x11",
            ),
            journal_row(
                1_800_000_000_000_003,
                "js",
                None,
                "omnitiler:world:ready ev=omitted-missing",
            ),
            journal_row(
                1_800_000_000_000_004,
                "js",
                Some("kwin_wayland"),
                "foreign ev=omitted-foreign",
            ),
            journal_row(
                1_800_000_000_000_005,
                "js",
                Some("kwin_wayland"),
                "loaded omnitiler-kwin ev=omitted-contains",
            ),
            journal_row(
                1_800_000_000_000_006,
                "kwin_scripting",
                Some(".kwin_wayland-w"),
                "omnitiler:world:ready ev=scripting",
            ),
            journal_row(
                1_800_000_000_000_007,
                "omnitiler.activeborder",
                Some("kwin_x11"),
                "omnitiler:paint op=paint",
            ),
            journal_row(
                1_800_000_000_000_008,
                "js",
                Some("kwin_wayland"),
                "omnitiler:bad\u{1}",
            ),
            journal_row(
                1_800_000_000_000_009,
                "",
                Some("kwin_wayland"),
                "omnitiler:world:ready ev=omitted-category",
            ),
            serde_json::json!({
                "__REALTIME_TIMESTAMP": 1_800_000_000_000_010u64,
                "MESSAGE": "omnitiler:paint op=numeric",
                "QT_CATEGORY": "omnitiler.activeborder",
                "_COMM": "kwin_x11",
            }),
        ];
        let mut bytes = journal_bytes(&rows);
        bytes.extend_from_slice(b"not json\n");
        bytes.extend_from_slice(b"{\"MESSAGE\":\"missing timestamp\"}\n");
        bytes.extend_from_slice(
            b"{\"__REALTIME_TIMESTAMP\":\"1\",\"QT_CATEGORY\":\"js\",\"_COMM\":\"kwin_wayland\"}\n",
        );
        let records = parse_journal_records(&bytes, DesktopKind::Kde);
        let kept: Vec<(&str, Option<&str>, Option<&str>)> = records
            .iter()
            .map(|record| {
                (
                    record.message.as_str(),
                    record.category.as_deref(),
                    record.comm.as_deref(),
                )
            })
            .collect();
        assert_eq!(
            kept,
            vec![
                (
                    "omnitiler:world:ready ev=ready",
                    Some("js"),
                    Some("kwin_wayland"),
                ),
                (
                    "omnitiler:world:ready ev=wrapped",
                    Some("js"),
                    Some(".kwin_wayland-w"),
                ),
                (
                    "omnitiler:world:ready ev=scripting",
                    Some("kwin_scripting"),
                    Some(".kwin_wayland-w"),
                ),
                (
                    "omnitiler:paint op=paint",
                    Some("omnitiler.activeborder"),
                    Some("kwin_x11"),
                ),
                (
                    "omnitiler:paint op=numeric",
                    Some("omnitiler.activeborder"),
                    Some("kwin_x11"),
                ),
            ]
        );
    }

    #[cfg(target_os = "linux")]
    fn gnome_journal_row(timestamp: u64, unit: Option<&str>, message: &str) -> Value {
        let mut row = serde_json::json!({
            "__REALTIME_TIMESTAMP": timestamp.to_string(),
            "MESSAGE": message,
        });
        if let Some(unit) = unit {
            row["_SYSTEMD_USER_UNIT"] = Value::String(unit.to_owned());
        }
        row
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn kde_journalctl_args_keep_wide_runner_cap_and_wayland_comms() {
        // The GNOME lane's exact-unit/marker args are covered by the
        // shared collector tests in `tiler-settings`.
        let kde_args = journalctl_args(DesktopKind::Kde);
        assert!(
            kde_args
                .windows(2)
                .any(|pair| pair[0] == "--lines" && pair[1] == JOURNAL_MAX_RUNNER_LINES)
        );
        for comm in [
            "_COMM=kwin_wayland",
            "_COMM=.kwin_wayland-w",
            "_COMM=kwin_x11",
        ] {
            assert!(kde_args.iter().any(|arg| arg == comm), "missing {comm}");
        }
        assert!(!kde_args.iter().any(|arg| arg.contains('*')));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn journal_parser_keeps_only_exact_gnome_units_and_marked_rows() {
        // Production order is newest first (`--grep` implies `--reverse`);
        // the parser returns chronological order like the KDE lane.
        let rows = vec![
            serde_json::json!({
                "__REALTIME_TIMESTAMP": "1800000000000006",
                "MESSAGE": "[omnitiler] fallback ev=systemd-unit",
                "_SYSTEMD_UNIT": "org.gnome.Shell@user.service",
            }),
            gnome_journal_row(
                1_800_000_000_000_005,
                None,
                "[omnitiler] ready ev=missing-unit",
            ),
            gnome_journal_row(
                1_800_000_000_000_004,
                Some("org.gnome.Shell@user.service"),
                "omnitiler without the exact marker ev=unmarked-user",
            ),
            gnome_journal_row(
                1_800_000_000_000_003,
                Some("org.gnome.Shell@wayland.service"),
                "unrelated shell noise ev=unmarked",
            ),
            gnome_journal_row(
                1_800_000_000_000_002,
                Some("org.gnome.Shell@x11.service"),
                "[omnitiler] ready ev=x11",
            ),
            gnome_journal_row(
                1_800_000_000_000_001,
                Some("org.gnome.Shell@user.service"),
                "[omnitiler] ready ev=user",
            ),
            gnome_journal_row(
                1_800_000_000_000_000,
                Some("org.gnome.Shell@wayland.service"),
                "[omnitiler] ready ev=wayland",
            ),
        ];
        let records = parse_journal_records(&journal_bytes(&rows), DesktopKind::Gnome);
        let kept: Vec<(&str, Option<&str>)> = records
            .iter()
            .map(|record| (record.message.as_str(), record.unit.as_deref()))
            .collect();
        assert_eq!(
            kept,
            vec![
                (
                    "[omnitiler] ready ev=wayland",
                    Some("org.gnome.Shell@wayland.service"),
                ),
                (
                    "[omnitiler] ready ev=user",
                    Some("org.gnome.Shell@user.service"),
                ),
                (
                    "[omnitiler] fallback ev=systemd-unit",
                    Some("org.gnome.Shell@user.service"),
                ),
            ]
        );
        assert!(records.iter().all(|record| record.comm.is_none()));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn gnome_journal_parser_keeps_newest_rows_in_chronological_order() {
        // Production order: `--grep` implies `--reverse`, so journalctl
        // emits newest first and its `--lines` cap already selected the
        // newest rows. Feed a small newest-first fixture just over the
        // record cap (plus rogue rows interleaved): retention must keep
        // the head (newest), never drain it like oldest-first KDE rows,
        // and the returned records are reversed to chronological order.
        let base = 1_800_000_000_000_000u64;
        let agent = |index: u64| {
            gnome_journal_row(
                base + index * 1_000_000,
                if index.is_multiple_of(2) {
                    Some("org.gnome.Shell@wayland.service")
                } else {
                    Some("org.gnome.Shell@user.service")
                },
                &format!("[omnitiler] event=marked idx={index}"),
            )
        };
        let total = JOURNAL_MAX_RECORDS as u64 + 2;
        let mut rows = Vec::with_capacity(total as usize + 2);
        // Newest first (descending index), one trailing rogue row that
        // the parser cap must not resurrect.
        for index in (0..total).rev() {
            rows.push(agent(index));
        }
        rows.push(gnome_journal_row(
            base,
            Some("org.gnome.Shell@wayland.service"),
            "unrelated shell row",
        ));
        rows.push(gnome_journal_row(
            base + 500_000,
            Some("org.gnome.Shell@x11.service"),
            "[omnitiler] event=marked idx=x11",
        ));
        let records = parse_journal_records(&journal_bytes(&rows), DesktopKind::Gnome);
        assert_eq!(records.len(), JOURNAL_MAX_RECORDS);
        // Head retention, reversed to chronological: the oldest admitted
        // marked row first, newest row last; the two oldest marked rows
        // fell off the newest-first tail before the reverse.
        assert_eq!(records[0].message, "[omnitiler] event=marked idx=2");
        assert_eq!(records[1].message, "[omnitiler] event=marked idx=3");
        assert_eq!(
            records[JOURNAL_MAX_RECORDS - 1].message,
            format!("[omnitiler] event=marked idx={}", total - 1)
        );
        assert!(
            records
                .iter()
                .all(|record| record.message.starts_with("[omnitiler] event=marked"))
        );
        assert!(
            records
                .windows(2)
                .all(|pair| { pair[0].timestamp_unix_seconds <= pair[1].timestamp_unix_seconds }),
            "records are chronological after the reverse"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn deadline_runner_returns_only_stdout() {
        let mut command = Command::new("sh");
        command.args(["-c", "printf normal-out; printf normal-err >&2"]);
        let output = output_with_deadline(&mut command, Duration::from_secs(2)).expect("output");
        assert_eq!(output, b"normal-out");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn deadline_runner_handles_large_stdout_and_stderr_without_deadlock() {
        let mut command = Command::new("sh");
        command.args([
            "-c",
            "head -c 131072 /dev/zero; head -c 131072 /dev/zero >&2",
        ]);
        let output = output_with_deadline(&mut command, Duration::from_secs(5)).expect("output");
        assert_eq!(output.len(), 131_072);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn deadline_runner_kills_and_reaps_a_child_that_overruns() {
        let temp = TestDir::new("timeout");
        let pid_path = temp.path().join("child.pid");
        // `exec` keeps the overrunning sleep on the recorded pid so the
        // killed child owns every pipe writer. The deadline leaves a
        // loaded CI runner time to start `sh` and write the pid file
        // before the kill.
        let mut command = Command::new("sh");
        command
            .args(["-c", "echo $$ > \"$1\"; exec sleep 30", "sh"])
            .arg(&pid_path);
        let started = std::time::Instant::now();
        let output = output_with_deadline(&mut command, Duration::from_secs(2));
        assert!(output.is_none(), "deadline did not cancel the child");
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "deadline took {:?}",
            started.elapsed()
        );
        let pid = std::fs::read_to_string(&pid_path).expect("child pid file");
        let pid = pid.trim();
        assert!(!pid.is_empty(), "empty child pid file");
        assert!(
            !Path::new(&format!("/proc/{pid}")).exists(),
            "timed-out child {pid} was not killed and reaped"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn gnome_parser_to_export_byte_cap_keeps_newest_records() {
        use std::io::Read as _;

        // End to end: newest-first journalctl rows through the parser and
        // the archive builder. The parser retains the newest
        // `JOURNAL_MAX_RECORDS`; the builder's byte cap then drops the
        // oldest of those, so the archived journal ends at the newest
        // record and never reaches back to the parser-retained floor.
        const BASE_SECS: i64 = 1_800_000_000;
        const TOTAL: u64 = JOURNAL_MAX_RECORDS as u64 + 40;
        let pad = "x".repeat(220);
        let mut rows = Vec::with_capacity(TOTAL as usize);
        for index in (0..TOTAL).rev() {
            rows.push(gnome_journal_row(
                ((BASE_SECS + (index / 3) as i64) as u64) * 1_000_000,
                if index.is_multiple_of(2) {
                    Some("org.gnome.Shell@wayland.service")
                } else {
                    Some("org.gnome.Shell@user.service")
                },
                &format!("[omnitiler] event=marked idx={index} token={pad}"),
            ));
        }
        let records = parse_journal_records(&journal_bytes(&rows), DesktopKind::Gnome);
        assert_eq!(records.len(), JOURNAL_MAX_RECORDS);
        let request = export::ExportRequest {
            exported_at: time::OffsetDateTime::from_unix_timestamp(BASE_SECS + 700)
                .expect("export time"),
            metadata: export::ExportMetadata {
                omnitiler_version: env!("CARGO_PKG_VERSION").to_owned(),
                git_commit: None,
                build_profile: build_profile(),
                platform: platform(DesktopKind::Gnome),
                os_version: "test-os".to_owned(),
                compositor: "GNOME Shell".to_owned(),
                displays: Vec::new(),
                daemon_reachable: false,
                active_log_level: None,
                redact_apps: false,
            },
            identity: export::ScrubIdentity::default(),
            log_dir: None,
            health_snapshot: None,
            settings_effective: None,
            world_state_summary: None,
            compositor_journal: Some(records),
            app_names: Vec::new(),
        };
        let built = export::build_archive(&request).expect("archive builds");
        let journal_file = built
            .files
            .iter()
            .find(|file| file.path == "logs/compositor-journal.txt")
            .expect("journal entry archived");
        assert!(
            journal_file.bytes <= export::JOURNAL_MAX_BYTES as u64,
            "byte cap engaged: {} bytes",
            journal_file.bytes
        );
        let mut archive =
            zip::ZipArchive::new(std::io::Cursor::new(built.bytes)).expect("archive reopens");
        let mut entry = archive
            .by_name("logs/compositor-journal.txt")
            .expect("journal entry readable");
        let mut text = String::new();
        entry.read_to_string(&mut text).expect("journal text");
        let indices: Vec<u64> = text
            .split_whitespace()
            .filter_map(|token| token.strip_prefix("idx="))
            .filter_map(|value| value.parse::<u64>().ok())
            .collect();
        assert!(!indices.is_empty(), "journal rows archived");
        assert!(
            indices.len() > 1_000,
            "cap drops only the surplus: {} rows",
            indices.len()
        );
        assert_eq!(
            *indices.last().expect("newest row"),
            TOTAL - 1,
            "newest record kept"
        );
        let parser_floor = TOTAL - JOURNAL_MAX_RECORDS as u64;
        assert!(
            !indices.contains(&parser_floor),
            "oldest parser-retained record {parser_floor} dropped by the byte cap"
        );
        assert!(
            *indices.first().expect("oldest archived row") > parser_floor,
            "archived rows start after the byte-cap cut"
        );
        assert!(
            indices.windows(2).all(|pair| pair[0] < pair[1]),
            "archived rows are chronological"
        );
    }
}
