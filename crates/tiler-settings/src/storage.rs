//! Atomic, single-writer persistence for the portable settings document.
//!
//! The settings file is owned by one writer at a time; this module deliberately
//! has no cross-process lock. Saves take the [`RevisionToken`] observed at
//! load time, refuse a structurally unreadable/unknown envelope or a stale
//! token (leaving the file byte-for-byte unchanged), increment the persisted
//! revision, and replace the file with a unique same-directory temporary
//! followed by an atomic rename. Concurrent application writers are outside
//! the contract; the expected revision only guards stale drafts.
//!
//! Saves are type-separated. [`save_ordinary`] writes clean catalog leaves
//! from an [`OrdinarySettingsDraft`](crate::schema_v2::OrdinarySettingsDraft)
//! and splices the persisted `shortcuts` value back verbatim — internal
//! whitespace, unknown keys, refused leaf content, and absence all survive,
//! so staged shortcut edits cannot leak through an ordinary save. Ordinary
//! saves are also the repair path for documents that parsed with ordinary
//! leaf refusals. [`save_shortcuts`] is the shortcut-only lane: it rewrites
//! only the revision and the typed shortcut section, splicing every other
//! persisted section back verbatim so ordinary leaves are never rewritten
//! without ordinary-save authority.
//!
//! Saves refuse to emit a document larger than the same [`MAX_SETTINGS_BYTES`]
//! load bound, so this module never writes a file it would refuse to read.
//!
//! Backup & Reset acts on a sound v2 document (even one with leaf refusals)
//! or on a structurally corrupt file whose envelope cannot be interpreted. A
//! valid reset publishes `current_revision + 1` so pre-reset tokens cannot
//! match again; a corrupt reset publishes revision 1. In both cases the
//! classified bytes are written and synced as a private temporary first, then
//! committed without clobbering to a sibling named
//! `settings.json.reset.<unix-seconds>[.<n>].bak` (valid) or
//! `settings.json.corrupt.<unix-seconds>[.<n>].bak` (corrupt); the Unix backup
//! directory is synced before the destructive replacement. The committed
//! backup path is returned in [`LoadedSettings::backup_path`]. Oversized,
//! unknown-version, and unreadable files are never backed up or overwritten.

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::shortcuts::HostPlatform;

use crate::schema_v2::{
    DocumentError, OrdinarySettingsDraft, PortableSettingsV2, RawEnvelope, RevisionToken,
    SettingsRefusal, ShortcutSettings, document_bytes, document_bytes_replacing_ordinary,
    document_bytes_replacing_shortcuts, document_bytes_with_new_shortcuts, envelope_revision,
    parse_document, parse_envelope, validate_shortcut_settings,
};

/// Bound applied before parsing. A legitimate document is tiny; refusing an
/// oversized file avoids unbounded allocation on corrupt or hostile input.
pub const MAX_SETTINGS_BYTES: u64 = 1024 * 1024;

/// Where a loaded result came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsSource {
    /// No file existed; the supplied default document was returned.
    Missing,
    /// The existing file parsed (possibly with leaf refusals).
    Existing,
}

/// Result of reading the portable settings document.
///
/// `refusals` are leaf-local. They are presented to the user as validation
/// feedback and do not by themselves block an ordinary save.
#[derive(Debug, Clone, PartialEq)]
pub struct LoadedSettings {
    pub settings: PortableSettingsV2,
    /// Opaque token for the persisted revision this load observed
    /// (`json_v2(0)` for [`SettingsSource::Missing`]); pass it as the
    /// expected token to a save lane.
    pub token: RevisionToken,
    pub source: SettingsSource,
    pub refusals: Vec<SettingsRefusal>,
    /// Committed sibling backup path when this result came from Backup &
    /// Reset; `None` for ordinary loads.
    pub backup_path: Option<PathBuf>,
}

impl LoadedSettings {
    /// True when at least one document leaf was refused.
    #[must_use]
    pub fn has_refusals(&self) -> bool {
        !self.refusals.is_empty()
    }
}

/// Document-level load failure. Leaf-level problems are [`SettingsRefusal`]s
/// on a successful [`LoadedSettings`], not errors.
#[derive(Debug)]
pub enum SettingsLoadError {
    Io { path: PathBuf, source: io::Error },
    TooLarge { path: PathBuf, limit: u64 },
    Corrupt { path: PathBuf, reason: String },
    UnknownVersion { path: PathBuf, version: u64 },
}

impl std::fmt::Display for SettingsLoadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io { path, source } => {
                write!(f, "could not read settings {}: {source}", path.display())
            }
            Self::TooLarge { path, limit } => write!(
                f,
                "settings {} exceed the {limit}-byte safety limit",
                path.display()
            ),
            Self::Corrupt { path, reason } => {
                write!(f, "settings {} are corrupt: {reason}", path.display())
            }
            Self::UnknownVersion { path, version } => write!(
                f,
                "settings {} use unsupported schema version {version}",
                path.display()
            ),
        }
    }
}

impl std::error::Error for SettingsLoadError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::TooLarge { .. } | Self::Corrupt { .. } | Self::UnknownVersion { .. } => None,
        }
    }
}

/// Ordinary save or Backup & Reset failure.
#[derive(Debug)]
pub enum SettingsStoreError {
    /// The in-memory draft did not validate; nothing was read or written.
    InvalidDraft { refusals: Vec<SettingsRefusal> },
    /// The encoded draft would exceed [`MAX_SETTINGS_BYTES`]; nothing was
    /// written.
    DocumentTooLarge {
        path: PathBuf,
        size: u64,
        limit: u64,
    },
    /// The existing document cannot be safely saved over.
    Load(SettingsLoadError),
    /// The expected token did not match the persisted revision; nothing was
    /// written and the file is unchanged.
    StaleRevision {
        expected: RevisionToken,
        actual: RevisionToken,
    },
    /// Backup & Reset was asked to act on a missing document.
    NothingToReset { path: PathBuf },
    /// File or directory I/O failed.
    Io { path: PathBuf, source: io::Error },
    /// Copying the corrupt original to a sibling backup failed.
    Backup { path: PathBuf, source: io::Error },
    /// The persisted revision cannot be incremented.
    RevisionExhausted,
    /// Encoding the new document failed (internal invariant, not user data).
    Serialize(String),
}

impl std::fmt::Display for SettingsStoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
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
            Self::DocumentTooLarge { path, size, limit } => write!(
                f,
                "encoded settings {} would be {size} bytes, above the {limit}-byte safety limit",
                path.display()
            ),
            Self::Load(error) => error.fmt(f),
            Self::StaleRevision { .. } => {
                f.write_str("settings changed after this draft was loaded; reload before saving")
            }
            Self::NothingToReset { path } => write!(
                f,
                "settings {} do not exist; nothing to back up and reset",
                path.display()
            ),
            Self::Io { path, source } => {
                write!(f, "could not write settings {}: {source}", path.display())
            }
            Self::Backup { path, source } => write!(
                f,
                "could not create settings backup {}: {source}",
                path.display()
            ),
            Self::RevisionExhausted => f.write_str("settings revision is exhausted"),
            Self::Serialize(error) => write!(f, "could not encode settings: {error}"),
        }
    }
}

impl std::error::Error for SettingsStoreError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::InvalidDraft { .. }
            | Self::DocumentTooLarge { .. }
            | Self::StaleRevision { .. }
            | Self::NothingToReset { .. }
            | Self::RevisionExhausted
            | Self::Serialize(_) => None,
            Self::Load(error) => Some(error),
            Self::Io { source, .. } | Self::Backup { source, .. } => Some(source),
        }
    }
}

/// Load with the schema defaults (shortcut primary role seeds as Control).
///
/// Missing files return the defaults with revision 0; they are not created
/// until the first save.
pub fn load(path: &Path) -> Result<LoadedSettings, SettingsLoadError> {
    load_with_defaults(path, &PortableSettingsV2::default())
}

/// Load with caller-supplied host shortcut defaults. Catalog leaves always use
/// the shared catalog defaults, including when absent or refused; `defaults`
/// only seeds the shortcut section. Host backends should use [`load_for_host`]
/// so fresh macOS settings seed Control while Linux/Windows seed their fixed
/// Super role.
pub fn load_with_defaults(
    path: &Path,
    defaults: &PortableSettingsV2,
) -> Result<LoadedSettings, SettingsLoadError> {
    // Typed load: one bounded read, one semantic parse, no raw retention.
    let Some(bytes) = read_existing(path)? else {
        return Ok(LoadedSettings {
            settings: host_seed(defaults),
            token: RevisionToken::json_v2(0),
            source: SettingsSource::Missing,
            refusals: Vec::new(),
            backup_path: None,
        });
    };
    let parsed = parse_document(&bytes, defaults).map_err(|error| match error {
        DocumentError::Corrupt(reason) => SettingsLoadError::Corrupt {
            path: path.to_path_buf(),
            reason,
        },
        DocumentError::UnknownVersion(version) => SettingsLoadError::UnknownVersion {
            path: path.to_path_buf(),
            version,
        },
    })?;
    Ok(LoadedSettings {
        settings: parsed.settings,
        token: RevisionToken::json_v2(parsed.revision),
        source: SettingsSource::Existing,
        refusals: parsed.refusals,
        backup_path: None,
    })
}

/// Load with platform-aware shortcut defaults for missing sections.
pub fn load_for_host(path: &Path, host: HostPlatform) -> Result<LoadedSettings, SettingsLoadError> {
    load_with_defaults(path, &PortableSettingsV2::platform_default(host))
}

/// Checked numeric projection of a JSON v2 token for the JSON-backed host
/// adapter only.
///
/// A JSON-backed host receives only the opaque [`RevisionToken`] from a save
/// lane, but its control-plane notification carries a numeric revision
/// (`NotifySettingsChanged { revision }`). This storage-owned projection
/// hands that number to the adapter immediately after a save — no file
/// reread and no payload on the generic trait — while generic code keeps
/// treating the token as opaque (equality only). Returns `None` for
/// tokens minted by other backends (KDE/GNOME digests), which have no
/// numeric revision to notify with.
#[must_use]
pub fn json_revision(token: &RevisionToken) -> Option<u64> {
    token.json_revision()
}

fn require_expected(
    expected: &RevisionToken,
    actual_revision: u64,
) -> Result<(), SettingsStoreError> {
    let actual = RevisionToken::json_v2(actual_revision);
    if expected == &actual {
        Ok(())
    } else {
        Err(SettingsStoreError::StaleRevision {
            expected: expected.clone(),
            actual,
        })
    }
}

fn corrupt_load_error(path: &Path, reason: String) -> SettingsStoreError {
    SettingsStoreError::Load(SettingsLoadError::Corrupt {
        path: path.to_path_buf(),
        reason,
    })
}

fn envelope_store_error(path: &Path, error: DocumentError) -> SettingsStoreError {
    match error {
        DocumentError::Corrupt(reason) => corrupt_load_error(path, reason),
        DocumentError::UnknownVersion(version) => {
            SettingsStoreError::Load(SettingsLoadError::UnknownVersion {
                path: path.to_path_buf(),
                version,
            })
        }
    }
}

/// Classify already-read bytes exactly as typed load does — one shared
/// `Value` envelope validation (`envelope_revision`) — then recover the
/// borrowed raw fragments from the validated text for byte preservation.
/// Correctness of classification outranks parse count here: the raw
/// scanner alone accepts documents `Value` refuses (out-of-range numbers,
/// lone surrogates, over-deep nesting) and cannot represent escaped keys
/// as borrowed `&str`s, so it must never classify on its own. No typed
/// leaf state is built and the validated tree is dropped.
fn envelope_for_bytes<'a>(
    path: &Path,
    bytes: &'a [u8],
) -> Result<RawEnvelope<'a>, SettingsStoreError> {
    let revision = envelope_revision(bytes).map_err(|error| envelope_store_error(path, error))?;
    // Validated above, so the text is UTF-8 and the borrowed parse can only
    // fail on a raw-scanner limitation; map defensively to corrupt rather
    // than ever classify differently from load.
    let text = std::str::from_utf8(bytes)
        .map_err(|_| corrupt_load_error(path, "settings file is not valid UTF-8".to_owned()))?;
    let envelope = parse_envelope(text).map_err(|error| envelope_store_error(path, error))?;
    debug_assert_eq!(envelope.revision, revision);
    Ok(envelope)
}

/// Ordinary save lane: validate `draft`, require `expected` to match the
/// persisted revision, increment it, and atomically replace the document.
/// Returns the newly persisted token.
///
/// The persisted `shortcuts` value is spliced back verbatim — including
/// internal whitespace, unknown keys, refused leaf content, and absence — so
/// staged shortcut edits never leak through this lane. A sound v2 file with
/// ordinary leaf refusals is saveable: the draft's validated values (defaults
/// for previously refused ordinary leaves) become the clean replacement,
/// while shortcut refusals remain in the preserved raw value. Missing files
/// start at revision 1 with no `shortcuts` section. Structurally corrupt,
/// oversized, or unknown-version files, and stale tokens, refuse the save
/// and remain byte-for-byte unchanged.
pub fn save_ordinary(
    path: &Path,
    expected: &RevisionToken,
    draft: &OrdinarySettingsDraft,
) -> Result<RevisionToken, SettingsStoreError> {
    let refusals = draft.validate();
    if !refusals.is_empty() {
        return Err(SettingsStoreError::InvalidDraft { refusals });
    }
    let Some(bytes) = read_existing(path).map_err(SettingsStoreError::Load)? else {
        require_expected(expected, 0)?;
        let encoded = document_bytes_replacing_ordinary(draft, 1, None)
            .map_err(|error| SettingsStoreError::Serialize(error.to_string()))?;
        write_document_bytes(path, &encoded)?;
        return Ok(RevisionToken::json_v2(1));
    };
    let envelope = envelope_for_bytes(path, &bytes)?;
    require_expected(expected, envelope.revision)?;
    let revision = envelope
        .revision
        .checked_add(1)
        .ok_or(SettingsStoreError::RevisionExhausted)?;
    let encoded = document_bytes_replacing_ordinary(draft, revision, Some(&envelope))
        .map_err(|error| SettingsStoreError::Serialize(error.to_string()))?;
    write_document_bytes(path, &encoded)?;
    Ok(RevisionToken::json_v2(revision))
}

/// Shortcut-only save lane: validate `shortcuts`, require `expected` to match
/// the persisted revision, increment it, and atomically replace the document
/// with only the revision and the typed shortcut section changed. Returns
/// the newly persisted token.
///
/// Every other persisted top-level section is spliced back verbatim, so
/// ordinary leaves — including refused ones awaiting ordinary-save repair —
/// are never rewritten here. A missing file starts at revision 1 with
/// catalog-default ordinary leaves. Structurally corrupt, oversized, or
/// unknown-version files, and stale tokens, refuse the save and remain
/// byte-for-byte unchanged.
pub fn save_shortcuts(
    path: &Path,
    expected: &RevisionToken,
    shortcuts: &ShortcutSettings,
) -> Result<RevisionToken, SettingsStoreError> {
    let refusals = validate_shortcut_settings(shortcuts);
    if !refusals.is_empty() {
        return Err(SettingsStoreError::InvalidDraft { refusals });
    }
    // One bounded read + one borrowed envelope parse, consumed by both the
    // stale check and the mixed encoding; no typed parse, no re-parse.
    let Some(bytes) = read_existing(path).map_err(SettingsStoreError::Load)? else {
        require_expected(expected, 0)?;
        let encoded =
            document_bytes_with_new_shortcuts(&OrdinarySettingsDraft::default(), 1, shortcuts)
                .map_err(|error| SettingsStoreError::Serialize(error.to_string()))?;
        write_document_bytes(path, &encoded)?;
        return Ok(RevisionToken::json_v2(1));
    };
    let envelope = envelope_for_bytes(path, &bytes)?;
    require_expected(expected, envelope.revision)?;
    let revision = envelope
        .revision
        .checked_add(1)
        .ok_or(SettingsStoreError::RevisionExhausted)?;
    let encoded = document_bytes_replacing_shortcuts(&envelope, revision, shortcuts)
        .map_err(|error| SettingsStoreError::Serialize(error.to_string()))?;
    write_document_bytes(path, &encoded)?;
    Ok(RevisionToken::json_v2(revision))
}

/// Backup & Reset with schema defaults.
pub fn backup_and_reset(path: &Path) -> Result<LoadedSettings, SettingsStoreError> {
    backup_and_reset_with(path, &PortableSettingsV2::default())
}

/// Backup & Reset with platform-aware shortcut defaults.
pub fn backup_and_reset_for_host(
    path: &Path,
    host: HostPlatform,
) -> Result<LoadedSettings, SettingsStoreError> {
    backup_and_reset_with(path, &PortableSettingsV2::platform_default(host))
}

/// Back up the existing document byte-for-byte, then write `replacement`.
/// Returns the committed backup path in [`LoadedSettings::backup_path`].
///
/// A sound v2 document (including one with leaf refusals) is backed up to
/// `settings.json.reset.<unix-seconds>[.<n>].bak` and replaced at
/// `current_revision + 1`, so tokens minted before the reset can never match
/// again. A structurally corrupt document keeps the prior behavior: backed
/// up to `settings.json.corrupt.<unix-seconds>[.<n>].bak` and replaced at
/// revision 1. The source is read once under [`MAX_SETTINGS_BYTES`]; those
/// exact classified bytes become the backup, so the backup cannot capture a
/// later file and never performs an unbounded copy. A missing document
/// returns [`SettingsStoreError::NothingToReset`]. Oversized,
/// unknown-version, and unreadable files are preserved exactly: the version
/// cannot be classified safely, so they return a load error without a backup
/// or replacement.
pub fn backup_and_reset_with(
    path: &Path,
    replacement: &PortableSettingsV2,
) -> Result<LoadedSettings, SettingsStoreError> {
    let refusals = replacement.validate();
    if !refusals.is_empty() {
        return Err(SettingsStoreError::InvalidDraft { refusals });
    }
    let Some(bytes) = read_existing(path).map_err(SettingsStoreError::Load)? else {
        return Err(SettingsStoreError::NothingToReset {
            path: path.to_path_buf(),
        });
    };
    // Classification is the shared `Value` envelope validation (identical
    // to typed load, including UTF-8 and unknown-version handling); only
    // the revision is taken from it, no raw parse is needed for reset.
    let sound_revision = match envelope_revision(&bytes) {
        Ok(revision) => Some(revision),
        Err(DocumentError::Corrupt(_)) => None,
        Err(DocumentError::UnknownVersion(version)) => {
            return Err(SettingsStoreError::Load(
                SettingsLoadError::UnknownVersion {
                    path: path.to_path_buf(),
                    version,
                },
            ));
        }
    };
    match sound_revision {
        Some(current_revision) => {
            let revision = current_revision
                .checked_add(1)
                .ok_or(SettingsStoreError::RevisionExhausted)?;
            let backup_path = backup_original(path, &bytes, BackupKind::Reset)?;
            write_document(path, replacement, revision)?;
            Ok(LoadedSettings {
                settings: replacement.clone(),
                token: RevisionToken::json_v2(revision),
                source: SettingsSource::Existing,
                refusals: Vec::new(),
                backup_path: Some(backup_path),
            })
        }
        None => {
            #[cfg(test)]
            test_seam::after_corrupt_classification(path);

            let backup_path = backup_original(path, &bytes, BackupKind::Corrupt)?;
            write_document(path, replacement, 1)?;
            Ok(LoadedSettings {
                settings: replacement.clone(),
                token: RevisionToken::json_v2(1),
                source: SettingsSource::Existing,
                refusals: Vec::new(),
                backup_path: Some(backup_path),
            })
        }
    }
}

// ---------------------------------------------------------------------------
// Reading
// ---------------------------------------------------------------------------

fn host_seed(defaults: &PortableSettingsV2) -> PortableSettingsV2 {
    PortableSettingsV2::from_parts(OrdinarySettingsDraft::default(), defaults.shortcuts.clone())
}

fn read_existing(path: &Path) -> Result<Option<Vec<u8>>, SettingsLoadError> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(source) if source.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(source) => {
            return Err(SettingsLoadError::Io {
                path: path.to_path_buf(),
                source,
            });
        }
    };
    let metadata = file.metadata().map_err(|source| SettingsLoadError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    if metadata.len() > MAX_SETTINGS_BYTES {
        return Err(SettingsLoadError::TooLarge {
            path: path.to_path_buf(),
            limit: MAX_SETTINGS_BYTES,
        });
    }
    let capacity = usize::try_from(metadata.len())
        .unwrap_or(usize::MAX)
        .saturating_add(1)
        .min(usize::try_from(MAX_SETTINGS_BYTES).unwrap_or(usize::MAX));
    let mut bytes = Vec::with_capacity(capacity);
    let mut reader = file.take(MAX_SETTINGS_BYTES + 1);
    reader
        .read_to_end(&mut bytes)
        .map_err(|source| SettingsLoadError::Io {
            path: path.to_path_buf(),
            source,
        })?;
    if bytes.len() as u64 > MAX_SETTINGS_BYTES {
        return Err(SettingsLoadError::TooLarge {
            path: path.to_path_buf(),
            limit: MAX_SETTINGS_BYTES,
        });
    }
    Ok(Some(bytes))
}

// ---------------------------------------------------------------------------
// Writing
// ---------------------------------------------------------------------------

fn write_document(
    path: &Path,
    settings: &PortableSettingsV2,
    revision: u64,
) -> Result<(), SettingsStoreError> {
    let bytes = document_bytes(settings, revision)
        .map_err(|error| SettingsStoreError::Serialize(error.to_string()))?;
    write_document_bytes(path, &bytes)
}

fn write_document_bytes(path: &Path, bytes: &[u8]) -> Result<(), SettingsStoreError> {
    let size = bytes.len() as u64;
    if size > MAX_SETTINGS_BYTES {
        return Err(SettingsStoreError::DocumentTooLarge {
            path: path.to_path_buf(),
            size,
            limit: MAX_SETTINGS_BYTES,
        });
    }
    write_atomic(path, bytes).map_err(|source| SettingsStoreError::Io {
        path: path.to_path_buf(),
        source,
    })
}

fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = parent_directory(path);
    fs::create_dir_all(parent)?;
    let mut temp = tempfile::Builder::new()
        .prefix(".settings.")
        .suffix(".tmp")
        .tempfile_in(parent)?;
    temp.as_file_mut().write_all(bytes)?;
    temp.as_file().sync_all()?;
    let _persisted = temp.persist(path).map_err(|error| error.error)?;
    // The rename already committed the new document; directory fsync is only a
    // crash-durability aid, so a failure here must not turn success into an
    // ambiguous save error.
    let _ = sync_directory(parent);
    Ok(())
}

fn parent_directory(path: &Path) -> &Path {
    match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    }
}

#[cfg(unix)]
fn sync_directory(path: &Path) -> io::Result<()> {
    File::open(path)?.sync_all()
}

#[cfg(not(unix))]
fn sync_directory(_path: &Path) -> io::Result<()> {
    Ok(())
}

// ---------------------------------------------------------------------------
// Backup
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BackupKind {
    Corrupt,
    Reset,
}

impl BackupKind {
    fn infix(self) -> &'static str {
        match self {
            BackupKind::Corrupt => "corrupt",
            BackupKind::Reset => "reset",
        }
    }
}

fn backup_original(
    path: &Path,
    bytes: &[u8],
    kind: BackupKind,
) -> Result<PathBuf, SettingsStoreError> {
    let parent = parent_directory(path);
    let file_name = path.file_name().ok_or_else(|| SettingsStoreError::Backup {
        path: path.to_path_buf(),
        source: io::Error::new(
            io::ErrorKind::InvalidInput,
            "settings path has no final file name",
        ),
    })?;
    // Write the bytes already classified from the single bounded read into a
    // private same-directory temporary first. The final backup name is only
    // linked/renamed into place after the bytes and file metadata are synced,
    // so a visible `.bak` is always complete.
    let mut temp = tempfile::Builder::new()
        .prefix(".settings-backup.")
        .suffix(".tmp")
        .tempfile_in(parent)
        .map_err(|source| SettingsStoreError::Backup {
            path: parent.to_path_buf(),
            source,
        })?;
    temp.as_file_mut()
        .write_all(bytes)
        .and_then(|_| temp.as_file().sync_all())
        .map_err(|source| SettingsStoreError::Backup {
            path: path.to_path_buf(),
            source,
        })?;

    let stamp = unix_seconds();
    for attempt in 0..1000u32 {
        let candidate = parent.join(backup_name(file_name, stamp, attempt, kind));
        match temp.persist_noclobber(&candidate) {
            Ok(_persisted) => {
                // Do not destroy the original until the backup directory
                // entry is durable on Unix.
                sync_directory(parent).map_err(|source| SettingsStoreError::Backup {
                    path: candidate.clone(),
                    source,
                })?;
                return Ok(candidate);
            }
            Err(error) => {
                let retry = error.error.kind() == io::ErrorKind::AlreadyExists;
                let source = error.error;
                temp = error.file;
                if !retry {
                    return Err(SettingsStoreError::Backup {
                        path: candidate,
                        source,
                    });
                }
            }
        }
    }
    Err(SettingsStoreError::Backup {
        path: path.to_path_buf(),
        source: io::Error::new(
            io::ErrorKind::AlreadyExists,
            "could not allocate a unique backup file name",
        ),
    })
}

fn backup_name(file_name: &std::ffi::OsStr, stamp: u64, attempt: u32, kind: BackupKind) -> String {
    let file_name = file_name.to_string_lossy();
    if attempt == 0 {
        format!("{file_name}.{}.{stamp}.bak", kind.infix())
    } else {
        format!("{file_name}.{}.{stamp}.{attempt}.bak", kind.infix())
    }
}

fn unix_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs())
}

// ---------------------------------------------------------------------------
// Test seams
// ---------------------------------------------------------------------------

/// Test-only hook that runs immediately after Backup & Reset classifies the
/// source as corrupt and before the backup is written. Production builds
/// contain no hook and no call.
#[cfg(test)]
mod test_seam {
    use std::cell::RefCell;
    use std::path::Path;

    type Hook = Box<dyn FnMut(&Path)>;

    thread_local! {
        static AFTER_CORRUPT_CLASSIFICATION: RefCell<Option<Hook>> =
            const { RefCell::new(None) };
    }

    /// Clears the hook when the test (including a panicking one) returns.
    pub(super) struct Installed;

    impl Drop for Installed {
        fn drop(&mut self) {
            AFTER_CORRUPT_CLASSIFICATION.with(|slot| *slot.borrow_mut() = None);
        }
    }

    pub(super) fn replace_after_classification(hook: impl FnMut(&Path) + 'static) -> Installed {
        AFTER_CORRUPT_CLASSIFICATION.with(|slot| {
            *slot.borrow_mut() = Some(Box::new(hook));
        });
        Installed
    }

    pub(super) fn after_corrupt_classification(path: &Path) {
        AFTER_CORRUPT_CLASSIFICATION.with(|slot| {
            if let Some(hook) = slot.borrow_mut().as_mut() {
                hook(path);
            }
        });
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::collections::BTreeSet;

    use tiler_core::settings_catalog as catalog;
    use tiler_core::shortcuts::{ActionId, Chord, PrimaryModifierRole};

    fn tempdir() -> tempfile::TempDir {
        tempfile::tempdir().expect("temporary directory")
    }

    fn settings_path(dir: &tempfile::TempDir) -> PathBuf {
        dir.path().join("settings.json")
    }

    fn write_bytes(path: &Path, bytes: &[u8]) {
        fs::write(path, bytes).expect("write fixture");
    }

    fn write_json(path: &Path, value: &serde_json::Value) {
        write_bytes(
            path,
            &serde_json::to_vec(value).expect("fixture serializes"),
        );
    }

    fn backups(dir: &tempfile::TempDir, kind: &str) -> Vec<(String, Vec<u8>)> {
        let prefix = format!("settings.json.{kind}.");
        let mut found = Vec::new();
        for entry in fs::read_dir(dir.path()).expect("read temp dir") {
            let entry = entry.expect("dir entry");
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with(&prefix) && name.ends_with(".bak") {
                found.push((name, fs::read(entry.path()).expect("read backup contents")));
            }
        }
        found.sort_by(|left, right| left.0.cmp(&right.0));
        found
    }

    fn assert_backup_name(name: &str, kind: &str) {
        let prefix = format!("settings.json.{kind}.");
        assert!(
            name.starts_with(&prefix) && name.ends_with(".bak"),
            "backup name {name} must be settings.json.{kind}.<unix-seconds>[.<n>].bak"
        );
        let stamp = name[prefix.len()..name.len() - ".bak".len()]
            .split('.')
            .next()
            .expect("timestamp segment");
        assert!(
            !stamp.is_empty() && stamp.bytes().all(|byte| byte.is_ascii_digit()),
            "backup timestamp {stamp} in {name} must be unix seconds"
        );
    }

    fn directory_names(dir: &tempfile::TempDir) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir.path())
            .expect("read temp dir")
            .map(|entry| {
                entry
                    .expect("dir entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        names.sort();
        names
    }

    #[test]
    fn missing_file_returns_platform_defaults_without_creating_it() {
        let dir = tempdir();
        let path = settings_path(&dir);
        let loaded = load_for_host(&path, HostPlatform::MacOs).expect("missing is fine");
        assert_eq!(loaded.source, SettingsSource::Missing);
        assert_eq!(loaded.token, RevisionToken::json_v2(0));
        assert!(loaded.refusals.is_empty());
        assert!(loaded.backup_path.is_none());
        assert_eq!(
            loaded.settings.shortcuts.primary_modifier,
            PrimaryModifierRole::Control
        );
        assert_eq!(
            loaded.settings.get_int(catalog::FIELD_INNER_GAP),
            Some(catalog::DEFAULT_GAP)
        );
        assert!(!path.exists());

        let windows = load_for_host(&path, HostPlatform::Windows).expect("missing is fine");
        assert_eq!(
            windows.settings.shortcuts.primary_modifier,
            PrimaryModifierRole::Super
        );
    }

    #[test]
    fn save_ordinary_then_load_round_trips_values_and_monotonic_revisions() {
        let dir = tempdir();
        let path = settings_path(&dir);
        let mut draft = PortableSettingsV2::platform_default(HostPlatform::MacOs).ordinary_draft();
        draft.set_int(catalog::FIELD_INNER_GAP, 12).expect("valid");
        draft
            .set_text(catalog::FIELD_WORKSPACE_MODE, "shared")
            .expect("valid");

        let first_token =
            save_ordinary(&path, &RevisionToken::json_v2(0), &draft).expect("first save");
        assert_eq!(first_token, RevisionToken::json_v2(1));
        let first = load_for_host(&path, HostPlatform::MacOs).expect("load");
        assert_eq!(first.token, first_token);
        assert_eq!(first.source, SettingsSource::Existing);
        assert!(!first.has_refusals());
        assert_eq!(first.settings.ordinary_draft(), draft);
        assert_eq!(
            first.settings.shortcuts.primary_modifier,
            PrimaryModifierRole::Control,
            "absent shortcuts section seeds from the loading host"
        );
        let persisted: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).expect("read persisted")).expect("json");
        assert!(
            persisted.get("shortcuts").is_none(),
            "ordinary save preserves an absent shortcuts section"
        );

        let second_token = save_ordinary(&path, &first_token, &draft).expect("second save");
        assert_eq!(second_token, RevisionToken::json_v2(2));
        let third_token = save_ordinary(&path, &second_token, &draft).expect("third save");
        assert_eq!(third_token, RevisionToken::json_v2(3));
        assert_eq!(
            load(&path).expect("load").token,
            third_token,
            "revision is read from the persisted document, not memory"
        );
    }

    #[test]
    fn ordinary_refusals_repair_on_save_while_shortcut_refusal_is_preserved() {
        let dir = tempdir();
        let path = settings_path(&dir);
        write_json(
            &path,
            &json!({
                "version": 2,
                "revision": 4,
                "gaps": {"inner": 5, "outer": 999},
                "shortcuts": {"profile": "bogus"}
            }),
        );
        let loaded = load(&path).expect("sound envelope");
        assert_eq!(loaded.token, RevisionToken::json_v2(4));
        assert_eq!(loaded.settings.get_int(catalog::FIELD_INNER_GAP), Some(5));
        assert_eq!(
            loaded.settings.get_int(catalog::FIELD_OUTER_GAP),
            Some(catalog::DEFAULT_GAP)
        );
        assert_eq!(
            loaded
                .refusals
                .iter()
                .map(|refusal| refusal.path.as_str())
                .collect::<Vec<_>>(),
            vec!["gaps.outer", "shortcuts.profile"]
        );

        assert_eq!(
            save_ordinary(&path, &loaded.token, &loaded.settings.ordinary_draft())
                .expect("ordinary save repairs ordinary refusals"),
            RevisionToken::json_v2(5)
        );
        let repaired = load(&path).expect("repaired load");
        assert_eq!(repaired.token, RevisionToken::json_v2(5));
        assert_eq!(
            repaired
                .refusals
                .iter()
                .map(|refusal| refusal.path.as_str())
                .collect::<Vec<_>>(),
            vec!["shortcuts.profile"],
            "the preserved raw shortcuts value still refuses its bogus leaf"
        );
        assert_eq!(repaired.settings.get_int(catalog::FIELD_INNER_GAP), Some(5));
        assert_eq!(
            repaired.settings.get_int(catalog::FIELD_OUTER_GAP),
            Some(catalog::DEFAULT_GAP)
        );
    }

    #[test]
    fn corrupt_and_unknown_version_files_refuse_save_and_remain_unchanged() {
        let dir = tempdir();
        let corrupt_path = settings_path(&dir);
        let corrupt = b"{ definitely not json";
        write_bytes(&corrupt_path, corrupt);
        let error = save_ordinary(
            &corrupt_path,
            &RevisionToken::json_v2(0),
            &OrdinarySettingsDraft::default(),
        )
        .expect_err("corrupt");
        assert!(matches!(
            error,
            SettingsStoreError::Load(SettingsLoadError::Corrupt { .. })
        ));
        let error = save_shortcuts(
            &corrupt_path,
            &RevisionToken::json_v2(0),
            &ShortcutSettings::default(),
        )
        .expect_err("corrupt shortcut lane");
        assert!(matches!(
            error,
            SettingsStoreError::Load(SettingsLoadError::Corrupt { .. })
        ));
        assert_eq!(fs::read(&corrupt_path).expect("read"), corrupt.as_slice());

        let unknown_path = dir.path().join("unknown.json");
        let unknown = br#"{"version": 3, "revision": 9}"#;
        write_bytes(&unknown_path, unknown);
        let error = save_ordinary(
            &unknown_path,
            &RevisionToken::json_v2(9),
            &OrdinarySettingsDraft::default(),
        )
        .expect_err("unknown");
        assert!(matches!(
            error,
            SettingsStoreError::Load(SettingsLoadError::UnknownVersion { version: 3, .. })
        ));
        assert_eq!(fs::read(&unknown_path).expect("read"), unknown.as_slice());
    }

    #[test]
    fn backup_and_reset_of_corrupt_preserves_original_and_never_overwrites_backups() {
        let dir = tempdir();
        let path = settings_path(&dir);
        let first_original = b"{ corrupt one";
        write_bytes(&path, first_original);

        let reset = backup_and_reset_for_host(&path, HostPlatform::MacOs).expect("reset");
        assert_eq!(reset.token, RevisionToken::json_v2(1));
        assert_eq!(reset.source, SettingsSource::Existing);
        assert!(reset.refusals.is_empty());
        assert_eq!(
            reset.settings.shortcuts.primary_modifier,
            PrimaryModifierRole::Control
        );
        let first_backups = backups(&dir, "corrupt");
        assert_eq!(first_backups.len(), 1);
        assert_eq!(first_backups[0].1, first_original.as_slice());
        assert_backup_name(&first_backups[0].0, "corrupt");
        assert!(
            backups(&dir, "reset").is_empty(),
            "a corrupt reset never writes a .reset. backup"
        );
        let reported_backup = reset
            .backup_path
            .as_ref()
            .expect("reports committed backup");
        assert_eq!(
            reported_backup.file_name().expect("backup name"),
            std::ffi::OsStr::new(&first_backups[0].0)
        );
        assert_eq!(
            fs::read(reported_backup).expect("read reported backup"),
            first_original.as_slice()
        );
        load(&path).expect("replacement is a clean v2 document");

        let second_original = b"{\"version\": 2, \"revision\": \"bad\"}";
        write_bytes(&path, second_original);
        let second_reset =
            backup_and_reset_for_host(&path, HostPlatform::Windows).expect("reset again");
        assert_eq!(second_reset.token, RevisionToken::json_v2(1));
        let second_backups = backups(&dir, "corrupt");
        assert_eq!(
            second_backups.len(),
            2,
            "backups never overwrite each other"
        );
        let contents: BTreeSet<&[u8]> = second_backups
            .iter()
            .map(|(_, contents)| contents.as_slice())
            .collect();
        assert!(contents.contains(first_original.as_slice()));
        assert!(contents.contains(second_original.as_slice()));
        assert!(
            second_reset.backup_path.is_some(),
            "each reset reports its committed backup"
        );
        assert!(
            directory_names(&dir)
                .iter()
                .all(|name| !name.ends_with(".tmp")),
            "successful backups leave no private temporary"
        );
        assert_eq!(
            load_for_host(&path, HostPlatform::Windows)
                .expect("load")
                .settings
                .shortcuts
                .primary_modifier,
            PrimaryModifierRole::Super
        );
    }

    #[test]
    fn backup_and_reset_of_valid_publishes_current_plus_one_with_reset_backup() {
        let dir = tempdir();
        let path = settings_path(&dir);
        // Sound envelope with a refused leaf: still a valid document, so the
        // reset publishes current + 1 (never 1) under a .reset. backup.
        let original = br#"{"version": 2, "revision": 41, "gaps": {"inner": 9, "outer": 999}}"#;
        write_bytes(&path, original);
        let loaded = load(&path).expect("sound envelope");
        assert_eq!(loaded.token, RevisionToken::json_v2(41));
        assert_eq!(
            loaded
                .refusals
                .iter()
                .map(|refusal| refusal.path.as_str())
                .collect::<Vec<_>>(),
            vec!["gaps.outer"]
        );

        let reset = backup_and_reset_for_host(&path, HostPlatform::Windows).expect("reset");
        assert_eq!(reset.token, RevisionToken::json_v2(42));
        assert_eq!(reset.source, SettingsSource::Existing);
        assert!(reset.refusals.is_empty());
        assert_eq!(
            reset.settings.get_int(catalog::FIELD_INNER_GAP),
            Some(catalog::DEFAULT_GAP),
            "reset publishes the supplied defaults"
        );
        assert_eq!(
            reset.settings.shortcuts.primary_modifier,
            PrimaryModifierRole::Super
        );
        let reset_backups = backups(&dir, "reset");
        assert_eq!(reset_backups.len(), 1);
        assert_eq!(reset_backups[0].1, original.as_slice());
        assert_backup_name(&reset_backups[0].0, "reset");
        assert!(
            backups(&dir, "corrupt").is_empty(),
            "a valid reset never writes a .corrupt. backup"
        );
        let reported_backup = reset
            .backup_path
            .as_ref()
            .expect("reports committed backup");
        assert_eq!(
            fs::read(reported_backup).expect("read reported backup"),
            original.as_slice(),
            "valid reset backup holds the exact pre-reset bytes"
        );
        assert_eq!(
            load(&path).expect("load reset").token,
            RevisionToken::json_v2(42)
        );

        // The pre-reset token can never match again.
        let reset_bytes = fs::read(&path).expect("read reset document");
        let error = save_ordinary(&path, &loaded.token, &loaded.settings.ordinary_draft())
            .expect_err("pre-reset token is stale after a valid reset");
        match error {
            SettingsStoreError::StaleRevision { expected, actual } => {
                assert_eq!(expected, RevisionToken::json_v2(41));
                assert_eq!(actual, RevisionToken::json_v2(42));
            }
            other => panic!("expected StaleRevision, got {other}"),
        }
        assert_eq!(
            fs::read(&path).expect("read reset document"),
            reset_bytes.as_slice()
        );

        // A second reset keeps climbing monotonically and never clobbers the
        // first backup.
        let second_reset =
            backup_and_reset_for_host(&path, HostPlatform::Windows).expect("second reset");
        assert_eq!(second_reset.token, RevisionToken::json_v2(43));
        let all_reset_backups = backups(&dir, "reset");
        assert_eq!(all_reset_backups.len(), 2);
        let contents: BTreeSet<&[u8]> = all_reset_backups
            .iter()
            .map(|(_, contents)| contents.as_slice())
            .collect();
        assert!(contents.contains(original.as_slice()));
        assert!(contents.contains(reset_bytes.as_slice()));
        assert!(
            directory_names(&dir)
                .iter()
                .all(|name| !name.ends_with(".tmp")),
            "successful backups leave no private temporary"
        );
    }

    #[test]
    fn backup_uses_classified_bytes_when_source_changes_after_classification() {
        let dir = tempdir();
        let path = settings_path(&dir);
        let original = b"{ definitely corrupt";
        write_bytes(&path, original);
        let oversized = vec![b' '; usize::try_from(MAX_SETTINGS_BYTES).expect("fits") + 1];
        let _hook = test_seam::replace_after_classification(move |source| {
            fs::write(source, &oversized).expect("replace source after classification");
        });

        let reset = backup_and_reset(&path).expect("reset");
        let backup_path = reset.backup_path.expect("reports committed backup");
        assert_backup_name(
            backup_path
                .file_name()
                .expect("backup name")
                .to_str()
                .expect("utf8"),
            "corrupt",
        );
        let backup = fs::read(&backup_path).expect("read backup");
        assert_eq!(
            backup,
            original.as_slice(),
            "backup must contain the bytes classified as corrupt, not a later file"
        );
        assert!(
            backup.len() as u64 <= MAX_SETTINGS_BYTES,
            "the backup path never receives more than one bounded read"
        );
        load(&path).expect("replacement is a clean v2 document");
    }

    #[test]
    fn unreadable_path_is_a_load_error_and_is_not_reset() {
        let dir = tempdir();
        let path = settings_path(&dir);
        fs::create_dir(&path).expect("directory standing in for an unreadable file");
        let error = backup_and_reset(&path).expect_err("a directory cannot be read as a file");
        assert!(matches!(
            error,
            SettingsStoreError::Load(SettingsLoadError::Io { .. })
        ));
        assert!(path.is_dir(), "a failed read leaves the path untouched");
        assert!(backups(&dir, "corrupt").is_empty());
        assert!(backups(&dir, "reset").is_empty());
    }

    #[test]
    fn reset_refuses_unknown_and_missing_documents() {
        let dir = tempdir();
        let unknown_path = dir.path().join("unknown.json");
        let unknown = br#"{"version": 99, "revision": 1}"#;
        write_bytes(&unknown_path, unknown);
        let error = backup_and_reset(&unknown_path).expect_err("unknown refuses");
        assert!(matches!(
            error,
            SettingsStoreError::Load(SettingsLoadError::UnknownVersion { version: 99, .. })
        ));
        assert_eq!(fs::read(&unknown_path).expect("read"), unknown.as_slice());
        assert!(backups(&dir, "corrupt").is_empty());
        assert!(backups(&dir, "reset").is_empty());

        let missing_path = dir.path().join("missing.json");
        let error = backup_and_reset(&missing_path).expect_err("missing has nothing to reset");
        assert!(matches!(error, SettingsStoreError::NothingToReset { .. }));
        assert!(!missing_path.exists());
    }

    #[test]
    fn invalid_shortcut_draft_is_refused_before_any_write() {
        use tiler_core::shortcuts::{KeyCode, ModifierMask};

        let dir = tempdir();
        let path = settings_path(&dir);
        let mut shortcuts = ShortcutSettings::default();
        shortcuts.overrides.insert(
            ActionId::FocusLeft,
            vec![Chord {
                modifiers: ModifierMask::EMPTY,
                key: KeyCode::KeyG,
            }],
        );
        let error = save_shortcuts(&path, &RevisionToken::json_v2(0), &shortcuts)
            .expect_err("bare letter is not a valid binding");
        match error {
            SettingsStoreError::InvalidDraft { refusals } => {
                assert_eq!(refusals[0].path, "shortcuts.overrides.focus-left[0]");
            }
            other => panic!("expected InvalidDraft, got {other}"),
        }
        assert!(!path.exists());
        assert!(directory_names(&dir).is_empty());
    }

    #[test]
    fn save_is_atomic_and_leaves_no_temporary_files() {
        let dir = tempdir();
        let path = settings_path(&dir);
        let mut draft = OrdinarySettingsDraft::default();
        draft
            .set_float(catalog::FIELD_BORDER_WIDTH, 4.5)
            .expect("valid");
        let first = save_ordinary(&path, &RevisionToken::json_v2(0), &draft).expect("first save");
        save_ordinary(&path, &first, &draft).expect("replace save");
        assert_eq!(directory_names(&dir), vec!["settings.json".to_owned()]);
        assert_eq!(
            load(&path)
                .expect("load")
                .settings
                .get_float(catalog::FIELD_BORDER_WIDTH),
            Some(4.5)
        );
    }

    #[test]
    fn oversized_file_is_refused_before_parsing() {
        let dir = tempdir();
        let path = settings_path(&dir);
        write_bytes(
            &path,
            &vec![b' '; usize::try_from(MAX_SETTINGS_BYTES).expect("fits") + 1],
        );
        let error = load(&path).expect_err("oversized");
        assert!(matches!(
            error,
            SettingsLoadError::TooLarge {
                limit: MAX_SETTINGS_BYTES,
                ..
            }
        ));
        let error = save_ordinary(
            &path,
            &RevisionToken::json_v2(0),
            &OrdinarySettingsDraft::default(),
        )
        .expect_err("save refuses");
        assert!(matches!(
            error,
            SettingsStoreError::Load(SettingsLoadError::TooLarge { .. })
        ));
        let error = backup_and_reset(&path).expect_err("reset refuses oversized file");
        assert!(matches!(
            error,
            SettingsStoreError::Load(SettingsLoadError::TooLarge { .. })
        ));
        assert!(backups(&dir, "corrupt").is_empty());
        assert!(backups(&dir, "reset").is_empty());
        assert_eq!(
            fs::read(&path).expect("read oversized").len() as u64,
            MAX_SETTINGS_BYTES + 1,
            "oversized original is preserved"
        );
    }

    #[test]
    fn shortcut_save_refuses_documents_beyond_the_load_limit() {
        let dir = tempdir();
        let path = settings_path(&dir);
        let mut shortcuts = ShortcutSettings::default();
        let chord = Chord::parse("Primary+Ctrl+Alt+Shift+F24").expect("test chord is canonical");
        shortcuts
            .overrides
            .insert(ActionId::FocusLeft, vec![chord; 40_000]);
        let error = save_shortcuts(&path, &RevisionToken::json_v2(0), &shortcuts)
            .expect_err("encoded document exceeds the load bound");
        match error {
            SettingsStoreError::DocumentTooLarge { size, limit, .. } => {
                assert!(size > limit);
                assert_eq!(limit, MAX_SETTINGS_BYTES);
            }
            other => panic!("expected DocumentTooLarge, got {other}"),
        }
        assert!(!path.exists());
        assert!(directory_names(&dir).is_empty());
    }

    #[test]
    fn missing_optional_leaves_use_defaults_on_an_existing_document() {
        let dir = tempdir();
        let path = settings_path(&dir);
        write_json(
            &path,
            &json!({"version": 2, "revision": 2, "gaps": {"inner": 3}}),
        );
        let loaded = load_for_host(&path, HostPlatform::MacOs).expect("load");
        assert_eq!(loaded.source, SettingsSource::Existing);
        assert_eq!(loaded.token, RevisionToken::json_v2(2));
        assert!(loaded.refusals.is_empty());
        assert_eq!(loaded.settings.get_int(catalog::FIELD_INNER_GAP), Some(3));
        assert_eq!(
            loaded.settings.get_int(catalog::FIELD_OUTER_GAP),
            Some(catalog::DEFAULT_GAP)
        );
        assert_eq!(
            loaded.settings.shortcuts.primary_modifier,
            PrimaryModifierRole::Control
        );
    }

    #[test]
    fn ordinary_save_preserves_shortcuts_raw_bytes_including_malformed_content() {
        let dir = tempdir();
        let path = settings_path(&dir);
        let shortcuts_raw = "{\n      \"profile\" :   \"bogus-profile\",\n      \"future-key\" : [ 1,  2 ],\n      \"overrides\": {\"focus-left\": [\"not a chord\"]}\n   }";
        let fixture = format!(
            "{{\n  \"version\": 2,\n  \"revision\": 4,\n  \"gaps\": {{\"inner\": 9}},\n  \"shortcuts\": {shortcuts_raw}\n}}"
        );
        write_bytes(&path, fixture.as_bytes());

        let loaded = load(&path).expect("sound envelope");
        assert_eq!(loaded.token, RevisionToken::json_v2(4));
        assert!(
            loaded
                .refusals
                .iter()
                .any(|refusal| refusal.path == "shortcuts.profile"),
            "bogus profile is refused on load: {:?}",
            loaded.refusals
        );
        let mut draft = loaded.settings.ordinary_draft();
        draft.set_int(catalog::FIELD_INNER_GAP, 11).expect("valid");

        let token = save_ordinary(&path, &loaded.token, &draft).expect("ordinary save");
        assert_eq!(token, RevisionToken::json_v2(5));

        let text = String::from_utf8(fs::read(&path).expect("read saved")).expect("utf8");
        assert!(
            text.contains(shortcuts_raw),
            "persisted shortcuts bytes survive verbatim:\n{text}"
        );
        let persisted: serde_json::Value = serde_json::from_str(&text).expect("saved json");
        assert_eq!(persisted["revision"], json!(5));
        assert_eq!(persisted["gaps"]["inner"], json!(11));
        assert_eq!(persisted["shortcuts"]["profile"], json!("bogus-profile"));
        assert_eq!(persisted["shortcuts"]["future-key"], json!([1, 2]));

        let reloaded = load(&path).expect("reload");
        assert_eq!(reloaded.token, RevisionToken::json_v2(5));
        assert_eq!(
            reloaded.settings.get_int(catalog::FIELD_INNER_GAP),
            Some(11)
        );
        assert!(
            reloaded
                .refusals
                .iter()
                .any(|refusal| refusal.path == "shortcuts.profile"),
            "shortcut refusals remain visible after an ordinary save"
        );
        assert!(
            reloaded
                .refusals
                .iter()
                .all(|refusal| !refusal.path.starts_with("gaps.")),
            "ordinary leaves were cleaned by the ordinary save"
        );
    }

    #[test]
    fn ordinary_save_preserves_non_object_shortcuts_value() {
        let dir = tempdir();
        let path = settings_path(&dir);
        write_bytes(
            &path,
            br#"{"version": 2, "revision": 2, "gaps": {"inner": 3}, "shortcuts": "not-an-object"}"#,
        );
        let loaded = load(&path).expect("sound envelope");
        assert_eq!(
            loaded
                .refusals
                .iter()
                .map(|refusal| refusal.path.as_str())
                .collect::<Vec<_>>(),
            vec!["shortcuts"]
        );

        let token = save_ordinary(&path, &loaded.token, &loaded.settings.ordinary_draft())
            .expect("ordinary save over a malformed shortcuts value");
        assert_eq!(token, RevisionToken::json_v2(3));
        let persisted: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).expect("read saved")).expect("json");
        assert_eq!(
            persisted["shortcuts"],
            json!("not-an-object"),
            "a malformed shortcuts value in a sound envelope is preserved"
        );
        assert_eq!(persisted["revision"], json!(3));
    }

    #[test]
    fn stale_tokens_are_refused_by_both_lanes_and_preserve_the_file() {
        let dir = tempdir();
        let path = settings_path(&dir);
        let mut draft = OrdinarySettingsDraft::default();
        draft.set_int(catalog::FIELD_INNER_GAP, 10).expect("valid");
        let token1 = save_ordinary(&path, &RevisionToken::json_v2(0), &draft).expect("save");

        let mut draft2 = draft.clone();
        draft2.set_int(catalog::FIELD_INNER_GAP, 20).expect("valid");
        let token2 = save_ordinary(&path, &token1, &draft2).expect("second save");
        assert_eq!(token2, RevisionToken::json_v2(2));
        let before = fs::read(&path).expect("read current");

        let error = save_ordinary(&path, &token1, &draft2).expect_err("stale ordinary draft");
        match error {
            SettingsStoreError::StaleRevision { expected, actual } => {
                assert_eq!(expected, RevisionToken::json_v2(1));
                assert_eq!(actual, RevisionToken::json_v2(2));
            }
            other => panic!("expected StaleRevision, got {other}"),
        }
        assert_eq!(
            fs::read(&path).expect("read current"),
            before.as_slice(),
            "a stale ordinary save preserves the file byte-for-byte"
        );

        let error = save_ordinary(&path, &RevisionToken::kde_kwinrc_digest([9; 32]), &draft2)
            .expect_err("a token from another backend never matches");
        assert!(matches!(error, SettingsStoreError::StaleRevision { .. }));
        assert_eq!(fs::read(&path).expect("read current"), before.as_slice());

        let error = save_shortcuts(&path, &token1, &ShortcutSettings::default())
            .expect_err("stale shortcut draft");
        assert!(matches!(error, SettingsStoreError::StaleRevision { .. }));
        assert_eq!(fs::read(&path).expect("read current"), before.as_slice());

        let token3 = save_shortcuts(&path, &token2, &ShortcutSettings::default())
            .expect("current token still saves");
        assert_eq!(token3, RevisionToken::json_v2(3));
    }

    #[test]
    fn shortcut_save_preserves_ordinary_sections_verbatim() {
        use tiler_core::shortcuts::ShortcutProfile;

        let dir = tempdir();
        let path = settings_path(&dir);
        let gaps_raw = "{\"outer\": 999,  \"inner\": 7}";
        let fixture = format!(
            "{{\"version\": 2, \"revision\": 3, \"gaps\": {gaps_raw}, \"shortcuts\": {{\"profile\": \"cosmic\"}}}}"
        );
        write_bytes(&path, fixture.as_bytes());
        let loaded = load(&path).expect("sound envelope");
        assert_eq!(loaded.token, RevisionToken::json_v2(3));
        assert_eq!(
            loaded
                .refusals
                .iter()
                .map(|refusal| refusal.path.as_str())
                .collect::<Vec<_>>(),
            vec!["gaps.outer"]
        );

        let shortcuts = ShortcutSettings {
            profile: ShortcutProfile::Sway,
            ..ShortcutSettings::default()
        };
        let token = save_shortcuts(&path, &loaded.token, &shortcuts).expect("shortcut save");
        assert_eq!(token, RevisionToken::json_v2(4));

        let text = String::from_utf8(fs::read(&path).expect("read saved")).expect("utf8");
        assert!(
            text.contains(gaps_raw),
            "ordinary section bytes survive a shortcut-only save:\n{text}"
        );
        let persisted: serde_json::Value = serde_json::from_str(&text).expect("saved json");
        assert_eq!(persisted["revision"], json!(4));
        assert_eq!(
            persisted["gaps"]["outer"],
            json!(999),
            "the shortcut lane never repairs ordinary leaves"
        );
        assert_eq!(persisted["shortcuts"]["profile"], json!("sway"));

        let reloaded = load(&path).expect("reload");
        assert_eq!(reloaded.token, RevisionToken::json_v2(4));
        assert_eq!(reloaded.settings.shortcuts.profile, ShortcutProfile::Sway);
        assert_eq!(
            reloaded
                .refusals
                .iter()
                .map(|refusal| refusal.path.as_str())
                .collect::<Vec<_>>(),
            vec!["gaps.outer"],
            "the refused ordinary leaf still awaits an ordinary save"
        );
        assert_eq!(reloaded.settings.get_int(catalog::FIELD_INNER_GAP), Some(7));

        // With ordinary-save authority the same draft does repair the leaf,
        // while the shortcut section saved above stays semantically intact.
        let token5 = save_ordinary(&path, &reloaded.token, &reloaded.settings.ordinary_draft())
            .expect("ordinary save");
        assert_eq!(token5, RevisionToken::json_v2(5));
        let repaired = load(&path).expect("reload repaired");
        assert!(repaired.refusals.is_empty());
        assert_eq!(repaired.settings.shortcuts.profile, ShortcutProfile::Sway);
    }

    #[test]
    fn json_revision_projection_reads_saved_tokens_without_rereading() {
        let dir = tempdir();
        let path = settings_path(&dir);
        let draft = OrdinarySettingsDraft::default();
        let token =
            save_ordinary(&path, &RevisionToken::json_v2(0), &draft).expect("ordinary save");
        // The JSON-backed host adapter notifies with this number straight
        // from the save result, without reloading the file.
        assert_eq!(json_revision(&token), Some(1));
        assert_eq!(json_revision(&RevisionToken::json_v2(0)), Some(0));
        assert_eq!(
            json_revision(&RevisionToken::kde_kwinrc_digest([1; 32])),
            None,
            "native-backend tokens have no numeric revision"
        );
        assert_eq!(
            json_revision(&RevisionToken::gnome_schema_digest([1; 32])),
            None
        );
    }

    #[test]
    fn shortcut_save_on_missing_file_writes_defaults_at_revision_1() {
        let dir = tempdir();
        let path = settings_path(&dir);
        let token = save_shortcuts(
            &path,
            &RevisionToken::json_v2(0),
            &ShortcutSettings::default(),
        )
        .expect("shortcut save creates the document");
        assert_eq!(token, RevisionToken::json_v2(1));

        let loaded = load(&path).expect("load");
        assert_eq!(loaded.source, SettingsSource::Existing);
        assert_eq!(loaded.token, RevisionToken::json_v2(1));
        assert_eq!(
            loaded.settings.get_int(catalog::FIELD_INNER_GAP),
            Some(catalog::DEFAULT_GAP)
        );
        let persisted: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).expect("read saved")).expect("json");
        assert!(
            persisted.get("shortcuts").is_some(),
            "the shortcut lane writes its section on a fresh document"
        );
    }

    #[test]
    fn malformed_ignored_sections_classify_as_corrupt_not_valid() {
        // Load, both save lanes, and reset share one Value envelope
        // classification. Malformed JSON inside sections no lane reads —
        // including shapes a lenient raw scanner accepts on its own
        // (out-of-range numbers, lone surrogates, over-deep nesting) —
        // must refuse as corrupt everywhere, never pass as sound.
        let dir = tempdir();
        let path = settings_path(&dir);
        let mut deep = b"{\"version\":2,\"revision\":1,\"future\":".to_vec();
        deep.extend(std::iter::repeat_n(b'[', 200));
        deep.extend(std::iter::repeat_n(b']', 200));
        deep.push(b'}');
        let fixtures: Vec<Vec<u8>> = vec![
            br#"{"version":2,"revision":1,"future":"bad\q"}"#.to_vec(), // invalid string escape
            br#"{"version":2,"revision":1,"future":01}"#.to_vec(),      // invalid number
            br#"{"version":2,"revision":1,"future":0x1}"#.to_vec(),     // invalid token tail
            br#"{"version":2,"revision":1,"future":1e999}"#.to_vec(),   // number out of range
            br#"{"version":2,"revision":1,"future":"\ud800"}"#.to_vec(), // lone surrogate
            deep,                                                       // over-deep nesting
            b"{\"version\":2,\"revision\":1,\"future\":\"\xff\"}".to_vec(), // non-UTF-8 byte
        ];
        for fixture in &fixtures {
            write_bytes(&path, fixture);
            assert!(
                matches!(load(&path), Err(SettingsLoadError::Corrupt { .. })),
                "typed load refuses malformed ignored section"
            );
            for error in [
                save_ordinary(
                    &path,
                    &RevisionToken::json_v2(1),
                    &OrdinarySettingsDraft::default(),
                )
                .expect_err("ordinary lane refuses"),
                save_shortcuts(
                    &path,
                    &RevisionToken::json_v2(1),
                    &ShortcutSettings::default(),
                )
                .expect_err("shortcut lane refuses"),
            ] {
                assert!(
                    matches!(
                        error,
                        SettingsStoreError::Load(SettingsLoadError::Corrupt { .. })
                    ),
                    "lane refuses malformed ignored section: {error}"
                );
            }
            assert_eq!(
                fs::read(&path).expect("read fixture"),
                *fixture,
                "refused saves preserve the malformed file byte-for-byte"
            );

            // Reset classifies the same bytes as corrupt (revision 1 +
            // .corrupt. backup), never as a valid current+1 reset.
            let reset = backup_and_reset(&path).expect("corrupt reset");
            assert_eq!(reset.token, RevisionToken::json_v2(1));
            assert_backup_name(
                reset
                    .backup_path
                    .expect("backup reported")
                    .file_name()
                    .expect("backup name")
                    .to_str()
                    .expect("utf8"),
                "corrupt",
            );
        }
    }

    #[test]
    fn escaped_envelope_and_shortcuts_keys_classify_valid_and_preserve_bytes() {
        use tiler_core::shortcuts::ShortcutProfile;

        let dir = tempdir();
        let path = settings_path(&dir);
        // "\u0076ersion" = "version", "\u0073hortcuts" = "shortcuts": valid
        // escaped keys a borrowed-&str raw key parse cannot represent.
        let fixture: &[u8] = br#"{"\u0076ersion":2,"revision":17,"gaps":{"inner":9},"\u0073hortcuts":{"profile":"sway","future-key":[ 1, 2 ]},"future":{ "x": 17 }}"#;
        write_bytes(&path, fixture);

        let loaded = load(&path).expect("typed load decodes escaped keys");
        assert_eq!(loaded.token, RevisionToken::json_v2(17));
        assert_eq!(loaded.settings.get_int(catalog::FIELD_INNER_GAP), Some(9));
        assert_eq!(loaded.settings.shortcuts.profile, ShortcutProfile::Sway);

        // Ordinary save preserves the escaped-key shortcuts value verbatim.
        let mut draft = loaded.settings.ordinary_draft();
        draft.set_int(catalog::FIELD_INNER_GAP, 10).expect("valid");
        let token = save_ordinary(&path, &loaded.token, &draft).expect("ordinary save");
        assert_eq!(token, RevisionToken::json_v2(18));
        let text = String::from_utf8(fs::read(&path).expect("read saved")).expect("utf8");
        assert!(
            text.contains(r#"{"profile":"sway","future-key":[ 1, 2 ]}"#),
            "escaped shortcuts value preserved byte-for-byte:\n{text}"
        );
        let persisted: serde_json::Value = serde_json::from_str(&text).expect("saved json");
        assert_eq!(persisted["revision"], json!(18));
        assert_eq!(persisted["gaps"]["inner"], json!(10));
        assert_eq!(persisted["shortcuts"]["profile"], json!("sway"));
        assert_eq!(persisted["shortcuts"]["future-key"], json!([1, 2]));
        assert!(
            text.contains(r#""future": { "x": 17 }"#),
            "ordinary save preserves non-catalog sections verbatim:\n{text}"
        );

        // Shortcut lane on the same fixture preserves the gaps raw section.
        write_bytes(&path, fixture);
        let loaded = load(&path).expect("reload fixture");
        let shortcuts = ShortcutSettings {
            profile: ShortcutProfile::Hyprland,
            ..ShortcutSettings::default()
        };
        let token = save_shortcuts(&path, &loaded.token, &shortcuts).expect("shortcut save");
        assert_eq!(token, RevisionToken::json_v2(18));
        let text = String::from_utf8(fs::read(&path).expect("read saved")).expect("utf8");
        assert!(
            text.contains(r#""gaps": {"inner":9}"#),
            "ordinary section preserved verbatim by the shortcut lane:\n{text}"
        );
        let persisted: serde_json::Value = serde_json::from_str(&text).expect("saved json");
        assert_eq!(persisted["shortcuts"]["profile"], json!("hyprland"));
        assert_eq!(persisted["gaps"]["inner"], json!(9));

        // Reset sees a valid document: current+1 under a .reset. backup
        // holding the exact fixture bytes, never corrupt revision 1.
        write_bytes(&path, fixture);
        let reset = backup_and_reset(&path).expect("valid reset");
        assert_eq!(reset.token, RevisionToken::json_v2(18));
        let reported = reset.backup_path.expect("backup reported");
        assert_backup_name(
            reported
                .file_name()
                .expect("backup name")
                .to_str()
                .expect("utf8"),
            "reset",
        );
        assert_eq!(
            fs::read(&reported).expect("read backup"),
            fixture,
            "reset backup holds the exact escaped-key bytes"
        );
    }
}
