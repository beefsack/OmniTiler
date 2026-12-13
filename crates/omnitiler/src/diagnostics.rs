#![forbid(unsafe_code)]
//! `omnitiler diagnostics` platform collector.
//!
//! The archive builder lives in `tiler-settings`; this module only resolves the
//! destination, gathers bounded local inputs, and prints the saved archive
//! summary. Collection never writes settings, never calls the daemon's
//! mutating control methods, and never opens a non-Unix session bus.

use std::env;
use std::path::{Path, PathBuf};
#[cfg(target_os = "linux")]
use std::process::Command;
use std::time::Duration;

use serde_json::Value;
#[cfg(target_os = "linux")]
use tiler_broker::host::{Host, HostReason, resolve_auto};
use tiler_settings::diagnostics::{
    self as export, BuildProfile, ExportMetadata, ExportRequest, JournalRecord, Platform,
    ScrubIdentity,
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
#[cfg(target_os = "linux")]
const OS_RELEASE_MAX_CHARS: usize = 200;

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

struct Options {
    out: Option<PathBuf>,
    redact_apps: bool,
    no_journal: bool,
}

impl Options {
    fn parse(args: &[String]) -> Result<Self, String> {
        let mut out = None;
        let mut redact_apps = false;
        let mut no_journal = false;
        let mut arguments = args.iter();
        while let Some(argument) = arguments.next() {
            match argument.as_str() {
                "--out" if out.is_none() => {
                    let Some(value) = arguments.next() else {
                        return Err("--out requires a path".to_owned());
                    };
                    if value.is_empty() {
                        return Err("--out requires a non-empty path".to_owned());
                    }
                    out = Some(PathBuf::from(value));
                }
                "--out" => return Err("--out may appear only once".to_owned()),
                "--redact-apps" if !redact_apps => redact_apps = true,
                "--redact-apps" => return Err("--redact-apps may appear only once".to_owned()),
                "--no-journal" if !no_journal => no_journal = true,
                "--no-journal" => return Err("--no-journal may appear only once".to_owned()),
                _ => {
                    return Err(format!(
                        "diagnostics accepts only --out <path>, --redact-apps, and --no-journal (got {argument})"
                    ));
                }
            }
        }
        Ok(Self {
            out,
            redact_apps,
            no_journal,
        })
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
    println!("Saved diagnostics to {}", report.path.display());
    println!("Archive size: {} bytes", report.bytes);
    println!("Archive SHA-256: {}", report.sha256);
    println!("Included files ({}):", report.files.len());
    for file in &report.files {
        println!(
            "  {} ({} bytes, sha256 {})",
            file.path, file.bytes, file.sha256
        );
    }
    Ok(())
}

fn destination(out: Option<&Path>, archive_name: &str) -> Result<PathBuf, String> {
    match out {
        Some(path) => {
            let is_dir = path.is_dir();
            if has_trailing_separator(path) && !is_dir {
                return Err(format!(
                    "--out path `{}` ends with a directory separator but is not an existing directory",
                    path.display()
                ));
            }
            if is_dir {
                Ok(path.join(archive_name))
            } else {
                Ok(path.to_path_buf())
            }
        }
        None => {
            let current = env::current_dir()
                .map_err(|error| format!("cannot resolve current directory: {error}"))?;
            Ok(current.join(archive_name))
        }
    }
}

/// Detects an explicit directory separator without lossily decoding the path.
/// Windows treats both `/` and `\` as separators; Unix treats only `/`.
fn has_trailing_separator(path: &Path) -> bool {
    path.as_os_str()
        .as_encoded_bytes()
        .last()
        .is_some_and(|byte| *byte == b'/' || (cfg!(windows) && *byte == b'\\'))
}

fn platform(kind: DesktopKind) -> Platform {
    match kind {
        DesktopKind::Kde => Platform::LinuxKde,
        DesktopKind::Gnome => Platform::LinuxGnome,
        DesktopKind::Windows => Platform::Windows,
        DesktopKind::Macos => Platform::Macos,
    }
}

fn build_profile() -> BuildProfile {
    if cfg!(debug_assertions) {
        BuildProfile::Debug
    } else {
        BuildProfile::Release
    }
}

fn compositor(desktop: DetectedDesktop) -> String {
    if !desktop.confirmed {
        return match desktop.kind {
            DesktopKind::Kde => "unknown (selected host: kde)".to_owned(),
            DesktopKind::Gnome => "unknown (selected host: gnome)".to_owned(),
            DesktopKind::Windows | DesktopKind::Macos => "unknown".to_owned(),
        };
    }
    let name = match desktop.kind {
        DesktopKind::Kde => "KWin",
        DesktopKind::Gnome => "GNOME Shell",
        DesktopKind::Windows => "DWM",
        DesktopKind::Macos => "WindowServer",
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

#[cfg(target_os = "linux")]
fn os_version() -> String {
    std::fs::read_to_string("/etc/os-release")
        .ok()
        .and_then(|text| parse_os_release(&text))
        .unwrap_or_else(kernel_version)
}

#[cfg(not(target_os = "linux"))]
fn os_version() -> String {
    "unknown".to_owned()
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

fn scrub_identity() -> ScrubIdentity {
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

fn log_dir() -> Option<PathBuf> {
    tiler_log::default_log_dir().ok()
}

struct WorldSummary {
    reachable: bool,
    summary: Option<Value>,
}

fn fetch_world_summary() -> WorldSummary {
    let Some(address) = local_session_bus_address() else {
        return WorldSummary {
            reachable: false,
            summary: None,
        };
    };
    let connection = zbus::blocking::connection::Builder::address(address.as_str())
        .and_then(|builder| builder.method_timeout(DBUS_METHOD_TIMEOUT).build());
    let Ok(connection) = connection else {
        return WorldSummary {
            reachable: false,
            summary: None,
        };
    };
    let proxy = zbus::blocking::Proxy::new(
        &connection,
        PLANNER_SERVICE,
        PLANNER_OBJECT,
        PLANNER_INTERFACE,
    );
    let Ok(proxy) = proxy else {
        return WorldSummary {
            reachable: false,
            summary: None,
        };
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
        Ok(None) => WorldSummary {
            reachable: false,
            summary: None,
        },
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
fn collect_journal(kind: DesktopKind) -> Option<Vec<JournalRecord>> {
    if !matches!(kind, DesktopKind::Kde | DesktopKind::Gnome) {
        return None;
    }
    let mut command = Command::new("journalctl");
    command.args([
        "--user",
        "--quiet",
        "--no-pager",
        "--output=json",
        JOURNAL_FIELDS,
        "--lines",
        JOURNAL_MAX_RUNNER_LINES,
    ]);
    command.args(JOURNAL_LOOKBACK_ARGS);
    match kind {
        DesktopKind::Kde => {
            // KWin owns the native-effect and script diagnostics. Shared `js`
            // rows are admitted only from the Wayland comms: `kwin_wayland`
            // and `.kwin_wayland-w`, the comm journald records for Nix's
            // wrapped KWin. `kwin_x11` stays for the native categories. The
            // `omnitiler.*` category prefix has no journalctl match
            // expression, so the process filter bounds ingestion and the
            // exact category allowlist plus 2,000-record cap are applied after
            // parsing.
            command.args([
                "_COMM=kwin_wayland",
                "_COMM=.kwin_wayland-w",
                "_COMM=kwin_x11",
            ]);
        }
        DesktopKind::Gnome => {
            command.args(["--unit", tiler_log::scrub::GNOME_SHELL_UNIT]);
        }
        DesktopKind::Windows | DesktopKind::Macos => return None,
    }
    let stdout = output_with_deadline(&mut command, JOURNALCTL_TIMEOUT)?;
    Some(parse_journal_records(&stdout, kind))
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
    if records.len() > JOURNAL_MAX_RECORDS {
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

        fn path(&self) -> &Path {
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
    #[test]
    fn journal_parser_keeps_only_the_exact_gnome_unit() {
        let rows = vec![
            serde_json::json!({
                "__REALTIME_TIMESTAMP": "1800000000000000",
                "MESSAGE": "[omnitiler] ready",
                "_SYSTEMD_USER_UNIT": "org.gnome.Shell@wayland.service",
            }),
            serde_json::json!({
                "__REALTIME_TIMESTAMP": "1800000000000000",
                "MESSAGE": "[omnitiler] x11",
                "_SYSTEMD_USER_UNIT": "org.gnome.Shell@x11.service",
            }),
        ];
        let records = parse_journal_records(&journal_bytes(&rows), DesktopKind::Gnome);
        assert_eq!(records.len(), 1);
        assert_eq!(
            records[0].unit.as_deref(),
            Some("org.gnome.Shell@wayland.service")
        );
        assert_eq!(records[0].comm, None);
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
}
