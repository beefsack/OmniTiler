//! Atomic, single-writer persistence for the portable settings document.
//!
//! The settings file is owned by one writer at a time; this module deliberately
//! has no cross-process lock. Saves read the persisted revision, refuse a
//! structurally unreadable/unknown envelope, increment the revision, and
//! replace the file with a unique same-directory temporary followed by an
//! atomic rename. Concurrent writers are outside the contract.
//!
//! Ordinary saves are also the repair path for documents that parsed with
//! per-leaf refusals: valid leaves survive, refused leaves keep the supplied
//! defaults, and the next save writes a clean document with a fresh revision.
//! Only structurally corrupt, oversized, or unknown-version files block a save.
//!
//! Saves refuse to emit a document larger than the same [`MAX_SETTINGS_BYTES`]
//! load bound, so this module never writes a file it would refuse to read.
//!
//! Backup & Reset is intentionally narrower: it acts only on a structurally
//! corrupt file whose envelope cannot be interpreted. A valid v2 document
//! (even one with leaf refusals), an oversized file, an unknown version, or an
//! unreadable file returns [`SettingsStoreError::NotCorrupt`] or a load error
//! and is never moved or overwritten. The classified bytes are written and
//! synced as a private temporary first, then committed without clobbering to a
//! sibling named `settings.json.corrupt.<unix-seconds>[.<n>].bak`; the Unix
//! backup directory is synced before the destructive replacement. The committed
//! backup path is returned in [`LoadedSettings::backup_path`].

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::shortcuts::HostPlatform;

use crate::schema_v2::{
    DocumentError, ParsedDocument, PortableSettingsV2, SettingsRefusal, document_bytes,
    parse_document,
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
    /// Persisted revision; 0 for [`SettingsSource::Missing`].
    pub revision: u64,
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
    /// Backup & Reset was asked to act on a sound v2 document.
    NotCorrupt { path: PathBuf },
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
            Self::NotCorrupt { path } => write!(
                f,
                "settings {} are a valid v2 document; refusing Backup & Reset",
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
            | Self::NotCorrupt { .. }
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
    match read_document(path, defaults)? {
        ExistingDocument::Missing => Ok(LoadedSettings {
            settings: host_seed(defaults),
            revision: 0,
            source: SettingsSource::Missing,
            refusals: Vec::new(),
            backup_path: None,
        }),
        ExistingDocument::Parsed(parsed) => Ok(LoadedSettings {
            settings: parsed.settings,
            revision: parsed.revision,
            source: SettingsSource::Existing,
            refusals: parsed.refusals,
            backup_path: None,
        }),
        ExistingDocument::Corrupt { reason, .. } => Err(SettingsLoadError::Corrupt {
            path: path.to_path_buf(),
            reason,
        }),
    }
}

/// Load with platform-aware shortcut defaults for missing sections.
pub fn load_for_host(path: &Path, host: HostPlatform) -> Result<LoadedSettings, SettingsLoadError> {
    load_with_defaults(path, &PortableSettingsV2::platform_default(host))
}

/// Validate `draft`, read the persisted revision, increment it, and atomically
/// replace the document. Returns the newly persisted revision.
///
/// A sound v2 file with leaf refusals is saveable: the draft's validated values
/// (defaults for previously refused leaves) become the clean replacement.
/// Missing files start at revision 1. Structurally corrupt, oversized, or
/// unknown-version files refuse the save and remain byte-for-byte unchanged.
pub fn save(path: &Path, draft: &PortableSettingsV2) -> Result<u64, SettingsStoreError> {
    let refusals = draft.validate();
    if !refusals.is_empty() {
        return Err(SettingsStoreError::InvalidDraft { refusals });
    }
    let current = load(path).map_err(SettingsStoreError::Load)?;
    let revision = current
        .revision
        .checked_add(1)
        .ok_or(SettingsStoreError::RevisionExhausted)?;
    write_document(path, draft, revision)?;
    Ok(revision)
}

/// Restore & Reset with schema defaults.
pub fn backup_and_reset_corrupt(path: &Path) -> Result<LoadedSettings, SettingsStoreError> {
    backup_and_reset_corrupt_with(path, &PortableSettingsV2::default())
}

/// Restore & Reset with platform-aware shortcut defaults.
pub fn backup_and_reset_corrupt_for_host(
    path: &Path,
    host: HostPlatform,
) -> Result<LoadedSettings, SettingsStoreError> {
    backup_and_reset_corrupt_with(path, &PortableSettingsV2::platform_default(host))
}

/// Back up a structurally corrupt original, then write `replacement` at
/// revision 1. Returns the committed backup path in
/// [`LoadedSettings::backup_path`].
///
/// The source is read once under [`MAX_SETTINGS_BYTES`]; those exact classified
/// bytes become the backup, so the backup cannot capture a later file and never
/// performs an unbounded copy. A sound v2 document (including one with leaf
/// refusals) is never modified; it returns [`SettingsStoreError::NotCorrupt`].
/// Oversized, unknown-version, and unreadable files are preserved exactly: the
/// version cannot be classified safely, so they return a load error without a
/// backup or replacement.
pub fn backup_and_reset_corrupt_with(
    path: &Path,
    replacement: &PortableSettingsV2,
) -> Result<LoadedSettings, SettingsStoreError> {
    let refusals = replacement.validate();
    if !refusals.is_empty() {
        return Err(SettingsStoreError::InvalidDraft { refusals });
    }
    let bytes = match read_document(path, &PortableSettingsV2::default())
        .map_err(SettingsStoreError::Load)?
    {
        ExistingDocument::Corrupt { bytes, .. } => bytes,
        ExistingDocument::Missing | ExistingDocument::Parsed(_) => {
            return Err(SettingsStoreError::NotCorrupt {
                path: path.to_path_buf(),
            });
        }
    };
    #[cfg(test)]
    test_seam::after_corrupt_classification(path);

    let backup_path = backup_original(path, &bytes)?;
    write_document(path, replacement, 1)?;
    Ok(LoadedSettings {
        settings: replacement.clone(),
        revision: 1,
        source: SettingsSource::Existing,
        refusals: Vec::new(),
        backup_path: Some(backup_path),
    })
}

// ---------------------------------------------------------------------------
// Reading
// ---------------------------------------------------------------------------

fn host_seed(defaults: &PortableSettingsV2) -> PortableSettingsV2 {
    PortableSettingsV2::with_shortcuts(defaults.shortcuts.clone())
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

/// One bounded read plus its document classification. A corrupt result keeps
/// the exact bytes that were classified so Backup & Reset can persist them
/// without reopening the source.
enum ExistingDocument {
    Missing,
    Parsed(ParsedDocument),
    Corrupt { bytes: Vec<u8>, reason: String },
}

fn read_document(
    path: &Path,
    defaults: &PortableSettingsV2,
) -> Result<ExistingDocument, SettingsLoadError> {
    let Some(bytes) = read_existing(path)? else {
        return Ok(ExistingDocument::Missing);
    };
    match parse_document(&bytes, defaults) {
        Ok(parsed) => Ok(ExistingDocument::Parsed(parsed)),
        Err(DocumentError::Corrupt(reason)) => Ok(ExistingDocument::Corrupt { bytes, reason }),
        Err(DocumentError::UnknownVersion(version)) => Err(SettingsLoadError::UnknownVersion {
            path: path.to_path_buf(),
            version,
        }),
    }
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
    let size = bytes.len() as u64;
    if size > MAX_SETTINGS_BYTES {
        return Err(SettingsStoreError::DocumentTooLarge {
            path: path.to_path_buf(),
            size,
            limit: MAX_SETTINGS_BYTES,
        });
    }
    write_atomic(path, &bytes).map_err(|source| SettingsStoreError::Io {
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

fn backup_original(path: &Path, bytes: &[u8]) -> Result<PathBuf, SettingsStoreError> {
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
        let candidate = parent.join(backup_name(file_name, stamp, attempt));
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

fn backup_name(file_name: &std::ffi::OsStr, stamp: u64, attempt: u32) -> String {
    let file_name = file_name.to_string_lossy();
    if attempt == 0 {
        format!("{file_name}.corrupt.{stamp}.bak")
    } else {
        format!("{file_name}.corrupt.{stamp}.{attempt}.bak")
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

    fn backups(dir: &tempfile::TempDir) -> Vec<(String, Vec<u8>)> {
        let mut found = Vec::new();
        for entry in fs::read_dir(dir.path()).expect("read temp dir") {
            let entry = entry.expect("dir entry");
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with("settings.json.corrupt.") && name.ends_with(".bak") {
                found.push((name, fs::read(entry.path()).expect("read backup contents")));
            }
        }
        found.sort_by(|left, right| left.0.cmp(&right.0));
        found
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
        assert_eq!(loaded.revision, 0);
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
    fn save_then_load_round_trips_values_and_monotonic_revisions() {
        let dir = tempdir();
        let path = settings_path(&dir);
        let mut draft = PortableSettingsV2::platform_default(HostPlatform::MacOs);
        draft.set_int(catalog::FIELD_INNER_GAP, 12).expect("valid");
        draft
            .set_text(catalog::FIELD_WORKSPACE_MODE, "shared")
            .expect("valid");
        draft.shortcuts.overrides.insert(
            ActionId::FocusLeft,
            vec![Chord::parse("Primary+H").expect("chord")],
        );

        assert_eq!(save(&path, &draft).expect("first save"), 1);
        let first = load_for_host(&path, HostPlatform::MacOs).expect("load");
        assert_eq!(first.revision, 1);
        assert_eq!(first.source, SettingsSource::Existing);
        assert!(!first.has_refusals());
        assert_eq!(first.settings, draft);

        assert_eq!(save(&path, &draft).expect("second save"), 2);
        assert_eq!(save(&path, &draft).expect("third save"), 3);
        assert_eq!(
            load(&path).expect("load").revision,
            3,
            "revision is read from the persisted document, not memory"
        );
    }

    #[test]
    fn partial_refusals_do_not_block_save_and_the_next_save_repairs_them() {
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
        assert_eq!(loaded.revision, 4);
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
            save(&path, &loaded.settings).expect("save repairs refusals"),
            5
        );
        let repaired = load(&path).expect("repaired load");
        assert_eq!(repaired.revision, 5);
        assert!(repaired.refusals.is_empty());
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
        let error = save(&corrupt_path, &PortableSettingsV2::default()).expect_err("corrupt");
        assert!(matches!(
            error,
            SettingsStoreError::Load(SettingsLoadError::Corrupt { .. })
        ));
        assert_eq!(fs::read(&corrupt_path).expect("read"), corrupt.as_slice());

        let unknown_path = dir.path().join("unknown.json");
        let unknown = br#"{"version": 3, "revision": 9}"#;
        write_bytes(&unknown_path, unknown);
        let error = save(&unknown_path, &PortableSettingsV2::default()).expect_err("unknown");
        assert!(matches!(
            error,
            SettingsStoreError::Load(SettingsLoadError::UnknownVersion { version: 3, .. })
        ));
        assert_eq!(fs::read(&unknown_path).expect("read"), unknown.as_slice());
    }

    #[test]
    fn backup_and_reset_preserves_original_and_never_overwrites_backups() {
        let dir = tempdir();
        let path = settings_path(&dir);
        let first_original = b"{ corrupt one";
        write_bytes(&path, first_original);

        let reset = backup_and_reset_corrupt_for_host(&path, HostPlatform::MacOs).expect("reset");
        assert_eq!(reset.revision, 1);
        assert_eq!(reset.source, SettingsSource::Existing);
        assert!(reset.refusals.is_empty());
        assert_eq!(
            reset.settings.shortcuts.primary_modifier,
            PrimaryModifierRole::Control
        );
        let first_backups = backups(&dir);
        assert_eq!(first_backups.len(), 1);
        assert_eq!(first_backups[0].1, first_original.as_slice());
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
            backup_and_reset_corrupt_for_host(&path, HostPlatform::Windows).expect("reset again");
        let second_backups = backups(&dir);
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
    fn backup_uses_classified_bytes_when_source_changes_after_classification() {
        let dir = tempdir();
        let path = settings_path(&dir);
        let original = b"{ definitely corrupt";
        write_bytes(&path, original);
        let oversized = vec![b' '; usize::try_from(MAX_SETTINGS_BYTES).expect("fits") + 1];
        let _hook = test_seam::replace_after_classification(move |source| {
            fs::write(source, &oversized).expect("replace source after classification");
        });

        let reset = backup_and_reset_corrupt(&path).expect("reset");
        let backup_path = reset.backup_path.expect("reports committed backup");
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
        let error =
            backup_and_reset_corrupt(&path).expect_err("a directory cannot be read as a file");
        assert!(matches!(
            error,
            SettingsStoreError::Load(SettingsLoadError::Io { .. })
        ));
        assert!(path.is_dir(), "a failed read leaves the path untouched");
        assert!(backups(&dir).is_empty());
    }

    #[test]
    fn reset_refuses_valid_unknown_and_missing_documents() {
        let dir = tempdir();
        let valid_path = settings_path(&dir);
        save(&valid_path, &PortableSettingsV2::default()).expect("save valid");
        let before = fs::read(&valid_path).expect("read valid");
        let error = backup_and_reset_corrupt(&valid_path).expect_err("valid doc is not corrupt");
        assert!(matches!(error, SettingsStoreError::NotCorrupt { .. }));
        assert_eq!(
            fs::read(&valid_path).expect("read valid"),
            before.as_slice()
        );
        assert!(backups(&dir).is_empty());

        let refusal_path = dir.path().join("refusal.json");
        let refusal_doc = br#"{"version": 2, "revision": 6, "gaps": {"outer": 999}}"#;
        write_bytes(&refusal_path, refusal_doc);
        let error = backup_and_reset_corrupt(&refusal_path)
            .expect_err("a sound envelope with leaf refusals is not corrupt");
        assert!(matches!(error, SettingsStoreError::NotCorrupt { .. }));
        assert_eq!(
            fs::read(&refusal_path).expect("read refusal doc"),
            refusal_doc.as_slice(),
            "Backup & Reset must not discard valid siblings"
        );
        assert!(backups(&dir).is_empty());

        let unknown_path = dir.path().join("unknown.json");
        let unknown = br#"{"version": 99, "revision": 1}"#;
        write_bytes(&unknown_path, unknown);
        let error = backup_and_reset_corrupt(&unknown_path).expect_err("unknown refuses");
        assert!(matches!(
            error,
            SettingsStoreError::Load(SettingsLoadError::UnknownVersion { version: 99, .. })
        ));
        assert_eq!(fs::read(&unknown_path).expect("read"), unknown.as_slice());
        assert!(backups(&dir).is_empty());

        let missing_path = dir.path().join("missing.json");
        let error = backup_and_reset_corrupt(&missing_path).expect_err("missing is not corrupt");
        assert!(matches!(error, SettingsStoreError::NotCorrupt { .. }));
        assert!(!missing_path.exists());
    }

    #[test]
    fn invalid_shortcut_draft_is_refused_before_any_write() {
        use tiler_core::shortcuts::{KeyCode, ModifierMask};

        let dir = tempdir();
        let path = settings_path(&dir);
        let mut draft = PortableSettingsV2::default();
        draft.shortcuts.overrides.insert(
            ActionId::FocusLeft,
            vec![Chord {
                modifiers: ModifierMask::EMPTY,
                key: KeyCode::KeyG,
            }],
        );
        let error = save(&path, &draft).expect_err("bare letter is not a valid binding");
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
        let mut draft = PortableSettingsV2::default();
        draft
            .set_float(catalog::FIELD_BORDER_WIDTH, 4.5)
            .expect("valid");
        save(&path, &draft).expect("first save");
        save(&path, &draft).expect("replace save");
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
        let error = save(&path, &PortableSettingsV2::default()).expect_err("save refuses");
        assert!(matches!(
            error,
            SettingsStoreError::Load(SettingsLoadError::TooLarge { .. })
        ));
        let error = backup_and_reset_corrupt(&path).expect_err("reset refuses oversized file");
        assert!(matches!(
            error,
            SettingsStoreError::Load(SettingsLoadError::TooLarge { .. })
        ));
        assert!(backups(&dir).is_empty());
        assert_eq!(
            fs::read(&path).expect("read oversized").len() as u64,
            MAX_SETTINGS_BYTES + 1,
            "oversized original is preserved"
        );
    }

    #[test]
    fn save_refuses_documents_beyond_the_load_limit() {
        let dir = tempdir();
        let path = settings_path(&dir);
        let mut draft = PortableSettingsV2::default();
        let chord = Chord::parse("Primary+Ctrl+Alt+Shift+F24").expect("test chord is canonical");
        draft
            .shortcuts
            .overrides
            .insert(ActionId::FocusLeft, vec![chord; 40_000]);
        let error = save(&path, &draft).expect_err("encoded document exceeds the load bound");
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
        assert_eq!(loaded.revision, 2);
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
}
