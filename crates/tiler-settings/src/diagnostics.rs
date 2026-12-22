//! Local diagnostics archive builder shared by the settings UI and CLI.
//!
//! The builder is deliberately pure with respect to platform collection: the
//! caller supplies an already-resolved log directory, typed metadata, optional
//! JSON snapshots, and an optional allowlisted journal lane. This module owns
//! the archive schema, approved log selection, tail caps, privacy filtering,
//! scrubbing, hashing, compression, and atomic output.
//!
//! # Privacy boundary
//!
//! Every entry byte written to the archive passes through
//! [`tiler_log::scrub::Scrubber`], including generated `README.txt` and
//! `manifest.json`. Log rows are additionally fail-closed: only complete lines
//! matching the closed `tiler-log` schema (known timestamp shape, level,
//! component, event, field key, and percent escaping) are included. Each
//! decoded field value is scrubbed as one token before exact re-encoding, so
//! whitespace decoded from `%20` cannot leave a path or URL tail behind.
//! Unknown or unstructured content, including tagged title-like fields, is
//! omitted rather than passed through. A window title that a producer illegally places in an
//! allowlisted value cannot be inferred textually; emission-side field rules
//! remain the primary privacy boundary. Journal rows are reduced to a closed
//! structural field allowlist: prose, unknown fields, and title-like fields
//! are discarded before the line is scrubbed and re-encoded. Only exact KDE
//! categories, the exact Wayland KWin comms for literal
//! `omnitiler:`-prefixed `js` rows, and the exact GNOME unit plus OmniTiler
//! message markers pass section 3.3 rule 7 in the first place.
//!
//! Log inclusion is fixed: Linux reads `broker.log` (+`.1`), other platforms
//! read `daemon.log` (+`.1`); every platform reads `settings.log` and
//! `panic.log`. No caller-provided file name or archive path is accepted.
//! Optional `--redact-apps` aliases are discovered from recognized app fields
//! in approved logs, effective settings, world rows, and journal fields, plus
//! caller-supplied names, all under one cryptographically random per-export
//! salt.
//!
//! The compressed archive is capped at [`MAX_ARCHIVE_BYTES`] before any output
//! is written. [`write_archive`] writes a same-directory temporary file,
//! flushes it, and persists it with no-clobber semantics.

use std::collections::{BTreeSet, VecDeque};
use std::fmt;
use std::fmt::Write as _;
use std::fs::File;
use std::io::{Cursor, Read as _, Seek as _, SeekFrom, Write as _};
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use tiler_log::scrub::{AppAliases, PathCase, Scrubber};
use tiler_log::{Component, Event, FieldKey, LINE_CAP_BYTES};
use time::{OffsetDateTime, UtcOffset};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, DateTime, ZipWriter};

/// Schema version written to `manifest.json`.
pub const SCHEMA_VERSION: u32 = 1;

/// Hard compressed cap for one diagnostics archive.
pub const MAX_ARCHIVE_BYTES: u64 = 4 * 1024 * 1024;

/// Tail cap for the active primary stream.
pub const DAEMON_LOG_TAIL_BYTES: u64 = 1024 * 1024;

/// Tail cap for the previous rotated primary stream.
pub const DAEMON_ROTATED_LOG_TAIL_BYTES: u64 = 512 * 1024;

/// Tail cap for the settings stream.
pub const SETTINGS_LOG_TAIL_BYTES: u64 = 256 * 1024;

/// Tail cap for the panic lane.
pub const PANIC_LOG_TAIL_BYTES: u64 = 64 * 1024;

/// Upper bound for one scrubbed JSON snapshot after serialization.
pub const MAX_JSON_ENTRY_BYTES: usize = 384 * 1024;

/// Journal records retained, newest-biased.
pub const JOURNAL_MAX_LINES: usize = 2_000;

/// Journal age window relative to the export timestamp.
pub const JOURNAL_MAX_AGE_SECS: i64 = 15 * 60;

/// Journal output cap after line and age filtering.
pub const JOURNAL_MAX_BYTES: usize = 512 * 1024;

/// Maximum accepted journal message length before scrubbing.
pub const JOURNAL_MESSAGE_CAP_BYTES: usize = 4 * 1024;

const README_ENTRY: &str = "README.txt";
const MANIFEST_ENTRY: &str = "manifest.json";
const HEALTH_ENTRY: &str = "health-snapshot.json";
const SETTINGS_ENTRY: &str = "settings-effective.json";
const WORLD_ENTRY: &str = "world-state-summary.json";
const DAEMON_ENTRY: &str = "logs/daemon.log";
const DAEMON_ROTATED_ENTRY: &str = "logs/daemon.log.1";
const SETTINGS_LOG_ENTRY: &str = "logs/settings.log";
const JOURNAL_ENTRY: &str = "logs/compositor-journal.txt";
const PANIC_ENTRY: &str = "logs/panic.log";

const LEVEL_LABELS: [&str; 4] = ["ERROR", "WARN ", "INFO ", "DEBUG"];

pub mod cli;
pub mod collector;
mod journal;
mod world;

use journal::{contains_title_tag, sanitize_fields, sanitize_gnome_fields};

/// Host platform token used by `manifest.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Platform {
    #[serde(rename = "linux-kde")]
    LinuxKde,
    #[serde(rename = "linux-gnome")]
    LinuxGnome,
    #[serde(rename = "windows")]
    Windows,
    #[serde(rename = "macos")]
    Macos,
}

impl Platform {
    const fn is_linux(self) -> bool {
        matches!(self, Self::LinuxKde | Self::LinuxGnome)
    }
}

/// Build profile token used by `manifest.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum BuildProfile {
    Release,
    Debug,
}

/// Live daemon log level token when the caller has an honest source.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ActiveLogLevel {
    Info,
    Debug,
}

/// One display row. No serial numbers, EDID strings, or connector paths.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DisplayInfo {
    pub output_id: String,
    pub logical_w: u32,
    pub logical_h: u32,
    pub scale_pct: u32,
    pub refresh_hz: u32,
    pub primary: bool,
}

/// Caller-injected static export metadata.
#[derive(Debug, Clone, Serialize)]
pub struct ExportMetadata {
    pub omnitiler_version: String,
    /// Absent when the build did not inject a source revision.
    pub git_commit: Option<String>,
    pub build_profile: BuildProfile,
    pub platform: Platform,
    pub os_version: String,
    pub compositor: String,
    pub displays: Vec<DisplayInfo>,
    pub daemon_reachable: bool,
    /// Absent when no honest level source exists (do not invent `info`).
    pub active_log_level: Option<ActiveLogLevel>,
    pub redact_apps: bool,
}

/// Machine identity injected into one scrubber. The builder resolves no
/// environment or platform values itself.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScrubIdentity {
    pub home: Option<String>,
    pub hostname: Option<String>,
    pub username: Option<String>,
}

/// One journal record from the caller's strict user-journal query.
///
/// The writer applies the section 3.3 rule 7 allowlist and scrubs the result;
/// callers must not pass a full `journalctl` dump or arbitrary lines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JournalRecord {
    pub timestamp_unix_seconds: i64,
    /// KDE `QT_CATEGORY`.
    pub category: Option<String>,
    /// GNOME `_SYSTEMD_UNIT`.
    pub unit: Option<String>,
    /// Linux `_COMM`; required to disambiguate the shared KDE `js` stream.
    pub comm: Option<String>,
    pub message: String,
}

/// Everything needed to build one archive.
#[derive(Debug, Clone)]
pub struct ExportRequest {
    pub exported_at: OffsetDateTime,
    pub metadata: ExportMetadata,
    pub identity: ScrubIdentity,
    /// Resolved standard log directory. `None` omits all log capture. Missing
    /// or unreadable approved files are omitted; no other file names are read.
    pub log_dir: Option<PathBuf>,
    /// Typed health snapshot, or `None` when no real source exists.
    pub health_snapshot: Option<Value>,
    /// Typed effective settings snapshot, or `None` when no real source exists.
    pub settings_effective: Option<Value>,
    /// Sanitized v1 world summary. Unknown fields are dropped by the closed
    /// projection; invalid summaries and offline snapshots are omitted.
    pub world_state_summary: Option<Value>,
    /// Strictly selected KDE/GNOME user-journal records (Linux only).
    pub compositor_journal: Option<Vec<JournalRecord>>,
    /// Exact extra app names when the caller knows rule names the summary does
    /// not expose.
    pub app_names: Vec<String>,
}

/// One file summarized in `manifest.json` (and [`ExportReport`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ArchivedFile {
    pub path: String,
    pub bytes: u64,
    pub sha256: String,
}

/// In-memory archive plus the metadata of every included file.
///
/// `preview_manifest` and `preview_settings` retain only the two text
/// views the settings UI shows before saving (spec section 4.1); the
/// manifest string is already built for the zip, and the scrubbed
/// settings payload is re-derived from that one entry rather than
/// keeping a second full copy of every source entry beside the zip.
#[derive(Debug, Clone)]
pub struct BuiltArchive {
    pub bytes: Vec<u8>,
    pub files: Vec<ArchivedFile>,
    pub preview_manifest: String,
    pub preview_settings: Option<String>,
}

/// Result of a successful atomic write.
#[derive(Debug)]
pub struct ExportReport {
    pub path: PathBuf,
    pub bytes: u64,
    pub sha256: String,
    pub files: Vec<ArchivedFile>,
}

/// Local export failures. No partial archive is left by [`write_archive`].
#[derive(Debug)]
pub enum ExportError {
    InvalidMetadata(&'static str),
    Json(serde_json::Error),
    Io(std::io::Error),
    Random(getrandom::Error),
    Zip(zip::result::ZipError),
    EntryTooLarge {
        name: &'static str,
        bytes: usize,
        cap: usize,
    },
    ArchiveTooLarge {
        bytes: u64,
        cap: u64,
    },
    ScrubbedJsonInvalid(&'static str),
    InvalidDestination(PathBuf),
    DestinationExists(PathBuf),
}

impl fmt::Display for ExportError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidMetadata(field) => write!(formatter, "invalid metadata field `{field}`"),
            Self::Json(error) => write!(formatter, "JSON serialization failed: {error}"),
            Self::Io(error) => write!(formatter, "I/O failed: {error}"),
            Self::Random(error) => write!(formatter, "secure salt generation failed: {error}"),
            Self::Zip(error) => write!(formatter, "ZIP archive failed: {error}"),
            Self::EntryTooLarge { name, bytes, cap } => {
                write!(formatter, "entry `{name}` is {bytes} bytes, cap is {cap}")
            }
            Self::ArchiveTooLarge { bytes, cap } => {
                write!(formatter, "archive is {bytes} bytes, hard cap is {cap}")
            }
            Self::ScrubbedJsonInvalid(name) => {
                write!(formatter, "scrubbing produced invalid JSON for `{name}`")
            }
            Self::InvalidDestination(path) => {
                write!(
                    formatter,
                    "invalid diagnostics destination `{}`",
                    path.display()
                )
            }
            Self::DestinationExists(path) => {
                write!(
                    formatter,
                    "diagnostics archive already exists at `{}`",
                    path.display()
                )
            }
        }
    }
}

impl std::error::Error for ExportError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Json(error) => Some(error),
            Self::Io(error) => Some(error),
            Self::Zip(error) => Some(error),
            _ => None,
        }
    }
}

impl From<std::io::Error> for ExportError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<serde_json::Error> for ExportError {
    fn from(error: serde_json::Error) -> Self {
        Self::Json(error)
    }
}

impl From<zip::result::ZipError> for ExportError {
    fn from(error: zip::result::ZipError) -> Self {
        Self::Zip(error)
    }
}

/// Canonical UTC timestamped archive name from the spec.
#[must_use]
pub fn archive_file_name(exported_at: OffsetDateTime) -> String {
    let exported_at = exported_at.to_offset(UtcOffset::UTC);
    format!(
        "omnitiler-diagnostics-{:04}{:02}{:02}-{:02}{:02}{:02}.zip",
        exported_at.year(),
        u8::from(exported_at.month()),
        exported_at.day(),
        exported_at.hour(),
        exported_at.minute(),
        exported_at.second()
    )
}

/// Builds and caps one archive entirely in memory.
pub fn build_archive(request: &ExportRequest) -> Result<BuiltArchive, ExportError> {
    validate_metadata(&request.metadata)?;
    let scrubber = Scrubber::new(
        request.identity.home.as_deref(),
        PathCase::host_default(),
        request.identity.hostname.as_deref(),
        request.identity.username.as_deref(),
    );
    let pending_logs = collect_pending_logs(request.log_dir.as_deref(), request.metadata.platform);
    let world = selected_world(request);
    let redactor = if request.metadata.redact_apps {
        let mut names = BTreeSet::new();
        for pending in &pending_logs {
            for line in &pending.lines {
                collect_log_app_names(line, &mut names);
            }
        }
        if let Some(world) = &world {
            collect_named_app_strings(world, &mut names);
        }
        if let Some(settings) = present_json(request.settings_effective.as_ref()) {
            collect_named_app_strings(settings, &mut names);
        }
        if let Some(records) = request.compositor_journal.as_ref() {
            for record in records {
                collect_journal_app_names(&record.message, &mut names);
            }
        }
        for name in &request.app_names {
            if !name.is_empty() {
                names.insert(name.clone());
            }
        }
        if names.is_empty() {
            None
        } else {
            Some(AppRedactor::new(names, &export_salt()?))
        }
    } else {
        None
    };

    let mut data = Vec::new();
    if let Some(value) = present_json(request.health_snapshot.as_ref()) {
        data.push(ProcessedEntry::new(
            HEALTH_ENTRY,
            json_payload(HEALTH_ENTRY, value, &scrubber, redactor.as_ref())?,
        ));
    }
    if let Some(value) = present_json(request.settings_effective.as_ref()) {
        data.push(ProcessedEntry::new(
            SETTINGS_ENTRY,
            json_payload(SETTINGS_ENTRY, value, &scrubber, redactor.as_ref())?,
        ));
    }
    if let Some(value) = &world {
        data.push(ProcessedEntry::new(
            WORLD_ENTRY,
            json_payload(WORLD_ENTRY, value, &scrubber, redactor.as_ref())?,
        ));
    }

    let mut log_summaries = Vec::new();
    for pending in pending_logs {
        let mut lines = Vec::with_capacity(pending.lines.len());
        let mut omitted = pending.omitted_lines;
        for line in &pending.lines {
            match scrub_log_line(line, &scrubber, redactor.as_ref()) {
                Some(line) => lines.push(line),
                None => omitted = omitted.saturating_add(1),
            }
        }
        let (bytes, cap_dropped) = join_lines_capped(lines, pending.spec.tail_cap as usize);
        omitted = omitted.saturating_add(cap_dropped);
        let included = !bytes.is_empty();
        if included {
            data.push(ProcessedEntry::new(pending.spec.entry, bytes));
        }
        log_summaries.push(LogSummary {
            entry: pending.spec.entry,
            source: pending.spec.source,
            raw_present: pending.raw_present,
            included,
            bytes: data
                .iter()
                .find(|entry| entry.name == pending.spec.entry)
                .map_or(0, |entry| entry.bytes.len()),
            omitted,
            tail_truncated: pending.tail_truncated,
        });
    }

    let journal = process_journal(request, &scrubber, redactor.as_ref());
    if let Some(bytes) = journal.entry {
        data.push(ProcessedEntry::new(JOURNAL_ENTRY, bytes));
    }

    data.sort_by_key(|entry| data_order(entry.name));
    let readme = build_readme(
        request,
        &data,
        &log_summaries,
        &journal.summary,
        world.is_some(),
    );
    let readme = scrubber.scrub(&readme).into_bytes();
    let mut files = Vec::with_capacity(data.len() + 2);
    files.push(archived_file(README_ENTRY, &readme));
    files.extend(
        data.iter()
            .map(|entry| archived_file(entry.name, &entry.bytes)),
    );

    let manifest = build_manifest(request, &files)?;
    let manifest = scrubber.scrub(&manifest);
    if manifest.len() > MAX_JSON_ENTRY_BYTES {
        return Err(ExportError::EntryTooLarge {
            name: MANIFEST_ENTRY,
            bytes: manifest.len(),
            cap: MAX_JSON_ENTRY_BYTES,
        });
    }
    serde_json::from_str::<Value>(&manifest)
        .map_err(|_| ExportError::ScrubbedJsonInvalid(MANIFEST_ENTRY))?;
    files.insert(1, archived_file(MANIFEST_ENTRY, manifest.as_bytes()));

    // The manifest text backs both the zip entry and the caller's
    // preview view; clone it once here instead of retaining every
    // processed entry beside the compressed bytes.
    let preview_manifest = manifest.clone();
    let preview_settings = data
        .iter()
        .find(|entry| entry.name == SETTINGS_ENTRY)
        .map(|entry| String::from_utf8_lossy(&entry.bytes).into_owned());
    let mut entries = Vec::with_capacity(data.len() + 2);
    entries.push(ProcessedEntry::new(README_ENTRY, readme));
    entries.push(ProcessedEntry::new(MANIFEST_ENTRY, manifest.into_bytes()));
    entries.extend(data);

    let bytes = zip_entries(&entries)?;
    Ok(BuiltArchive {
        bytes,
        files,
        preview_manifest,
        preview_settings,
    })
}

/// Builds and persists one archive atomically without overwriting an existing
/// path.
pub fn write_archive(
    request: &ExportRequest,
    destination: &Path,
) -> Result<ExportReport, ExportError> {
    let built = build_archive(request)?;
    write_built_archive(&built, destination)
}

/// Persists an already-built archive atomically with no-clobber semantics,
/// so bytes the caller previewed are the bytes saved.
pub fn write_built_archive(
    built: &BuiltArchive,
    destination: &Path,
) -> Result<ExportReport, ExportError> {
    if destination.file_name().is_none() {
        return Err(ExportError::InvalidDestination(destination.to_path_buf()));
    }
    match std::fs::symlink_metadata(destination) {
        Ok(_) => return Err(ExportError::DestinationExists(destination.to_path_buf())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(ExportError::Io(error)),
    }

    let parent = destination
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut temporary = tempfile::Builder::new()
        .prefix(".omnitiler-diagnostics-")
        .suffix(".zip.tmp")
        .tempfile_in(parent)?;
    temporary.write_all(&built.bytes)?;
    temporary.flush()?;
    temporary.as_file().sync_all()?;
    match temporary.persist_noclobber(destination) {
        Ok(file) => {
            let _ = file.sync_all();
        }
        Err(error) => {
            return if error.error.kind() == std::io::ErrorKind::AlreadyExists {
                Err(ExportError::DestinationExists(destination.to_path_buf()))
            } else {
                Err(ExportError::Io(error.error))
            };
        }
    }

    Ok(ExportReport {
        path: destination.to_path_buf(),
        bytes: built.bytes.len() as u64,
        sha256: sha256_hex(&built.bytes),
        files: built.files.clone(),
    })
}

#[derive(Debug, Clone, Copy)]
struct LogSpec {
    entry: &'static str,
    source: &'static str,
    tail_cap: u64,
}

#[derive(Debug)]
struct RawTail {
    bytes: Vec<u8>,
    omitted_lines: u64,
    truncated: bool,
}

#[derive(Debug)]
struct PendingLog {
    spec: LogSpec,
    lines: Vec<String>,
    omitted_lines: u64,
    tail_truncated: bool,
    raw_present: bool,
}

#[derive(Debug)]
struct LogSummary {
    entry: &'static str,
    source: &'static str,
    raw_present: bool,
    included: bool,
    bytes: usize,
    omitted: u64,
    tail_truncated: bool,
}

#[derive(Debug, Default)]
struct JournalSummary {
    included_lines: u64,
    omitted: u64,
}

#[derive(Debug)]
struct JournalResult {
    entry: Option<Vec<u8>>,
    summary: JournalSummary,
}

#[derive(Debug)]
struct ProcessedEntry {
    name: &'static str,
    bytes: Vec<u8>,
}

impl ProcessedEntry {
    fn new(name: &'static str, bytes: Vec<u8>) -> Self {
        Self { name, bytes }
    }
}

fn validate_metadata(metadata: &ExportMetadata) -> Result<(), ExportError> {
    for (value, field) in [
        (&metadata.omnitiler_version, "omnitiler_version"),
        (&metadata.os_version, "os_version"),
        (&metadata.compositor, "compositor"),
    ] {
        if value.is_empty() || value.chars().any(char::is_control) {
            return Err(ExportError::InvalidMetadata(field));
        }
    }
    if metadata
        .git_commit
        .as_deref()
        .is_some_and(|value| value.chars().any(char::is_control))
    {
        return Err(ExportError::InvalidMetadata("git_commit"));
    }
    for display in &metadata.displays {
        if display.output_id.is_empty() || display.output_id.chars().any(char::is_control) {
            return Err(ExportError::InvalidMetadata("displays.output_id"));
        }
    }
    Ok(())
}

fn selected_world(request: &ExportRequest) -> Option<Value> {
    if !request.metadata.daemon_reachable {
        return None;
    }
    world::project_world_summary(request.world_state_summary.as_ref()?)
}

fn present_json(value: Option<&Value>) -> Option<&Value> {
    value.filter(|value| !value.is_null())
}

fn log_specs(platform: Platform) -> [LogSpec; 4] {
    let (primary, rotated) = if platform == Platform::LinuxKde || platform == Platform::LinuxGnome {
        ("broker.log", "broker.log.1")
    } else {
        ("daemon.log", "daemon.log.1")
    };
    [
        LogSpec {
            entry: DAEMON_ENTRY,
            source: primary,
            tail_cap: DAEMON_LOG_TAIL_BYTES,
        },
        LogSpec {
            entry: DAEMON_ROTATED_ENTRY,
            source: rotated,
            tail_cap: DAEMON_ROTATED_LOG_TAIL_BYTES,
        },
        LogSpec {
            entry: SETTINGS_LOG_ENTRY,
            source: "settings.log",
            tail_cap: SETTINGS_LOG_TAIL_BYTES,
        },
        LogSpec {
            entry: PANIC_ENTRY,
            source: "panic.log",
            tail_cap: PANIC_LOG_TAIL_BYTES,
        },
    ]
}

fn collect_pending_logs(log_dir: Option<&Path>, platform: Platform) -> Vec<PendingLog> {
    let Some(log_dir) = log_dir else {
        return Vec::new();
    };
    log_specs(platform)
        .into_iter()
        .map(|spec| {
            let raw = read_log_tail(log_dir, spec.source, spec.tail_cap);
            let raw_present = raw.is_some();
            let (lines, omitted_lines, tail_truncated) = match raw {
                Some(raw) => {
                    let (lines, omitted) = valid_log_lines(&raw.bytes);
                    (
                        lines,
                        raw.omitted_lines.saturating_add(omitted),
                        raw.truncated,
                    )
                }
                None => (Vec::new(), 0, false),
            };
            PendingLog {
                spec,
                lines,
                omitted_lines,
                tail_truncated,
                raw_present,
            }
        })
        .collect()
}

fn read_log_tail(log_dir: &Path, source: &str, cap: u64) -> Option<RawTail> {
    let path = log_dir.join(source);
    let metadata = std::fs::symlink_metadata(&path).ok()?;
    if !metadata.file_type().is_file() {
        return None;
    }
    let mut file = File::open(&path).ok()?;
    let length = file.metadata().ok()?.len();
    let start = length.saturating_sub(cap);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut bytes = Vec::with_capacity((length - start).min(cap) as usize);
    file.take(cap).read_to_end(&mut bytes).ok()?;

    let mut omitted_lines: u64 = 0;
    if start > 0 {
        match bytes.iter().position(|byte| *byte == b'\n') {
            Some(position) => {
                bytes.drain(..=position);
                omitted_lines = omitted_lines.saturating_add(1);
            }
            None => {
                return Some(RawTail {
                    bytes: Vec::new(),
                    omitted_lines: 1,
                    truncated: true,
                });
            }
        }
    }
    if !bytes.is_empty() && bytes.last() != Some(&b'\n') {
        if let Some(position) = bytes.iter().rposition(|byte| *byte == b'\n') {
            bytes.truncate(position + 1);
        } else {
            bytes.clear();
        }
        omitted_lines = omitted_lines.saturating_add(1);
    }
    Some(RawTail {
        bytes,
        omitted_lines,
        truncated: start > 0,
    })
}

fn valid_log_lines(bytes: &[u8]) -> (Vec<String>, u64) {
    let mut lines = Vec::new();
    let mut omitted: u64 = 0;
    for chunk in bytes.split_inclusive(|byte| *byte == b'\n') {
        let Some(line) = chunk.strip_suffix(b"\n") else {
            omitted = omitted.saturating_add(1);
            continue;
        };
        match std::str::from_utf8(line) {
            Ok(line) if validate_log_line(line) => lines.push(line.to_owned()),
            _ => omitted = omitted.saturating_add(1),
        }
    }
    (lines, omitted)
}

fn scrub_log_line(
    line: &str,
    scrubber: &Scrubber,
    redactor: Option<&AppRedactor>,
) -> Option<String> {
    let mut parts = line.splitn(5, " | ");
    let (Some(timestamp), Some(level), Some(component), Some(event), Some(payload)) = (
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
    ) else {
        return None;
    };
    let mut fields = Vec::new();
    if !payload.is_empty() {
        for field in payload.split(' ') {
            let (key, value) = field.split_once('=')?;
            let decoded = decode_log_value(value)?;
            let decoded = match redactor {
                Some(redactor) if matches!(key, "app" | "bundle" | "executable") => {
                    redactor.alias_for(&decoded).unwrap_or(decoded.as_str())
                }
                _ => decoded.as_str(),
            };
            let scrubbed = scrubber.scrub_value(decoded);
            fields.push(format!("{key}={}", encode_log_value(&scrubbed)));
        }
    }
    let mut rebuilt = format!("{timestamp} | {level} | {component} | {event} | ");
    rebuilt.push_str(&fields.join(" "));
    let rebuilt = scrubber.scrub(&rebuilt);
    validate_log_line(&rebuilt).then(|| format!("{rebuilt}\n"))
}

/// Encode one already-decoded value with `tiler-log`'s exact uppercase
/// `%HH` grammar. Scrubbing runs on readable decoded text first, as one field
/// value, so custom home paths with spaces or UTF-8 are matched before
/// re-encoding.
fn encode_log_value(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.as_bytes() {
        if (0x21..=0x7e).contains(byte) && !matches!(byte, b'%' | b'|' | b'=') {
            encoded.push(char::from(*byte));
        } else {
            let _ = write!(encoded, "%{byte:02X}");
        }
    }
    encoded
}

fn validate_log_line(line: &str) -> bool {
    if !line.is_ascii() || line.len() >= LINE_CAP_BYTES {
        return false;
    }
    let mut parts = line.splitn(5, " | ");
    let (Some(timestamp), Some(level), Some(component), Some(event), Some(payload)) = (
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
    ) else {
        return false;
    };
    if !valid_log_timestamp(timestamp)
        || !LEVEL_LABELS.contains(&level)
        || !Component::ALL
            .iter()
            .any(|candidate| candidate.as_str() == component)
        || !Event::ALL
            .iter()
            .any(|candidate| candidate.as_str() == event)
    {
        return false;
    }
    if payload.is_empty() {
        return true;
    }
    payload.split(' ').all(|field| {
        let Some((key, value)) = field.split_once('=') else {
            return false;
        };
        FieldKey::ALL
            .iter()
            .any(|candidate| candidate.as_str() == key)
            && valid_escaped_value(value)
    })
}

fn valid_log_timestamp(timestamp: &str) -> bool {
    let bytes = timestamp.as_bytes();
    if bytes.len() != 24
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || bytes[10] != b'T'
        || bytes[13] != b':'
        || bytes[16] != b':'
        || bytes[19] != b'.'
        || bytes[23] != b'Z'
    {
        return false;
    }
    let digits =
        |range: std::ops::Range<usize>| bytes[range].iter().all(|byte| byte.is_ascii_digit());
    if !digits(0..4)
        || !digits(5..7)
        || !digits(8..10)
        || !digits(11..13)
        || !digits(14..16)
        || !digits(17..19)
        || !digits(20..23)
    {
        return false;
    }
    let number = |start: usize, end: usize| {
        bytes[start..end]
            .iter()
            .fold(0u32, |value, byte| value * 10 + u32::from(byte - b'0'))
    };
    let month = number(5, 7);
    let day = number(8, 10);
    let hour = number(11, 13);
    let minute = number(14, 16);
    let second = number(17, 19);
    (1..=12).contains(&month)
        && (1..=31).contains(&day)
        && hour <= 23
        && minute <= 59
        && second <= 59
}

fn valid_escaped_value(value: &str) -> bool {
    let bytes = value.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        let byte = bytes[index];
        if byte == b'%' {
            if index + 2 >= bytes.len()
                || !bytes[index + 1].is_ascii_hexdigit()
                || !bytes[index + 2].is_ascii_hexdigit()
                || bytes[index + 1].is_ascii_lowercase()
                || bytes[index + 2].is_ascii_lowercase()
            {
                return false;
            }
            index += 3;
            continue;
        }
        if !(0x21..=0x7e).contains(&byte) || matches!(byte, b'%' | b'|' | b'=') {
            return false;
        }
        index += 1;
    }
    true
}

fn log_fields(line: &str) -> Vec<(&str, &str)> {
    let Some(payload) = line.splitn(5, " | ").nth(4) else {
        return Vec::new();
    };
    if payload.is_empty() {
        return Vec::new();
    }
    payload
        .split(' ')
        .filter_map(|field| field.split_once('='))
        .collect()
}

fn collect_log_app_names(line: &str, names: &mut BTreeSet<String>) {
    for (key, value) in log_fields(line) {
        if !matches!(key, "app" | "bundle" | "executable") {
            continue;
        }
        if let Some(decoded) = decode_log_value(value)
            && !decoded.is_empty()
        {
            names.insert(decoded);
        }
    }
}

const APP_NAME_KEYS: [&str; 10] = [
    "app",
    "app_class",
    "app_class_or_hash",
    "app_id",
    "application",
    "bundle",
    "bundle_id",
    "class",
    "executable",
    "match",
];

fn collect_named_app_strings(value: &Value, names: &mut BTreeSet<String>) {
    match value {
        Value::Object(object) => {
            for (key, child) in object {
                if APP_NAME_KEYS.contains(&key.as_str())
                    && let Some(name) = child.as_str()
                    && !name.is_empty()
                {
                    names.insert(name.to_owned());
                }
                collect_named_app_strings(child, names);
            }
        }
        Value::Array(items) => {
            for child in items {
                collect_named_app_strings(child, names);
            }
        }
        _ => {}
    }
}

fn collect_journal_app_names(message: &str, names: &mut BTreeSet<String>) {
    for token in message.split_ascii_whitespace() {
        let Some((key, value)) = token.split_once('=') else {
            continue;
        };
        if matches!(key, "app" | "bundle" | "executable" | "class")
            && !value.is_empty()
            && value.is_ascii()
            && let Some(decoded) = decode_log_value(value)
        {
            names.insert(decoded);
        }
    }
}

fn decode_log_value(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let high = *bytes.get(index + 1)?;
            let low = *bytes.get(index + 2)?;
            let high = char::from(high).to_digit(16)?;
            let low = char::from(low).to_digit(16)?;
            decoded.push((high * 16 + low) as u8);
            index += 3;
        } else {
            decoded.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(decoded).ok()
}

struct AppRedactor {
    aliases: AppAliases,
}

impl AppRedactor {
    fn new(names: BTreeSet<String>, salt: &[u8; 32]) -> Self {
        let names: Vec<String> = names.into_iter().collect();
        let aliases = AppAliases::new(salt, &names);
        Self { aliases }
    }

    fn alias_for(&self, name: &str) -> Option<&str> {
        self.aliases.alias_for(name)
    }

    /// Rewrites only values directly under a recognized app-name key; every
    /// other string, including schema tokens and opaque ids, is left alone.
    fn redact_named_keys(&self, value: &mut Value) {
        match value {
            Value::Object(object) => {
                for (key, child) in object.iter_mut() {
                    if APP_NAME_KEYS.contains(&key.as_str())
                        && let Value::String(name) = child
                    {
                        if let Some(alias) = self.alias_for(name) {
                            *name = alias.to_owned();
                        }
                        continue;
                    }
                    self.redact_named_keys(child);
                }
            }
            Value::Array(items) => {
                for item in items {
                    self.redact_named_keys(item);
                }
            }
            _ => {}
        }
    }

    /// Rewrites only `windows[*].app_class_or_hash` in the projected world
    /// summary, whose other strings are schema tokens and opaque ids.
    fn redact_world_windows(&self, value: &mut Value) {
        let Some(windows) = value.get_mut("windows").and_then(Value::as_array_mut) else {
            return;
        };
        for window in windows {
            if let Value::Object(object) = window
                && let Some(Value::String(name)) = object.get_mut("app_class_or_hash")
                && let Some(alias) = self.alias_for(name)
            {
                *name = alias.to_owned();
            }
        }
    }
}

fn export_salt() -> Result<[u8; 32], ExportError> {
    let mut salt = [0u8; 32];
    getrandom::fill(&mut salt).map_err(ExportError::Random)?;
    Ok(salt)
}

fn json_payload(
    name: &'static str,
    value: &Value,
    scrubber: &Scrubber,
    redactor: Option<&AppRedactor>,
) -> Result<Vec<u8>, ExportError> {
    let mut value = value.clone();
    if let Some(redactor) = redactor {
        if name == WORLD_ENTRY {
            redactor.redact_world_windows(&mut value);
        } else {
            redactor.redact_named_keys(&mut value);
        }
    }
    let serialized = serde_json::to_string_pretty(&value)?;
    let scrubbed = scrubber.scrub(&serialized);
    if scrubbed.len() > MAX_JSON_ENTRY_BYTES {
        return Err(ExportError::EntryTooLarge {
            name,
            bytes: scrubbed.len(),
            cap: MAX_JSON_ENTRY_BYTES,
        });
    }
    serde_json::from_str::<Value>(&scrubbed).map_err(|_| ExportError::ScrubbedJsonInvalid(name))?;
    Ok(scrubbed.into_bytes())
}

fn process_journal(
    request: &ExportRequest,
    scrubber: &Scrubber,
    redactor: Option<&AppRedactor>,
) -> JournalResult {
    let Some(records) = request.compositor_journal.as_ref() else {
        return JournalResult {
            entry: None,
            summary: JournalSummary::default(),
        };
    };
    if !request.metadata.platform.is_linux() {
        return JournalResult {
            entry: None,
            summary: JournalSummary::default(),
        };
    }

    let now = request.exported_at.unix_timestamp();
    let cutoff = now.saturating_sub(JOURNAL_MAX_AGE_SECS);
    let mut summary = JournalSummary::default();
    let mut ordered: Vec<&JournalRecord> = records.iter().collect();
    ordered.sort_by_key(|record| record.timestamp_unix_seconds);
    let mut lines = VecDeque::new();
    for record in ordered {
        if record.timestamp_unix_seconds < cutoff || record.timestamp_unix_seconds > now {
            summary.omitted = summary.omitted.saturating_add(1);
            continue;
        }
        let selector = match request.metadata.platform {
            Platform::LinuxKde => record.category.as_deref().filter(|category| {
                category.len() <= 96
                    && *category != "omnitiler."
                    && category.bytes().all(|byte| {
                        byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-')
                    })
                    && tiler_log::scrub::kde_journal_record_allowed(
                        category,
                        record.comm.as_deref().unwrap_or_default(),
                        &record.message,
                    )
            }),
            Platform::LinuxGnome => record.unit.as_deref().filter(|unit| {
                tiler_log::scrub::gnome_journal_record_allowed(unit, &record.message)
            }),
            _ => None,
        };
        let Some(selector) = selector else {
            summary.omitted = summary.omitted.saturating_add(1);
            continue;
        };
        if record.message.len() > JOURNAL_MESSAGE_CAP_BYTES
            || record.message.chars().any(char::is_control)
            || contains_title_tag(record.message.as_str())
        {
            summary.omitted = summary.omitted.saturating_add(1);
            continue;
        }
        let Ok(timestamp) = OffsetDateTime::from_unix_timestamp(record.timestamp_unix_seconds)
        else {
            summary.omitted = summary.omitted.saturating_add(1);
            continue;
        };
        let fields = if request.metadata.platform == Platform::LinuxGnome {
            sanitize_gnome_fields(record.message.as_str(), scrubber, redactor)
        } else {
            sanitize_fields(record.message.as_str(), scrubber, redactor)
        };
        let Some(fields) = fields else {
            summary.omitted = summary.omitted.saturating_add(1);
            continue;
        };
        // The GNOME lane keeps the `[omnitiler]` marker in the exported
        // line so archived rows stay grep-filterable exactly like the
        // producer rows in the journal.
        let line = if request.metadata.platform == Platform::LinuxGnome {
            format!(
                "{} | [omnitiler] {selector} | {fields}\n",
                format_utc_timestamp(timestamp),
            )
        } else {
            format!(
                "{} | {selector} | {fields}\n",
                format_utc_timestamp(timestamp),
            )
        };
        let line = scrubber.scrub(&line);
        if line.len() > JOURNAL_MESSAGE_CAP_BYTES + 128
            || line
                .chars()
                .any(|character| character.is_control() && character != '\n')
        {
            summary.omitted = summary.omitted.saturating_add(1);
            continue;
        }
        lines.push_back(line);
        while lines.len() > JOURNAL_MAX_LINES {
            lines.pop_front();
            summary.omitted = summary.omitted.saturating_add(1);
        }
    }

    let mut total: usize = lines.iter().map(String::len).sum();
    while total > JOURNAL_MAX_BYTES {
        let Some(front) = lines.pop_front() else {
            break;
        };
        total = total.saturating_sub(front.len());
        summary.omitted = summary.omitted.saturating_add(1);
    }
    if lines.is_empty() {
        return JournalResult {
            entry: None,
            summary,
        };
    }
    summary.included_lines = lines.len() as u64;
    let mut bytes = Vec::with_capacity(total);
    for line in lines {
        bytes.extend_from_slice(line.as_bytes());
    }
    JournalResult {
        entry: Some(bytes),
        summary,
    }
}

fn join_lines_capped(lines: Vec<String>, cap: usize) -> (Vec<u8>, u64) {
    let mut start = lines.len();
    let mut total = 0usize;
    while start > 0 {
        let length = lines[start - 1].len();
        if total.saturating_add(length) > cap {
            break;
        }
        total += length;
        start -= 1;
    }
    let dropped = start as u64;
    let mut bytes = Vec::with_capacity(total);
    for line in &lines[start..] {
        bytes.extend_from_slice(line.as_bytes());
    }
    (bytes, dropped)
}

fn data_order(name: &str) -> usize {
    match name {
        HEALTH_ENTRY => 0,
        SETTINGS_ENTRY => 1,
        WORLD_ENTRY => 2,
        DAEMON_ENTRY => 3,
        DAEMON_ROTATED_ENTRY => 4,
        SETTINGS_LOG_ENTRY => 5,
        JOURNAL_ENTRY => 6,
        PANIC_ENTRY => 7,
        _ => usize::MAX,
    }
}

fn build_readme(
    request: &ExportRequest,
    data: &[ProcessedEntry],
    logs: &[LogSummary],
    journal: &JournalSummary,
    world_included: bool,
) -> String {
    let mut readme = String::new();
    readme.push_str("OmniTiler diagnostics export\n");
    readme.push_str("============================\n\n");
    let _ = writeln!(
        readme,
        "Exported at (UTC): {}",
        format_utc_timestamp(request.exported_at)
    );
    let _ = writeln!(
        readme,
        "Platform: {}",
        platform_token(request.metadata.platform)
    );
    let _ = writeln!(
        readme,
        "OmniTiler version: {}",
        request.metadata.omnitiler_version
    );
    if let Some(commit) = &request.metadata.git_commit {
        let _ = writeln!(readme, "Source revision: {commit}");
    }
    let _ = writeln!(readme, "OS: {}", request.metadata.os_version);
    let _ = writeln!(readme, "Compositor: {}", request.metadata.compositor);

    readme.push_str("\nIncluded files:\n");
    if data.is_empty() {
        readme.push_str("  (only README.txt and manifest.json)\n");
    } else {
        for entry in data {
            let _ = writeln!(readme, "  {} ({} bytes)", entry.name, entry.bytes.len());
        }
    }
    readme.push_str("  manifest.json (not self-listed; it records every other file)\n");

    readme.push_str("\nUnavailable sources:\n");
    if present_json(request.health_snapshot.as_ref()).is_none() {
        readme.push_str("  health-snapshot.json: no live health source\n");
    }
    if present_json(request.settings_effective.as_ref()).is_none() {
        readme.push_str("  settings-effective.json: no settings source\n");
    }
    if !world_included {
        readme.push_str("  world-state-summary.json: daemon unavailable or no summary\n");
    }

    let journal_included = request.metadata.platform.is_linux() && journal.included_lines > 0;
    if request.log_dir.is_some() || journal_included {
        readme.push_str("\nLog capture:\n");
        if request.log_dir.is_some() {
            for log in logs {
                if log.included {
                    let _ = writeln!(
                        readme,
                        "  {}: {} bytes from {} ({} rows omitted{})",
                        log.entry,
                        log.bytes,
                        log.source,
                        log.omitted,
                        if log.tail_truncated {
                            ", tail-capped"
                        } else {
                            ""
                        }
                    );
                } else if log.raw_present {
                    let _ = writeln!(
                        readme,
                        "  {}: no schema-valid rows ({} rows omitted)",
                        log.entry, log.omitted
                    );
                } else {
                    let _ = writeln!(readme, "  {}: not present", log.entry);
                }
            }
        }
        if request.metadata.platform.is_linux() {
            let _ = writeln!(
                readme,
                "  {}: {} allowlisted rows ({} records rejected)",
                JOURNAL_ENTRY, journal.included_lines, journal.omitted
            );
        }
    }

    readme.push_str("\nPrivacy and redaction:\n");
    readme.push_str(
        "Window titles, clipboard contents, and typed keys are not collected. The scrubber redacts URLs, home paths, runtime UID paths, Windows SIDs, user@host pairs, and recognized hostname fields in journal/syslog headers.\n",
    );
    readme.push_str(
        "Only log rows matching OmniTiler's closed structured-log schema are included; unrecognized rows were omitted.\n",
    );
    readme.push_str(
        "Journal content is restricted to allowlisted OmniTiler categories or units; only closed structural fields are retained, prose and title-like fields are dropped, and the result is scrubbed.\n",
    );
    if request.metadata.redact_apps {
        readme.push_str(
            "Application names are replaced with per-export `app-<6hex>` correlation tokens.\n",
        );
    }

    readme.push_str("\nAttach this .zip file to a GitHub issue for the OmniTiler project.\n");
    readme.push_str("No network request or upload is made by this exporter.\n");
    readme
}

fn build_manifest(request: &ExportRequest, files: &[ArchivedFile]) -> Result<String, ExportError> {
    #[derive(Serialize)]
    struct Manifest<'a> {
        schema_version: u32,
        exported_at_utc: String,
        omnitiler_version: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        git_commit: Option<&'a str>,
        build_profile: BuildProfile,
        platform: Platform,
        os_version: &'a str,
        compositor: &'a str,
        displays: &'a [DisplayInfo],
        daemon_reachable: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        active_log_level: Option<ActiveLogLevel>,
        redact_apps: bool,
        files: &'a [ArchivedFile],
    }

    let manifest = Manifest {
        schema_version: SCHEMA_VERSION,
        exported_at_utc: format_utc_timestamp(request.exported_at),
        omnitiler_version: &request.metadata.omnitiler_version,
        git_commit: request.metadata.git_commit.as_deref(),
        build_profile: request.metadata.build_profile,
        platform: request.metadata.platform,
        os_version: &request.metadata.os_version,
        compositor: &request.metadata.compositor,
        displays: &request.metadata.displays,
        daemon_reachable: request.metadata.daemon_reachable,
        active_log_level: request.metadata.active_log_level,
        redact_apps: request.metadata.redact_apps,
        files,
    };
    serde_json::to_string_pretty(&manifest).map_err(ExportError::Json)
}

fn platform_token(platform: Platform) -> &'static str {
    match platform {
        Platform::LinuxKde => "linux-kde",
        Platform::LinuxGnome => "linux-gnome",
        Platform::Windows => "windows",
        Platform::Macos => "macos",
    }
}

fn format_utc_timestamp(time: OffsetDateTime) -> String {
    let time = time.to_offset(UtcOffset::UTC);
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
        time.year(),
        u8::from(time.month()),
        time.day(),
        time.hour(),
        time.minute(),
        time.second(),
        time.millisecond()
    )
}

fn archived_file(name: &str, bytes: &[u8]) -> ArchivedFile {
    ArchivedFile {
        path: name.to_owned(),
        bytes: bytes.len() as u64,
        sha256: sha256_hex(bytes),
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut output = String::with_capacity(64);
    for byte in digest {
        output.push(char::from(HEX[usize::from(byte >> 4)]));
        output.push(char::from(HEX[usize::from(byte & 0x0f)]));
    }
    output
}

fn zip_entries(entries: &[ProcessedEntry]) -> Result<Vec<u8>, ExportError> {
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .last_modified_time(DateTime::default())
        .unix_permissions(0o600);
    for entry in entries {
        writer.start_file(entry.name, options)?;
        writer.write_all(&entry.bytes)?;
    }
    let bytes = writer.finish()?.into_inner();
    if bytes.len() as u64 > MAX_ARCHIVE_BYTES {
        return Err(ExportError::ArchiveTooLarge {
            bytes: bytes.len() as u64,
            cap: MAX_ARCHIVE_BYTES,
        });
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests;
