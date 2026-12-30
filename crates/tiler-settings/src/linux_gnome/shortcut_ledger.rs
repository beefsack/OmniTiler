//! Per-ledger lock, typed foreign holders and conditional restore for
//! GNOME shortcut preimages (GN2).
//!
//! The durable store remains the shared safe-Rust
//! [`ShortcutPreimageLedger`] over `Vec<String>` values at
//! `$XDG_CONFIG_HOME/omnitiler/gnome-shortcut-preimage.json`. This module
//! adds the operating discipline around it:
//!
//! * **Cross-process coordination.** Backend Apply, the broker restore
//!   route and the login-time orphan check run in different processes,
//!   so every operation here goes through
//!   [`LockedGnomeShortcutLedger::open`], which takes an OS lock on the
//!   stable sibling `gnome-shortcut-preimage.lock` file before the
//!   ledger is opened and holds it for the whole transaction. The lock
//!   file is created owner-only (`0600`), never truncated and never
//!   unlinked (unlinking would let a second process lock a fresh inode
//!   while the first still holds the old one). Acquisition is
//!   non-blocking: a held lock refuses with zero writes instead of
//!   waiting or stealing, mirroring the macOS transaction-lock
//!   convention in `desktop_shortcuts.rs`.
//! * **Typed foreign keys.** Writes are confined to the five stock
//!   schemas in [`ALLOWLISTED_SCHEMAS`], encoded in the ledger as
//!   `"<schema>/<key>"`. Arbitrary schemas and relocatable
//!   (`"<schema>:/path"`) targets are refused before any host access.
//! * **Ownership gate.** Long-lived callers (the broker) hold a receipt
//!   that can go stale while waiting on the lock or on `gsettings`
//!   reads, so every operation takes a `gate: &dyn Fn() -> bool` that
//!   is checked on entry (after the lock) and again just before each
//!   actual foreign write, after the fresh read. A false gate is a
//!   refusal with zero writes for that key, never a success.
//! * **No discovery for foreign restore.** Stock foreign schemas are
//!   compiled into the system schemas, so production restore and login
//!   recovery use a system-default store and never require the OmniTiler
//!   extension schema to be installed or discoverable: a removed
//!   installer with an orphaned ledger is exactly the recovery case.
//!   Injected stores (tests, compiled fixtures) keep their own
//!   `--schemadir` discovery.
//! * **Empty means untouched.** A missing or empty ledger short-circuits
//!   before any store is built or queried: no Shell activation and no
//!   foreign GSettings reads happen when there is nothing to restore.
//!
//! Residual risks carried over from GN2 are unchanged: restoring a
//! schema default writes it back as an explicit equivalent vector (the
//! effective value is identical, the explicitness is not), and the
//! read-compare-write sequence has no native compare-and-swap, so an
//! edit landing between the fresh read and the write is detected only
//! by the verified read-back.
//!
//! The path logic lives here as the single copy; the broker's earlier
//! duplicate in `planner_service/shortcut_preimage.rs` is superseded
//! by [`gnome_shortcut_preimage_path`].

use std::fmt;
use std::fs::{File, OpenOptions};
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::preimage_ledger::{
    PreimageLedgerError, PrepareOutcome, RestorePlanEntry, ShortcutPreimageLedger,
};

use super::{
    GNOME_EXTENSION_UUID, GnomeSettingsError, GnomeSettingsStore, ProcessRunner, SchemaLocation,
};

pub(super) const GNOME_SHORTCUT_PREIMAGE_FILE: &str = "gnome-shortcut-preimage.json";

/// Production ledger path:
/// `$XDG_CONFIG_HOME/omnitiler/gnome-shortcut-preimage.json`, falling
/// back to `$HOME/.config/...`. `None` when neither variable names a
/// non-empty directory (there is then no ledger to consult).
pub fn gnome_shortcut_preimage_path() -> Option<PathBuf> {
    super::config_dir_from_process().map(|dir| dir.join(GNOME_SHORTCUT_PREIMAGE_FILE))
}

#[cfg(test)]
fn gnome_shortcut_preimage_path_for(
    xdg_config_home: Option<&str>,
    home: Option<&str>,
) -> Option<PathBuf> {
    use std::ffi::OsStr;
    super::config_dir_for(xdg_config_home.map(OsStr::new), home.map(OsStr::new))
        .map(|dir| dir.join(GNOME_SHORTCUT_PREIMAGE_FILE))
}

/// Stable sibling lock file for a ledger path
/// (`gnome-shortcut-preimage.json` -> `gnome-shortcut-preimage.lock`).
/// The lock file is never truncated or unlinked.
#[must_use]
pub fn shortcut_ledger_lock_path(ledger_path: &Path) -> PathBuf {
    ledger_path.with_extension("lock")
}

/// The only schemas this module will ever write: the five stock GNOME
/// shortcut holders (catalog conflict schemas). Optional distro
/// schemas such as `org.gnome.shell.extensions.tiling-assistant` are
/// deliberately excluded, as is every other schema id.
pub const ALLOWLISTED_SCHEMAS: [&str; 5] = [
    "org.gnome.mutter.keybindings",
    "org.gnome.mutter.wayland.keybindings",
    "org.gnome.desktop.wm.keybindings",
    "org.gnome.shell.keybindings",
    "org.gnome.settings-daemon.plugins.media-keys",
];

/// Schema read (never written through the ledger) that persists which
/// extensions GNOME Shell loads. Used read-only for the login-time
/// disabled proof.
const SHELL_SCHEMA_ID: &str = "org.gnome.shell";
const ENABLED_EXTENSIONS_KEY: &str = "enabled-extensions";
const DISABLED_EXTENSIONS_KEY: &str = "disabled-extensions";
const DISABLE_USER_EXTENSIONS_KEY: &str = "disable-user-extensions";

/// One validated foreign shortcut holder: an allowlisted stock schema
/// plus one GSettings key name. The ledger key is `"<schema>/<key>"`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ForeignShortcutKey {
    schema_id: String,
    key: String,
}

impl ForeignShortcutKey {
    /// Validate one `(schema, key)` pair against the allowlist and the
    /// GSettings key grammar (lower-case ASCII letter first, then
    /// lower-case letters, digits and hyphens, never ending in a
    /// hyphen). Relocatable targets (`"<schema>:/path"`), wildcard or
    /// path-bearing schema ids and arbitrary schemas are refused.
    pub fn new(schema_id: &str, key: &str) -> Result<Self, ShortcutLedgerError> {
        if !ALLOWLISTED_SCHEMAS.contains(&schema_id) {
            return Err(ShortcutLedgerError::InvalidLedgerKey {
                detail: format!("schema {schema_id:?} is not an allowlisted stock shortcut schema"),
            });
        }
        validate_key_name(key)?;
        Ok(Self {
            schema_id: schema_id.to_owned(),
            key: key.to_owned(),
        })
    }

    /// Parse a ledger key in `"<schema>/<key>"` form. The schema half
    /// must be allowlisted exactly, so relocatable spellings containing
    /// `:` or further `/` segments in the key half are refused.
    pub fn parse_ledger_key(ledger_key: &str) -> Result<Self, ShortcutLedgerError> {
        let Some((schema_id, key)) = ledger_key.split_once('/') else {
            return Err(ShortcutLedgerError::InvalidLedgerKey {
                detail: format!("ledger key {ledger_key:?} is not in <schema>/<key> form"),
            });
        };
        Self::new(schema_id, key)
    }

    /// Ledger key string for this holder.
    #[must_use]
    pub fn ledger_key(&self) -> String {
        format!("{}/{}", self.schema_id, self.key)
    }

    #[must_use]
    pub fn schema_id(&self) -> &str {
        &self.schema_id
    }

    #[must_use]
    pub fn key(&self) -> &str {
        &self.key
    }
}

fn validate_key_name(key: &str) -> Result<(), ShortcutLedgerError> {
    let invalid = |detail: &str| ShortcutLedgerError::InvalidLedgerKey {
        detail: format!("GSettings key {key:?}: {detail}"),
    };
    let mut chars = key.chars();
    match chars.next() {
        Some(first) if first.is_ascii_lowercase() => {}
        _ => return Err(invalid("must start with a lower-case letter")),
    }
    if key.ends_with('-') {
        return Err(invalid("must not end with a hyphen"));
    }
    if !key
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    {
        return Err(invalid(
            "only lower-case letters, digits and hyphens are allowed",
        ));
    }
    Ok(())
}

/// What one conditional restore of one holder did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestoreOneOutcome {
    /// The recorded original was written and verified by read-back;
    /// the ledger entry was removed durably.
    Restored,
    /// The host already held exactly the recorded original; the entry
    /// was removed durably with no write.
    AlreadyRestored,
    /// The host holds a value this entry does not own (a later external
    /// edit): nothing was written and the entry is retained.
    PreservedExternalEdit,
}

/// Aggregate outcome of [`LockedGnomeShortcutLedger::restore_all`].
/// Ledger keys are listed in sorted order. Preserved entries stay in
/// the ledger for a later retry or for the caller to surface.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RestoreAllOutcome {
    pub restored: Vec<String>,
    pub already_restored: Vec<String>,
    pub preserved: Vec<String>,
}

impl RestoreAllOutcome {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.restored.is_empty() && self.already_restored.is_empty() && self.preserved.is_empty()
    }

    /// Total entries examined (restored + already-restored + preserved).
    #[must_use]
    pub fn total(&self) -> usize {
        self.restored.len() + self.already_restored.len() + self.preserved.len()
    }
}

/// Positive proof about the persisted `org.gnome.shell` extension
/// configuration, derived without activating Shell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExtensionStateProof {
    /// The extension is provably disabled: it is in the disabled list
    /// (which takes precedence), user extensions are globally
    /// disabled, or a readable enabled list does not contain it.
    Disabled,
    /// The extension is in the readable enabled list (and in no
    /// disabling list): provably not disabled.
    Enabled,
    /// The persisted configuration could not be determined (unreadable
    /// or missing lists with no positive determination). Login-time
    /// recovery must fail closed on this.
    Unknown,
}

/// Derive [`ExtensionStateProof`] from the three persisted
/// `org.gnome.shell` values. `None` means that read failed or the key
/// is absent. Rules, in order: the disabled list wins over the enabled
/// list; `disable-user-extensions` is the global disable; presence in
/// a readable enabled list proves enabled; absence from a readable
/// enabled list (including the empty-schema-default list) is the
/// positive disabled proof; anything else is unknown.
#[must_use]
pub fn extension_state_proof(
    enabled_extensions: Option<&[String]>,
    disabled_extensions: Option<&[String]>,
    disable_user_extensions: Option<bool>,
) -> ExtensionStateProof {
    let is_ours = |list: &[String]| list.iter().any(|uuid| uuid == GNOME_EXTENSION_UUID);
    if disabled_extensions.is_some_and(is_ours) {
        return ExtensionStateProof::Disabled;
    }
    if disable_user_extensions == Some(true) {
        return ExtensionStateProof::Disabled;
    }
    match enabled_extensions {
        Some(list) if is_ours(list) => ExtensionStateProof::Enabled,
        Some(_) => ExtensionStateProof::Disabled,
        None => ExtensionStateProof::Unknown,
    }
}

/// Login-time recovery decision from ledger emptiness and the
/// extension-state proof. An empty ledger decides first so the caller
/// never queries Shell or foreign GSettings for nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoginRecoveryDecision {
    /// Nothing is recorded: do nothing (and query nothing).
    EmptyLedger,
    /// Non-empty ledger and the extension is provably disabled:
    /// restore orphans conditionally.
    RestoreOrphans,
    /// The extension is enabled; leaving the ledger for the broker /
    /// extension re-apply path is correct.
    ExtensionEnabled,
    /// State unknown: fail closed, restore nothing, retain entries.
    UnknownFailClosed,
}

#[must_use]
pub fn login_recovery_decision(
    ledger_is_empty: bool,
    proof: ExtensionStateProof,
) -> LoginRecoveryDecision {
    if ledger_is_empty {
        return LoginRecoveryDecision::EmptyLedger;
    }
    match proof {
        ExtensionStateProof::Disabled => LoginRecoveryDecision::RestoreOrphans,
        ExtensionStateProof::Enabled => LoginRecoveryDecision::ExtensionEnabled,
        ExtensionStateProof::Unknown => LoginRecoveryDecision::UnknownFailClosed,
    }
}

/// What [`recover_orphaned_shortcuts`] decided and did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecoverOutcome {
    /// No ledger path derivable, or the ledger is missing/empty.
    /// No Shell or foreign GSettings query was made.
    EmptyLedger,
    /// The extension is enabled; nothing was restored.
    ExtensionEnabled,
    /// The persisted extension state could not be proven disabled
    /// (unreadable, or the gate re-read stopped proving it): nothing
    /// was written and entries are retained.
    ExtensionStateUnknown,
    /// Orphans were conditionally restored; see the per-key outcome
    /// (preserved external edits stay recorded).
    Restored(RestoreAllOutcome),
}

/// One holder whose host read or write failed during a restore sweep.
/// Its preimage is retained in the ledger; later holders were still
/// attempted unless a fail-closed error stopped the sweep first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HolderRestoreFailure {
    pub ledger_key: String,
    pub detail: String,
}

/// Failures of the locked GNOME shortcut ledger operations.
///
/// Structural ledger problems (corrupt, oversized, unknown-version,
/// unreadable) leave the on-disk ledger byte-for-byte unchanged and
/// propagate as [`Self::Ledger`]; host problems (failed `gsettings`
/// reads/writes, schema missing) propagate as [`Self::Settings`]. A
/// refused ownership gate or a held lock performs zero host writes for
/// the affected key and retains its entry.
#[derive(Debug)]
pub enum ShortcutLedgerError {
    /// Another process holds the ledger lock: refuse with zero
    /// writes, never wait or steal.
    LockHeld,
    /// The lock could not be established (symlink, non-regular file,
    /// permission or I/O failure): refuse before any ledger or host
    /// touch.
    LockRefused {
        detail: String,
    },
    /// The `(schema, key)` pair is not an allowlisted stock holder in
    /// GSettings key grammar.
    InvalidLedgerKey {
        detail: String,
    },
    /// The caller's `expected` value no longer matches the fresh host
    /// read (before durable prepare, or again at dispatch). Nothing was
    /// captured as a first-touch preimage and nothing was written for
    /// this key.
    ExpectedMismatch {
        detail: String,
    },
    /// The ownership gate reported that the caller no longer owns the
    /// host (stale broker receipt, or login config no longer proving
    /// the extension disabled). Refusal, zero writes for that key.
    OwnershipRefused,
    /// No production ledger path could be derived from the
    /// environment.
    NoLedgerPath,
    /// A restore sweep finished without full success: these holders'
    /// host reads or writes failed (for example a stock schema that
    /// disappeared in a distro upgrade). Their preimages are retained
    /// and independently owned later holders were still restored, but
    /// callers must not report the sweep as a full success.
    RestoreIncomplete {
        failures: Vec<HolderRestoreFailure>,
    },
    Ledger(PreimageLedgerError),
    Settings(GnomeSettingsError),
}

impl fmt::Display for ShortcutLedgerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::LockHeld => f.write_str(
                "another process holds the GNOME shortcut ledger lock; refusing with zero writes",
            ),
            Self::LockRefused { detail } => {
                write!(f, "GNOME shortcut ledger lock refused: {detail}")
            }
            Self::InvalidLedgerKey { detail } => {
                write!(f, "refusing invalid GNOME shortcut holder: {detail}")
            }
            Self::ExpectedMismatch { detail } => {
                write!(
                    f,
                    "GNOME shortcut value diverged from the expected snapshot: {detail}"
                )
            }
            Self::OwnershipRefused => f.write_str(
                "caller no longer owns the GNOME shortcut host; refusing with zero writes",
            ),
            Self::NoLedgerPath => {
                f.write_str("no GNOME shortcut ledger path derivable from the environment")
            }
            Self::RestoreIncomplete { failures } => {
                write!(
                    f,
                    "GNOME shortcut restore incomplete for {} holder(s): {}",
                    failures.len(),
                    failures
                        .iter()
                        .map(|failure| failure.ledger_key.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            }
            Self::Ledger(error) => error.fmt(f),
            Self::Settings(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for ShortcutLedgerError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Ledger(error) => Some(error),
            Self::Settings(error) => Some(error),
            _ => None,
        }
    }
}

impl From<PreimageLedgerError> for ShortcutLedgerError {
    fn from(error: PreimageLedgerError) -> Self {
        Self::Ledger(error)
    }
}

impl From<GnomeSettingsError> for ShortcutLedgerError {
    fn from(error: GnomeSettingsError) -> Self {
        Self::Settings(error)
    }
}

/// Held exclusive ledger lock, released on drop. The lock file itself
/// is left in place, untruncated, for the next opener.
#[derive(Debug)]
struct LedgerLock {
    file: File,
}

impl Drop for LedgerLock {
    fn drop(&mut self) {
        // `flock` belongs to the open file description: a child
        // spawned between open and exec holds a copy until it execs,
        // so close alone could leave the lock held after this holder
        // is gone. Explicit unlock releases it regardless; process
        // loss still releases via the OS.
        let _ = self.file.unlock();
    }
}

fn lock_refused(detail: String) -> ShortcutLedgerError {
    ShortcutLedgerError::LockRefused { detail }
}

/// Create the ledger parent directory owner-only when it is missing.
/// An existing directory is verified but its permissions are never
/// changed: it may be an arbitrary or shared parent, and chmodding it
/// to `0700` could break other owners or tools.
fn ensure_private_parent(parent: &Path) -> Result<(), ShortcutLedgerError> {
    match std::fs::metadata(parent) {
        Ok(meta) if meta.is_dir() => Ok(()),
        Ok(_) => Err(lock_refused(format!(
            "ledger parent {} is not a directory; refusing",
            parent.display()
        ))),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            // Created with its final mode in one step; nothing is
            // chmodded afterwards, and an existing parent (including
            // one a concurrent process just created) is left alone.
            let mut builder = std::fs::DirBuilder::new();
            builder.recursive(true);
            #[cfg(unix)]
            builder.mode(0o700);
            builder
                .create(parent)
                .map_err(|source| lock_refused(format!("ledger parent create: {source}")))?;
            Ok(())
        }
        Err(source) => Err(lock_refused(format!("ledger parent stat: {source}"))),
    }
}

fn try_lock_file(file: &File) -> Result<(), ShortcutLedgerError> {
    file.try_lock().map_err(|error| match error {
        std::fs::TryLockError::WouldBlock => ShortcutLedgerError::LockHeld,
        std::fs::TryLockError::Error(source) => lock_refused(format!("lock try_lock: {source}")),
    })
}

/// Acquire the exclusive lock for `ledger_path`'s sibling lock file.
/// Mirrors the macOS transaction-lock discipline over stable std
/// `File::try_lock` (non-blocking, no dependency), with one hardening
/// rule: an existing lock file is verified (symlink metadata, regular
/// file, owner-only mode, dev/ino identity after open) and locked
/// read-only, but never chmodded, truncated or unlinked; only a file
/// this call creates gets mode `0600`, via exclusive creation.
fn acquire_ledger_lock(ledger_path: &Path) -> Result<LedgerLock, ShortcutLedgerError> {
    let parent = match ledger_path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
        _ => PathBuf::from("."),
    };
    ensure_private_parent(&parent)?;
    let lock_path = shortcut_ledger_lock_path(ledger_path);
    // Decide from `symlink_metadata` before opening anything, so a
    // known FIFO (whose read-only open would block), symlink, device
    // or directory at the lock path is refused without ever opening it.
    let existing = match std::fs::symlink_metadata(&lock_path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            // New file: exclusive creation at mode 0600. `create_new`
            // fails rather than following or truncating anything a
            // concurrent process planted after the stat above; that
            // race refuses (fail closed) and the next caller takes the
            // existing-file path. The mode can only be narrowed by
            // umask, so the result is always owner-only.
            let mut options = OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            options.mode(0o600);
            let file = options
                .open(&lock_path)
                .map_err(|source| lock_refused(format!("lock create: {source}")))?;
            try_lock_file(&file)?;
            return Ok(LedgerLock { file });
        }
        Err(source) => return Err(lock_refused(format!("lock stat: {source}"))),
    };
    if existing.file_type().is_symlink() {
        return Err(lock_refused(format!(
            "lock path {} is a symlink; refusing",
            lock_path.display()
        )));
    }
    if !existing.is_file() {
        return Err(lock_refused(format!(
            "lock path {} is not a regular file; refusing",
            lock_path.display()
        )));
    }
    // Existing files are never chmodded: a lock file that is not
    // already owner-only is refused as non-private instead of being
    // mutated (chmod through an opened fd could hit a foreign inode
    // after a symlink/path swap).
    #[cfg(unix)]
    if existing.permissions().mode() & 0o077 != 0 {
        return Err(lock_refused(format!(
            "existing lock path {} is not owner-only; refusing",
            lock_path.display()
        )));
    }
    // Open read-only: no create, no truncate, no write permission
    // needed, and no way to mutate the file through this fd. Linux
    // `flock` grants `LOCK_EX` on an `O_RDONLY` descriptor; a
    // filesystem that refuses that surfaces as a try_lock error and
    // fails closed below.
    let file = OpenOptions::new()
        .read(true)
        .open(&lock_path)
        .map_err(|source| lock_refused(format!("lock open: {source}")))?;
    let opened = file
        .metadata()
        .map_err(|source| lock_refused(format!("lock fstat: {source}")))?;
    if !opened.is_file() {
        return Err(lock_refused(format!(
            "lock path {} is not a regular file; refusing",
            lock_path.display()
        )));
    }
    // Before locking, prove the opened file is the very inode the
    // pre-open stat described. A swap to a symlink or a different
    // regular file in between shows up as a dev/ino mismatch.
    #[cfg(target_os = "linux")]
    if opened.dev() != existing.dev() || opened.ino() != existing.ino() {
        return Err(lock_refused(format!(
            "lock path {} changed during open; refusing",
            lock_path.display()
        )));
    }
    try_lock_file(&file)?;
    Ok(LedgerLock { file })
}

/// Ledger opened under its cross-process lock. While this value lives,
/// no other backend, broker or login process can open the same ledger,
/// so the read/prepare/write/confirm sequences below are atomic with
/// respect to every cooperating writer.
#[derive(Debug)]
pub struct LockedGnomeShortcutLedger {
    _lock: LedgerLock,
    ledger: ShortcutPreimageLedger<Vec<String>>,
}

impl LockedGnomeShortcutLedger {
    /// Take the sibling lock for `path`, then open the ledger under
    /// it. A missing ledger file opens empty and creates nothing (the
    /// lock file is created); a corrupt, oversized or unknown-version
    /// file refuses and is left byte-for-byte unchanged.
    pub fn open(path: impl Into<PathBuf>) -> Result<Self, ShortcutLedgerError> {
        let path = path.into();
        let lock = acquire_ledger_lock(&path)?;
        let ledger = ShortcutPreimageLedger::open(&path)?;
        Ok(Self {
            _lock: lock,
            ledger,
        })
    }

    /// The underlying ledger (read-only inspection; mutate only
    /// through the operations below so lock/gate discipline holds).
    #[must_use]
    pub fn ledger(&self) -> &ShortcutPreimageLedger<Vec<String>> {
        &self.ledger
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.ledger.entries().is_empty()
    }

    /// Apply one holder: write `intended` (the unit-stripped vector
    /// the caller computed) after durably preparing it.
    ///
    /// Sequence, all under the lock: gate check on entry; fresh read,
    /// which must exactly equal the caller's `expected` snapshot
    /// value — a mismatch refuses with [`ShortcutLedgerError::ExpectedMismatch`]
    /// *before* prepare, so a later unapproved value is never captured
    /// as a first-touch preimage and an obsolete planned vector is
    /// never dispatched over it; gate check again; durable
    /// `prepare(expected, intended)` (which itself refuses drift over
    /// an existing entry); gate check again; a second fresh read that
    /// must still equal `expected` (no divergence at dispatch); gate
    /// check again; verified write; and `record_applied` only on exact
    /// read-back. Only the already-dispatched write, its verification,
    /// and `record_applied` stay together without an intervening gate
    /// check. On re-apply after a crash or a broker re-enable, pass
    /// the entry's settled or pending value as `expected`, never a
    /// newly discovered host value.
    ///
    /// Returns the ledger prepare outcome once the write is verified.
    pub fn apply_one(
        &mut self,
        target: &ForeignShortcutKey,
        expected: &[String],
        intended: &[String],
        store: &GnomeSettingsStore,
        env: &[(String, String)],
        gate: &dyn Fn() -> bool,
    ) -> Result<PrepareOutcome, ShortcutLedgerError> {
        if !gate() {
            return Err(ShortcutLedgerError::OwnershipRefused);
        }
        let ledger_key = target.ledger_key();
        let fresh = store.get_strv(target.schema_id(), target.key(), env)?;
        if fresh.as_slice() != expected {
            return Err(ShortcutLedgerError::ExpectedMismatch {
                detail: format!(
                    "{ledger_key}: fresh read {fresh:?} does not equal the caller snapshot {expected:?}; refusing to prepare or write"
                ),
            });
        }
        if !gate() {
            return Err(ShortcutLedgerError::OwnershipRefused);
        }
        let outcome = self
            .ledger
            .prepare(ledger_key.clone(), fresh.clone(), intended.to_vec())?;
        if !gate() {
            return Err(ShortcutLedgerError::OwnershipRefused);
        }
        let at_dispatch = store.get_strv(target.schema_id(), target.key(), env)?;
        if at_dispatch.as_slice() != expected {
            return Err(ShortcutLedgerError::ExpectedMismatch {
                detail: format!(
                    "{ledger_key}: value changed between prepare and dispatch (read {at_dispatch:?}, expected {expected:?}); refusing to write"
                ),
            });
        }
        if !gate() {
            return Err(ShortcutLedgerError::OwnershipRefused);
        }
        store.set_strv_verified(target.schema_id(), target.key(), intended, env)?;
        self.ledger.record_applied(&ledger_key, intended.to_vec())?;
        Ok(outcome)
    }

    /// Settle a pending apply in place when the host already holds
    /// exactly its pending intended value (the write landed and only
    /// settling was lost): persists the settled state with no native
    /// write. Any other current value settles nothing. Returns
    /// whether the entry was settled by this call. The gate is
    /// consulted immediately before the ledger write: a superseded
    /// caller leaves the entry pending for whoever owns the host
    /// next, rather than completing a mutation under a stale order.
    pub fn settle_pending_at_current(
        &mut self,
        target: &ForeignShortcutKey,
        current: &[String],
        gate: &dyn Fn() -> bool,
    ) -> Result<bool, ShortcutLedgerError> {
        let ledger_key = target.ledger_key();
        let at_intended = self.ledger.get(&ledger_key).is_some_and(|entry| {
            entry
                .pending_intended()
                .is_some_and(|intended| intended.as_slice() == current)
        });
        if !at_intended {
            return Ok(false);
        }
        if !gate() {
            return Err(ShortcutLedgerError::OwnershipRefused);
        }
        self.ledger.record_applied(&ledger_key, current.to_vec())?;
        Ok(true)
    }

    #[cfg(test)]
    fn restore_one(
        &mut self,
        target: &ForeignShortcutKey,
        store: &GnomeSettingsStore,
        env: &[(String, String)],
        gate: &dyn Fn() -> bool,
    ) -> Result<RestoreOneOutcome, ShortcutLedgerError> {
        let ledger_key = target.ledger_key();
        if self.ledger.get(&ledger_key).is_none() {
            return Err(PreimageLedgerError::UnknownKey { key: ledger_key }.into());
        }
        if !gate() {
            return Err(ShortcutLedgerError::OwnershipRefused);
        }
        self.restore_one_locked(&ledger_key, target, store, env, gate)
    }

    /// Conditionally restore every recorded holder, in ledger-key
    /// order. An empty ledger returns an empty outcome with zero host
    /// queries. Each holder is freshly read and restored only from a
    /// value the ledger owns; external edits are preserved, retained
    /// and reported.
    ///
    /// Failure policy: a failed host read or write for one holder
    /// (for example a stock schema that disappeared in a distro
    /// upgrade) retains that holder's preimage, is collected, and the
    /// sweep continues with later, independently owned holders; the
    /// sweep then surfaces
    /// [`ShortcutLedgerError::RestoreIncomplete`] instead of reporting
    /// full success. Lost gate authority, ledger durability errors,
    /// host type errors and corrupt ledger keys stop the sweep
    /// immediately and propagate (fail closed - no authority to
    /// proceed); holders already restored stay restored.
    pub fn restore_all(
        &mut self,
        store: &GnomeSettingsStore,
        env: &[(String, String)],
        gate: &dyn Fn() -> bool,
    ) -> Result<RestoreAllOutcome, ShortcutLedgerError> {
        if self.is_empty() {
            return Ok(RestoreAllOutcome::default());
        }
        if !gate() {
            return Err(ShortcutLedgerError::OwnershipRefused);
        }
        let ledger_keys: Vec<String> = self.ledger.entries().keys().cloned().collect();
        self.restore_keys(&ledger_keys, store, env, gate)
    }

    /// Conditionally restore only `ledger_keys`, in the order given,
    /// with the same per-holder failure policy as [`Self::restore_all`].
    /// Entries not listed are neither read nor written and stay in
    /// the ledger untouched. This serves the explicit backend Restore,
    /// whose preview may have marked some holders unreadable: those
    /// keys are excluded here even if they become readable again
    /// before the sweep, so a preview promise to preserve them is
    /// never broken by the sweep's own fresh reads. Automatic and
    /// uninstall restore keep using [`Self::restore_all`] unchanged.
    pub(super) fn restore_selected(
        &mut self,
        ledger_keys: &[String],
        store: &GnomeSettingsStore,
        env: &[(String, String)],
        gate: &dyn Fn() -> bool,
    ) -> Result<RestoreAllOutcome, ShortcutLedgerError> {
        if ledger_keys.is_empty() {
            return Ok(RestoreAllOutcome::default());
        }
        if !gate() {
            return Err(ShortcutLedgerError::OwnershipRefused);
        }
        self.restore_keys(ledger_keys, store, env, gate)
    }

    fn restore_keys(
        &mut self,
        ledger_keys: &[String],
        store: &GnomeSettingsStore,
        env: &[(String, String)],
        gate: &dyn Fn() -> bool,
    ) -> Result<RestoreAllOutcome, ShortcutLedgerError> {
        let mut outcome = RestoreAllOutcome::default();
        let mut failures: Vec<HolderRestoreFailure> = Vec::new();
        for ledger_key in ledger_keys {
            // A corrupt ledger key is structural damage, not a holder
            // failure: fail closed before touching any later holder.
            let target = ForeignShortcutKey::parse_ledger_key(ledger_key)?;
            match self.restore_one_locked(ledger_key, &target, store, env, gate) {
                Ok(RestoreOneOutcome::Restored) => outcome.restored.push(ledger_key.clone()),
                Ok(RestoreOneOutcome::AlreadyRestored) => {
                    outcome.already_restored.push(ledger_key.clone());
                }
                Ok(RestoreOneOutcome::PreservedExternalEdit) => {
                    outcome.preserved.push(ledger_key.clone());
                }
                // Type errors fail closed, like gate and ledger errors.
                Err(
                    error @ ShortcutLedgerError::Settings(GnomeSettingsError::InvalidValue {
                        ..
                    }),
                ) => {
                    return Err(error);
                }
                // Any other host failure is per-holder: retain this
                // preimage and keep restoring later holders.
                Err(ShortcutLedgerError::Settings(error)) => {
                    failures.push(HolderRestoreFailure {
                        ledger_key: ledger_key.clone(),
                        detail: error.to_string(),
                    });
                }
                // Lost gate, ledger durability and every remaining
                // error stop the sweep with no further authority.
                Err(error) => return Err(error),
            }
        }
        if failures.is_empty() {
            Ok(outcome)
        } else {
            Err(ShortcutLedgerError::RestoreIncomplete { failures })
        }
    }

    /// Fresh-read + conditional restore for one known holder (entry
    /// gate already checked by the caller). The gate is re-checked
    /// after the fresh read, immediately before the only write.
    fn restore_one_locked(
        &mut self,
        ledger_key: &str,
        target: &ForeignShortcutKey,
        store: &GnomeSettingsStore,
        env: &[(String, String)],
        gate: &dyn Fn() -> bool,
    ) -> Result<RestoreOneOutcome, ShortcutLedgerError> {
        let current = store.get_strv(target.schema_id(), target.key(), env)?;
        let plan = self
            .ledger
            .plan_restore(ledger_key, &current)
            .ok_or_else(|| {
                ShortcutLedgerError::Ledger(PreimageLedgerError::UnknownKey {
                    key: ledger_key.to_owned(),
                })
            })?;
        match plan {
            RestorePlanEntry::AlreadyRestored => {
                self.ledger.confirm_restored(ledger_key, &current)?;
                Ok(RestoreOneOutcome::AlreadyRestored)
            }
            RestorePlanEntry::Preserve => Ok(RestoreOneOutcome::PreservedExternalEdit),
            RestorePlanEntry::RestoreOriginal(original) => {
                let original = original.clone();
                if !gate() {
                    return Err(ShortcutLedgerError::OwnershipRefused);
                }
                store.set_strv_verified(target.schema_id(), target.key(), &original, env)?;
                self.ledger.confirm_restored(ledger_key, &original)?;
                Ok(RestoreOneOutcome::Restored)
            }
        }
    }
}

/// Production store for stock foreign schemas: the compiled system
/// default (`gsettings` with no `--schemadir`) over the process
/// runner. Foreign restore and login recovery deliberately never
/// resolve the OmniTiler extension schema, so they keep working after
/// the installer is removed; only the owned-settings lane needs
/// discovery.
#[must_use]
pub fn production_settings_store() -> GnomeSettingsStore {
    GnomeSettingsStore::with_runner(
        Arc::new(ProcessRunner),
        "gsettings",
        SchemaLocation::SystemDefault,
    )
}

/// Whether no ledger exists at `path`, decided from `symlink_metadata`
/// before anything is created. Only a genuine `NotFound` counts as
/// missing; any other stat failure (unreadable parent, invalid path)
/// propagates instead of being swallowed as missing. Recovery entry
/// points use this so a missing ledger is acknowledged without
/// creating the config directory or lock file; an existing (even
/// empty) ledger takes the locked path, and Apply may always create.
fn ledger_missing(path: &Path) -> Result<bool, ShortcutLedgerError> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(false),
        Err(source) if source.kind() == std::io::ErrorKind::NotFound => Ok(true),
        Err(source) => Err(PreimageLedgerError::Io {
            path: path.to_path_buf(),
            source,
        }
        .into()),
    }
}

/// Gated broker entry point: internally resolves the system-default
/// foreign store so the broker never constructs host state, and checks
/// `gate` on entry (after the lock) and before each foreign write. A
/// missing ledger returns an empty outcome creating nothing; an empty
/// one returns before any store is built or queried.
pub fn restore_shortcuts_at_fenced(
    path: &Path,
    gate: &dyn Fn() -> bool,
) -> Result<RestoreAllOutcome, ShortcutLedgerError> {
    if ledger_missing(path)? {
        return Ok(RestoreAllOutcome::default());
    }
    let mut locked = LockedGnomeShortcutLedger::open(path)?;
    if locked.is_empty() {
        return Ok(RestoreAllOutcome::default());
    }
    let store = production_settings_store();
    locked.restore_all(&store, &[], gate)
}

#[cfg(test)]
pub(super) fn restore_shortcuts_at_with(
    path: &Path,
    store: &GnomeSettingsStore,
    env: &[(String, String)],
    gate: &dyn Fn() -> bool,
) -> Result<RestoreAllOutcome, ShortcutLedgerError> {
    if ledger_missing(path)? {
        return Ok(RestoreAllOutcome::default());
    }
    let mut locked = LockedGnomeShortcutLedger::open(path)?;
    locked.restore_all(store, env, gate)
}

/// Read the persisted `org.gnome.shell` extension configuration
/// through `store` (read-only; never activates Shell). Each value is
/// `None` when its read fails, which the proof logic treats as
/// unknown rather than as an empty list.
fn read_extension_proof(
    store: &GnomeSettingsStore,
    env: &[(String, String)],
) -> ExtensionStateProof {
    let enabled = store
        .get_strv(SHELL_SCHEMA_ID, ENABLED_EXTENSIONS_KEY, env)
        .ok();
    let disabled = store
        .get_strv(SHELL_SCHEMA_ID, DISABLED_EXTENSIONS_KEY, env)
        .ok();
    let disable_user = store
        .run_with_env(
            vec![
                "get".to_owned(),
                SHELL_SCHEMA_ID.to_owned(),
                DISABLE_USER_EXTENSIONS_KEY.to_owned(),
            ],
            env,
        )
        .ok()
        .and_then(|output| match output.stdout.trim() {
            "true" => Some(true),
            "false" => Some(false),
            _ => None,
        });
    extension_state_proof(enabled.as_deref(), disabled.as_deref(), disable_user)
}

/// Login-time orphan recovery over an already-open locked ledger:
/// decide from the persisted extension configuration, restoring only
/// on positive disabled proof. The restore gate re-reads that
/// configuration before each write, so a state change mid-sweep stops
/// further writes (reported as [`RecoverOutcome::ExtensionStateUnknown`]).
fn recover_with_locked(
    locked: &mut LockedGnomeShortcutLedger,
    store: &GnomeSettingsStore,
    env: &[(String, String)],
) -> Result<RecoverOutcome, ShortcutLedgerError> {
    if locked.is_empty() {
        return Ok(RecoverOutcome::EmptyLedger);
    }
    match login_recovery_decision(false, read_extension_proof(store, env)) {
        LoginRecoveryDecision::EmptyLedger => Ok(RecoverOutcome::EmptyLedger),
        LoginRecoveryDecision::ExtensionEnabled => Ok(RecoverOutcome::ExtensionEnabled),
        LoginRecoveryDecision::UnknownFailClosed => Ok(RecoverOutcome::ExtensionStateUnknown),
        LoginRecoveryDecision::RestoreOrphans => {
            let gate = || read_extension_proof(store, env) == ExtensionStateProof::Disabled;
            match locked.restore_all(store, env, &gate) {
                Ok(outcome) => Ok(RecoverOutcome::Restored(outcome)),
                Err(ShortcutLedgerError::OwnershipRefused) => {
                    Ok(RecoverOutcome::ExtensionStateUnknown)
                }
                Err(error) => Err(error),
            }
        }
    }
}

#[cfg(test)]
fn recover_orphaned_shortcuts_at(
    path: &Path,
    store: &GnomeSettingsStore,
    env: &[(String, String)],
) -> Result<RecoverOutcome, ShortcutLedgerError> {
    if ledger_missing(path)? {
        return Ok(RecoverOutcome::EmptyLedger);
    }
    let mut locked = LockedGnomeShortcutLedger::open(path)?;
    recover_with_locked(&mut locked, store, env)
}

/// Production login-time orphan recovery: resolve the default ledger
/// path, and only when it holds entries consult the persisted
/// `org.gnome.shell` configuration through the system-default store.
/// Starts neither Shell nor the planner; restores conditionally only
/// on positive proof that the extension is disabled.
pub fn recover_orphaned_shortcuts() -> Result<RecoverOutcome, ShortcutLedgerError> {
    let Some(path) = gnome_shortcut_preimage_path() else {
        return Ok(RecoverOutcome::EmptyLedger);
    };
    if ledger_missing(&path)? {
        return Ok(RecoverOutcome::EmptyLedger);
    }
    let mut locked = LockedGnomeShortcutLedger::open(&path)?;
    if locked.is_empty() {
        return Ok(RecoverOutcome::EmptyLedger);
    }
    let store = production_settings_store();
    recover_with_locked(&mut locked, &store, &[])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::linux_gnome::{CommandOutput, CommandRunner, GNOME_SCHEMA_ID};
    use std::collections::BTreeMap;
    use std::collections::BTreeSet;
    use std::sync::Mutex as StdMutex;

    const MUTTER: &str = "org.gnome.mutter.keybindings";
    const MEDIA: &str = "org.gnome.settings-daemon.plugins.media-keys";

    fn words(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_owned()).collect()
    }

    fn always() -> &'static dyn Fn() -> bool {
        &|| true
    }

    fn never() -> &'static dyn Fn() -> bool {
        &|| false
    }

    /// Scripted `gsettings` fake over raw values: `get` formats the
    /// stored vector, `set` parses and stores it (or fails / tampers
    /// when scripted). Every call is logged so tests can prove zero
    /// host queries on the empty, refused and locked paths.
    #[derive(Default)]
    struct FakeRunner {
        values: StdMutex<BTreeMap<(String, String), Vec<String>>>,
        raw_values: StdMutex<BTreeMap<(String, String), String>>,
        calls: StdMutex<Vec<String>>,
        fail_gets: StdMutex<BTreeSet<(String, String)>>,
        fail_sets: StdMutex<bool>,
        tamper_sets: StdMutex<bool>,
    }

    impl FakeRunner {
        fn seeded(pairs: &[((&str, &str), &[&str])]) -> Arc<Self> {
            let fake = Arc::new(Self::default());
            for ((schema, key), entries) in pairs {
                fake.values
                    .lock()
                    .expect("values")
                    .insert(((*schema).to_owned(), (*key).to_owned()), words(entries));
            }
            fake
        }

        fn fake_store(self: &Arc<Self>) -> GnomeSettingsStore {
            GnomeSettingsStore::with_runner(
                self.clone(),
                "gsettings",
                SchemaLocation::SystemDefault,
            )
        }

        fn calls(&self) -> Vec<String> {
            self.calls.lock().expect("calls").clone()
        }

        fn set_calls(&self) -> Vec<String> {
            self.calls()
                .into_iter()
                .filter(|call| call.starts_with("set "))
                .collect()
        }

        fn get_calls(&self) -> Vec<String> {
            self.calls()
                .into_iter()
                .filter(|call| call.starts_with("get "))
                .collect()
        }

        fn value(&self, schema: &str, key: &str) -> Vec<String> {
            self.values
                .lock()
                .expect("values")
                .get(&(schema.to_owned(), key.to_owned()))
                .cloned()
                .unwrap_or_default()
        }

        fn plant(&self, schema: &str, key: &str, entries: &[&str]) {
            self.values
                .lock()
                .expect("values")
                .insert((schema.to_owned(), key.to_owned()), words(entries));
        }
    }

    impl CommandRunner for FakeRunner {
        fn run(&self, _program: &str, args: &[&str]) -> Result<CommandOutput, String> {
            self.run_scripted(args)
        }
    }

    impl FakeRunner {
        fn run_scripted(&self, args: &[&str]) -> Result<CommandOutput, String> {
            let mut argv: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
            // Drop a leading --schemadir pair (fixture stores).
            if argv.first().is_some_and(|arg| arg == "--schemadir") {
                argv.drain(..2);
            }
            let fail = |stderr: &str| CommandOutput {
                success: false,
                stdout: String::new(),
                stderr: stderr.to_owned(),
            };
            let ok = |stdout: String| CommandOutput {
                success: true,
                stdout,
                stderr: String::new(),
            };
            match argv.first().map(String::as_str) {
                Some("get") if argv.len() == 3 => {
                    let (schema, key) = (argv[1].clone(), argv[2].clone());
                    self.calls
                        .lock()
                        .expect("calls")
                        .push(format!("get {schema} {key}"));
                    if self
                        .fail_gets
                        .lock()
                        .expect("fail gets")
                        .contains(&(schema.clone(), key.clone()))
                    {
                        return Ok(fail("scripted get failure"));
                    }
                    if let Some(raw) = self
                        .raw_values
                        .lock()
                        .expect("raw values")
                        .get(&(schema.clone(), key.clone()))
                    {
                        let raw = raw.clone();
                        return Ok(ok(format!("{raw}\n")));
                    }
                    if key == DISABLE_USER_EXTENSIONS_KEY {
                        let raw = self.value(&schema, &key);
                        let text = raw.first().cloned().unwrap_or_else(|| "false".to_owned());
                        return Ok(ok(format!("{text}\n")));
                    }
                    Ok(ok(format!(
                        "{}\n",
                        crate::linux_gnome::gnome_shortcuts::format_strv_value(
                            &self.value(&schema, &key)
                        )
                    )))
                }
                Some("set") if argv.len() == 4 => {
                    let (schema, key, text) = (argv[1].clone(), argv[2].clone(), argv[3].clone());
                    self.calls
                        .lock()
                        .expect("calls")
                        .push(format!("set {schema} {key} {text}"));
                    if *self.fail_sets.lock().expect("fail sets") {
                        return Ok(fail("scripted set failure"));
                    }
                    let stored = if *self.tamper_sets.lock().expect("tamper sets") {
                        words(&["tampered"])
                    } else {
                        crate::linux_gnome::gnome_shortcuts::parse_strv_value(&text)
                            .map_err(|error| error.to_string())?
                    };
                    self.values
                        .lock()
                        .expect("values")
                        .insert((schema, key), stored);
                    Ok(ok(String::new()))
                }
                _ => Ok(fail("unhandled fake argv")),
            }
        }
    }

    fn temp_ledger() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join(GNOME_SHORTCUT_PREIMAGE_FILE);
        (dir, path)
    }

    /// Seed a ledger directly (bypassing the lock discipline the
    /// operations under test must themselves prove).
    fn seed_applied(path: &Path, ledger_key: &str, original: &[&str], applied: &[&str]) {
        let mut ledger =
            ShortcutPreimageLedger::<Vec<String>>::open(path.to_path_buf()).expect("seed open");
        ledger
            .prepare(ledger_key.to_owned(), words(original), words(applied))
            .expect("seed prepare");
        ledger
            .record_applied(ledger_key, words(applied))
            .expect("seed applied");
    }

    fn seed_pending(path: &Path, ledger_key: &str, original: &[&str], intended: &[&str]) {
        let mut ledger =
            ShortcutPreimageLedger::<Vec<String>>::open(path.to_path_buf()).expect("seed open");
        ledger
            .prepare(ledger_key.to_owned(), words(original), words(intended))
            .expect("seed prepare");
    }

    /// Whether the ledger file on disk already carries a pending
    /// entry for `ledger_key`: the durable-prepare event a gate can
    /// key cancellation on, observed from outside the locked holder.
    fn ledger_file_has_pending(path: &Path, ledger_key: &str) -> bool {
        let ledger =
            ShortcutPreimageLedger::<Vec<String>>::open(path.to_path_buf()).expect("probe open");
        ledger
            .get(ledger_key)
            .is_some_and(|entry| entry.pending_intended().is_some())
    }

    #[test]
    fn path_logic_mirrors_broker_rules() {
        assert_eq!(
            gnome_shortcut_preimage_path_for(Some("/xdg"), Some("/home/u")),
            Some(PathBuf::from("/xdg/omnitiler/gnome-shortcut-preimage.json"))
        );
        assert_eq!(
            gnome_shortcut_preimage_path_for(Some(""), Some("/home/u")),
            Some(PathBuf::from(
                "/home/u/.config/omnitiler/gnome-shortcut-preimage.json"
            ))
        );
        assert_eq!(
            gnome_shortcut_preimage_path_for(None, Some("/home/u")),
            Some(PathBuf::from(
                "/home/u/.config/omnitiler/gnome-shortcut-preimage.json"
            ))
        );
        assert_eq!(gnome_shortcut_preimage_path_for(None, None), None);
        assert_eq!(gnome_shortcut_preimage_path_for(Some(""), Some("")), None);
        assert_eq!(
            shortcut_ledger_lock_path(Path::new("/cfg/omnitiler/gnome-shortcut-preimage.json")),
            PathBuf::from("/cfg/omnitiler/gnome-shortcut-preimage.lock")
        );
    }

    #[test]
    fn foreign_key_allowlist_and_grammar() {
        for schema in ALLOWLISTED_SCHEMAS {
            let key = ForeignShortcutKey::new(schema, "switch-windows").expect("stock schema");
            assert_eq!(key.schema_id(), schema);
            assert_eq!(
                ForeignShortcutKey::parse_ledger_key(&key.ledger_key()).expect("round trip"),
                key
            );
        }
        // Optional distro schema and arbitrary schemas are refused.
        for schema in [
            "org.gnome.shell.extensions.tiling-assistant",
            "org.example.shortcuts",
            "org.gnome.shell",
            "org.gnome.mutter.keybindings:/org/gnome/mutter/keybindings/",
            "",
        ] {
            assert!(
                ForeignShortcutKey::new(schema, "switch-windows").is_err(),
                "{schema} must refuse"
            );
        }
        // Relocatable spellings and malformed keys are refused.
        for ledger_key in [
            "org.gnome.mutter.keybindings:/org/gnome/mutter/keybindings/switch-windows",
            "org.gnome.mutter.keybindings/",
            "org.gnome.mutter.keybindings/Switch-Windows",
            "org.gnome.mutter.keybindings/switch_windows",
            "org.gnome.mutter.keybindings/switch-windows/extra",
            "org.gnome.mutter.keybindings/-switch-windows",
            "org.gnome.mutter.keybindings/switch-windows-",
            "org.gnome.mutter.keybindings/1switch",
            "no-separator",
            "",
        ] {
            assert!(
                ForeignShortcutKey::parse_ledger_key(ledger_key).is_err(),
                "{ledger_key:?} must refuse"
            );
        }
        assert!(ForeignShortcutKey::new(MUTTER, "").is_err());
    }

    #[test]
    fn extension_proof_and_login_decision_table() {
        let ours = GNOME_EXTENSION_UUID.to_owned();
        let cases = [
            // (enabled, disabled, disable_user, expected proof)
            (
                Some(words(&[&ours])),
                Some(words(&[])),
                Some(false),
                ExtensionStateProof::Enabled,
            ),
            (
                Some(words(&[])),
                Some(words(&[&ours])),
                Some(false),
                ExtensionStateProof::Disabled,
            ),
            // Disabled list takes precedence over the enabled list.
            (
                Some(words(&[&ours])),
                Some(words(&[&ours])),
                Some(false),
                ExtensionStateProof::Disabled,
            ),
            // Global disable wins even over an enabled entry.
            (
                Some(words(&[&ours])),
                Some(words(&[])),
                Some(true),
                ExtensionStateProof::Disabled,
            ),
            // Readable enabled list without us (incl. empty default).
            (
                Some(words(&["other@x"])),
                Some(words(&[])),
                Some(false),
                ExtensionStateProof::Disabled,
            ),
            (
                Some(words(&[])),
                Some(words(&[])),
                Some(false),
                ExtensionStateProof::Disabled,
            ),
            // Unreadable enabled list, no positive determination.
            (
                None,
                Some(words(&[])),
                Some(false),
                ExtensionStateProof::Unknown,
            ),
            (None, None, None, ExtensionStateProof::Unknown),
        ];
        for (enabled, disabled, disable_user, expected) in cases {
            assert_eq!(
                extension_state_proof(enabled.as_deref(), disabled.as_deref(), disable_user),
                expected,
                "enabled={enabled:?} disabled={disabled:?} disable_user={disable_user:?}"
            );
        }
        assert_eq!(
            login_recovery_decision(true, ExtensionStateProof::Disabled),
            LoginRecoveryDecision::EmptyLedger
        );
        assert_eq!(
            login_recovery_decision(true, ExtensionStateProof::Unknown),
            LoginRecoveryDecision::EmptyLedger
        );
        assert_eq!(
            login_recovery_decision(false, ExtensionStateProof::Disabled),
            LoginRecoveryDecision::RestoreOrphans
        );
        assert_eq!(
            login_recovery_decision(false, ExtensionStateProof::Enabled),
            LoginRecoveryDecision::ExtensionEnabled
        );
        assert_eq!(
            login_recovery_decision(false, ExtensionStateProof::Unknown),
            LoginRecoveryDecision::UnknownFailClosed
        );
    }

    #[cfg(unix)]
    fn lock_mode(path: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path)
            .expect("lock meta")
            .permissions()
            .mode()
            & 0o777
    }

    #[test]
    fn lock_is_private_stable_and_exclusive() {
        let (_dir, path) = temp_ledger();
        let lock_path = shortcut_ledger_lock_path(&path);
        std::fs::write(&lock_path, b"keep-me").expect("pre-create lock");
        #[cfg(unix)]
        std::fs::set_permissions(&lock_path, std::fs::Permissions::from_mode(0o600))
            .expect("mode 0600");
        let first = LockedGnomeShortcutLedger::open(&path).expect("first open");
        assert!(first.ledger().entries().is_empty());
        // Never truncated: pre-existing content survives acquisition.
        assert_eq!(std::fs::read(&lock_path).expect("lock bytes"), b"keep-me");
        #[cfg(unix)]
        assert_eq!(lock_mode(&lock_path), 0o600, "lock file must be owner-only");
        // A second opener in this process loses with zero writes.
        match LockedGnomeShortcutLedger::open(&path) {
            Err(ShortcutLedgerError::LockHeld) => {}
            other => panic!("expected LockHeld, got {other:?}"),
        }
        drop(first);
        // After release the lock file still exists (never unlinked)
        // and can be taken again through the existing-file path.
        assert!(lock_path.exists());
        let again = LockedGnomeShortcutLedger::open(&path).expect("reopen after drop");
        drop(again);
        // Fresh creation is exclusive and owner-only from birth.
        std::fs::remove_file(&lock_path).expect("remove lock for recreate");
        let _created = LockedGnomeShortcutLedger::open(&path).expect("create path");
        #[cfg(unix)]
        assert_eq!(
            lock_mode(&lock_path),
            0o600,
            "created lock must be owner-only"
        );
    }

    #[test]
    fn nonprivate_existing_lock_is_refused_and_untouched() {
        let (_dir, path) = temp_ledger();
        let lock_path = shortcut_ledger_lock_path(&path);
        std::fs::write(&lock_path, b"group-readable").expect("pre-create lock");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&lock_path, std::fs::Permissions::from_mode(0o644))
                .expect("mode 0644");
            match LockedGnomeShortcutLedger::open(&path) {
                Err(ShortcutLedgerError::LockRefused { .. }) => {}
                other => panic!("expected LockRefused, got {other:?}"),
            }
            // Refused, not chmodded: bytes and mode are unchanged.
            assert_eq!(std::fs::read(&lock_path).expect("bytes"), b"group-readable");
            assert_eq!(lock_mode(&lock_path), 0o644);
        }
    }

    #[test]
    fn readonly_existing_lock_opens_read_only_and_locks() {
        let (_dir, path) = temp_ledger();
        let lock_path = shortcut_ledger_lock_path(&path);
        std::fs::write(&lock_path, b"").expect("pre-create lock");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&lock_path, std::fs::Permissions::from_mode(0o400))
                .expect("mode 0400");
            let first = LockedGnomeShortcutLedger::open(&path).expect("readonly lock opens");
            match LockedGnomeShortcutLedger::open(&path) {
                Err(ShortcutLedgerError::LockHeld) => {}
                other => panic!("expected LockHeld, got {other:?}"),
            }
            drop(first);
            assert_eq!(lock_mode(&lock_path), 0o400, "existing mode never changed");
        }
    }

    #[cfg(unix)]
    #[test]
    fn fifo_lock_is_refused_without_opening() {
        let (_dir, path) = temp_ledger();
        let lock_path = shortcut_ledger_lock_path(&path);
        let made = std::process::Command::new("mkfifo")
            .arg(&lock_path)
            .status()
            .map(|status| status.success())
            .unwrap_or(false);
        if !made {
            return;
        }
        // Completing at all proves the known FIFO was refused from
        // metadata before any (blocking) open.
        match LockedGnomeShortcutLedger::open(&path) {
            Err(ShortcutLedgerError::LockRefused { .. }) => {}
            other => panic!("expected LockRefused, got {other:?}"),
        }
    }

    #[test]
    fn symlink_lock_is_refused() {
        let (_dir, path) = temp_ledger();
        let lock_path = shortcut_ledger_lock_path(&path);
        let target = path.with_extension("target");
        std::fs::write(&target, b"x").expect("target");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&target, &lock_path).expect("symlink lock");
        match LockedGnomeShortcutLedger::open(&path) {
            Err(ShortcutLedgerError::LockRefused { .. }) => {}
            other => panic!("expected LockRefused, got {other:?}"),
        }
    }

    #[test]
    fn apply_one_prepares_writes_and_settles() {
        let (_dir, path) = temp_ledger();
        let fake = FakeRunner::seeded(&[((MUTTER, "switch-windows"), &["<Alt>Tab", "mystery"])]);
        let store = fake.fake_store();
        let target = ForeignShortcutKey::new(MUTTER, "switch-windows").expect("target");
        let mut locked = LockedGnomeShortcutLedger::open(&path).expect("open");
        let intended = words(&["mystery"]);
        let outcome = locked
            .apply_one(
                &target,
                &words(&["<Alt>Tab", "mystery"]),
                &intended,
                &store,
                &[],
                always(),
            )
            .expect("apply");
        assert_eq!(outcome, PrepareOutcome::Recorded);
        assert_eq!(fake.value(MUTTER, "switch-windows"), intended);
        let entry = locked
            .ledger
            .get(&target.ledger_key())
            .expect("entry recorded");
        assert_eq!(entry.original(), &words(&["<Alt>Tab", "mystery"]));
        assert_eq!(entry.applied(), Some(&intended));
        drop(locked);
        // Durable across reopen, original immutable on a second apply.
        let fake2_calls = fake.calls();
        assert!(fake2_calls.iter().any(|c| c.starts_with("set ")));
        let mut locked = LockedGnomeShortcutLedger::open(&path).expect("reopen");
        let second = words(&["<Super>Tab", "mystery"]);
        locked
            .apply_one(&target, &intended, &second, &store, &[], always())
            .expect("second apply");
        let entry = locked.ledger.get(&target.ledger_key()).expect("entry");
        assert_eq!(entry.original(), &words(&["<Alt>Tab", "mystery"]));
        assert_eq!(entry.applied(), Some(&second));
    }

    /// Regression: `apply_one` must compare its first fresh get to the
    /// caller's `expected` snapshot *before* prepare. A host value that
    /// changed after preview to an unapproved vector must not be
    /// captured as a first-touch preimage, and must not be replaced by
    /// the obsolete planned vector.
    #[test]
    fn apply_one_refuses_stale_expected_before_prepare() {
        let (_dir, path) = temp_ledger();
        let fake = FakeRunner::seeded(&[((MUTTER, "switch-windows"), &["<Alt>Tab"])]);
        let store = fake.fake_store();
        let target = ForeignShortcutKey::new(MUTTER, "switch-windows").expect("target");
        // The host drifts after the caller's preview snapshot.
        fake.plant(MUTTER, "switch-windows", &["unapproved-edit"]);
        let mut locked = LockedGnomeShortcutLedger::open(&path).expect("open");
        let result = locked.apply_one(
            &target,
            &words(&["<Alt>Tab"]),
            &words(&[]),
            &store,
            &[],
            always(),
        );
        assert!(
            matches!(result, Err(ShortcutLedgerError::ExpectedMismatch { .. })),
            "expected refusal, got {result:?}"
        );
        // Nothing captured, nothing written: no entry exists and the
        // unapproved host value is untouched.
        assert!(locked.ledger.get(&target.ledger_key()).is_none());
        assert!(fake.set_calls().is_empty(), "calls: {:?}", fake.calls());
        assert_eq!(
            fake.value(MUTTER, "switch-windows"),
            words(&["unapproved-edit"])
        );
        assert!(!path.exists(), "no ledger file may be published on refusal");
    }

    #[test]
    fn apply_one_refuses_gate_loss_before_write() {
        let (_dir, path) = temp_ledger();
        let fake = FakeRunner::seeded(&[((MUTTER, "switch-windows"), &["<Alt>Tab"])]);
        let store = fake.fake_store();
        let target = ForeignShortcutKey::new(MUTTER, "switch-windows").expect("target");
        // Cancellation is an event on the fake, not a check count:
        // ownership is lost once the first holder read has landed,
        // so the pre-prepare gate refuses before any durable entry
        // exists and before any host write.
        let lost = || {
            fake.get_calls()
                .iter()
                .any(|call| call.starts_with(&format!("get {MUTTER}")))
        };
        let gate = || !lost();
        let mut locked = LockedGnomeShortcutLedger::open(&path).expect("open");
        let result = locked.apply_one(
            &target,
            &words(&["<Alt>Tab"]),
            &words(&[]),
            &store,
            &[],
            &gate,
        );
        assert!(
            matches!(result, Err(ShortcutLedgerError::OwnershipRefused)),
            "got {result:?}"
        );
        assert!(fake.set_calls().is_empty(), "calls: {:?}", fake.calls());
        assert!(
            locked.ledger.get(&target.ledger_key()).is_none(),
            "nothing may be prepared after gate loss"
        );
        // And a gate refused on entry performs no host read at all.
        let fake2 = FakeRunner::seeded(&[((MUTTER, "switch-windows"), &["<Alt>Tab"])]);
        let store2 = fake2.fake_store();
        let result = locked.apply_one(
            &target,
            &words(&["<Alt>Tab"]),
            &words(&[]),
            &store2,
            &[],
            never(),
        );
        assert!(matches!(result, Err(ShortcutLedgerError::OwnershipRefused)));
        assert!(fake2.calls().is_empty(), "calls: {:?}", fake2.calls());
    }

    #[test]
    fn apply_one_refuses_gate_loss_before_dispatch_reread() {
        let (_dir, path) = temp_ledger();
        let fake = FakeRunner::seeded(&[((MUTTER, "switch-windows"), &["<Alt>Tab"])]);
        let store = fake.fake_store();
        let target = ForeignShortcutKey::new(MUTTER, "switch-windows").expect("target");
        // Cancellation lands after the durable prepare (the ledger
        // file gains a pending entry; the gate closes) but before
        // the dispatch reread: the pending entry is retained for
        // recovery and no host value is written.
        let gate = || !ledger_file_has_pending(&path, &target.ledger_key());
        let mut locked = LockedGnomeShortcutLedger::open(&path).expect("open");
        let result = locked.apply_one(
            &target,
            &words(&["<Alt>Tab"]),
            &words(&[]),
            &store,
            &[],
            &gate,
        );
        assert!(
            matches!(result, Err(ShortcutLedgerError::OwnershipRefused)),
            "got {result:?}"
        );
        assert!(fake.set_calls().is_empty(), "calls: {:?}", fake.calls());
        assert_eq!(fake.value(MUTTER, "switch-windows"), words(&["<Alt>Tab"]));
        // The durable pending entry is retained for recovery.
        let entry = locked
            .ledger
            .get(&target.ledger_key())
            .expect("pending retained");
        assert!(entry.pending_intended().is_some());
    }

    #[test]
    fn settle_pending_refuses_when_gate_closed() {
        let (_dir, path) = temp_ledger();
        let target = ForeignShortcutKey::new(MUTTER, "switch-windows").expect("target");
        let key = target.ledger_key();
        {
            let mut ledger = ShortcutPreimageLedger::<Vec<String>>::open(&path).expect("seed");
            ledger
                .prepare(key.clone(), words(&["<Alt>Tab"]), words(&["stripped"]))
                .expect("seed pending");
        }
        let mut locked = LockedGnomeShortcutLedger::open(&path).expect("open");
        let refused = locked.settle_pending_at_current(&target, &words(&["stripped"]), &never());
        assert!(
            matches!(refused, Err(ShortcutLedgerError::OwnershipRefused)),
            "got {refused:?}"
        );
        let entry = locked.ledger.get(&key).expect("entry retained");
        assert_eq!(
            entry.pending_intended().cloned(),
            Some(words(&["stripped"]))
        );
        assert_eq!(entry.applied(), None);

        let settled = locked
            .settle_pending_at_current(&target, &words(&["stripped"]), &always())
            .expect("settle with open gate");
        assert!(settled);
        let entry = locked.ledger.get(&key).expect("entry settled");
        assert_eq!(entry.applied().cloned(), Some(words(&["stripped"])));
        assert_eq!(entry.pending_intended(), None);
    }

    #[test]
    fn restore_one_restores_only_owned_values() {
        let (_dir, path) = temp_ledger();
        let target = ForeignShortcutKey::new(MUTTER, "switch-windows").expect("target");
        seed_applied(&path, &target.ledger_key(), &["<Alt>Tab"], &["stripped"]);
        let fake = FakeRunner::seeded(&[((MUTTER, "switch-windows"), &["stripped"])]);
        let store = fake.fake_store();
        let mut locked = LockedGnomeShortcutLedger::open(&path).expect("open");
        let outcome = locked
            .restore_one(&target, &store, &[], always())
            .expect("restore");
        assert_eq!(outcome, RestoreOneOutcome::Restored);
        assert_eq!(fake.value(MUTTER, "switch-windows"), words(&["<Alt>Tab"]));
        assert!(locked.ledger.get(&target.ledger_key()).is_none());
    }

    #[test]
    fn restore_one_already_restored_needs_no_write() {
        let (_dir, path) = temp_ledger();
        let target = ForeignShortcutKey::new(MUTTER, "switch-windows").expect("target");
        seed_applied(&path, &target.ledger_key(), &["<Alt>Tab"], &["stripped"]);
        let fake = FakeRunner::seeded(&[((MUTTER, "switch-windows"), &["<Alt>Tab"])]);
        let store = fake.fake_store();
        let mut locked = LockedGnomeShortcutLedger::open(&path).expect("open");
        let outcome = locked
            .restore_one(&target, &store, &[], always())
            .expect("restore");
        assert_eq!(outcome, RestoreOneOutcome::AlreadyRestored);
        assert!(fake.set_calls().is_empty());
        assert!(locked.ledger.get(&target.ledger_key()).is_none());
    }

    #[test]
    fn restore_one_preserves_external_edit() {
        let (_dir, path) = temp_ledger();
        let target = ForeignShortcutKey::new(MUTTER, "switch-windows").expect("target");
        seed_applied(&path, &target.ledger_key(), &["<Alt>Tab"], &["stripped"]);
        let fake = FakeRunner::seeded(&[((MUTTER, "switch-windows"), &["user-edit"])]);
        let store = fake.fake_store();
        let mut locked = LockedGnomeShortcutLedger::open(&path).expect("open");
        let outcome = locked
            .restore_one(&target, &store, &[], always())
            .expect("restore");
        assert_eq!(outcome, RestoreOneOutcome::PreservedExternalEdit);
        assert!(fake.set_calls().is_empty());
        assert_eq!(fake.value(MUTTER, "switch-windows"), words(&["user-edit"]));
        assert!(
            locked.ledger.get(&target.ledger_key()).is_some(),
            "entry retained"
        );
    }

    #[test]
    fn restore_pending_intended_that_landed_recovers() {
        let (_dir, path) = temp_ledger();
        let target = ForeignShortcutKey::new(MUTTER, "switch-windows").expect("target");
        // Crash after prepare + host write, before read-back recording:
        // the host holds exactly the pending intended value.
        seed_pending(&path, &target.ledger_key(), &["<Alt>Tab"], &["stripped"]);
        let fake = FakeRunner::seeded(&[((MUTTER, "switch-windows"), &["stripped"])]);
        let store = fake.fake_store();
        let mut locked = LockedGnomeShortcutLedger::open(&path).expect("open");
        let outcome = locked
            .restore_one(&target, &store, &[], always())
            .expect("restore");
        assert_eq!(outcome, RestoreOneOutcome::Restored);
        assert_eq!(fake.value(MUTTER, "switch-windows"), words(&["<Alt>Tab"]));
    }

    #[test]
    fn restore_all_mixed_outcomes() {
        let (_dir, path) = temp_ledger();
        let a = ForeignShortcutKey::new(MUTTER, "switch-windows").expect("a");
        let b = ForeignShortcutKey::new(MEDIA, "volume-down").expect("b");
        let c = ForeignShortcutKey::new("org.gnome.shell.keybindings", "toggle-message-tray")
            .expect("c");
        seed_applied(&path, &a.ledger_key(), &["<Alt>Tab"], &["stripped"]);
        seed_applied(
            &path,
            &b.ledger_key(),
            &["XF86AudioLowerVolume"],
            &["XF86AudioLowerVolume"],
        );
        seed_applied(&path, &c.ledger_key(), &["<Super>m"], &["stripped-c"]);
        let fake = FakeRunner::seeded(&[
            ((MUTTER, "switch-windows"), &["stripped"]),
            ((MEDIA, "volume-down"), &["XF86AudioLowerVolume"]),
            (
                ("org.gnome.shell.keybindings", "toggle-message-tray"),
                &["user-edit"],
            ),
        ]);
        let store = fake.fake_store();
        let mut locked = LockedGnomeShortcutLedger::open(&path).expect("open");
        let outcome = locked
            .restore_all(&store, &[], always())
            .expect("restore all");
        assert_eq!(outcome.restored, vec![a.ledger_key()]);
        assert_eq!(outcome.already_restored, vec![b.ledger_key()]);
        assert_eq!(outcome.preserved, vec![c.ledger_key()]);
        assert!(locked.ledger.get(&a.ledger_key()).is_none());
        assert!(locked.ledger.get(&b.ledger_key()).is_none());
        assert!(locked.ledger.get(&c.ledger_key()).is_some());
        assert_eq!(
            fake.value("org.gnome.shell.keybindings", "toggle-message-tray"),
            words(&["user-edit"])
        );
    }

    #[test]
    fn restore_failure_retains_entry_and_host() {
        let (_dir, path) = temp_ledger();
        let target = ForeignShortcutKey::new(MUTTER, "switch-windows").expect("target");
        seed_applied(&path, &target.ledger_key(), &["<Alt>Tab"], &["stripped"]);
        let fake = FakeRunner::seeded(&[((MUTTER, "switch-windows"), &["stripped"])]);
        *fake.fail_sets.lock().expect("fail sets") = true;
        let store = fake.fake_store();
        let mut locked = LockedGnomeShortcutLedger::open(&path).expect("open");
        let result = locked.restore_one(&target, &store, &[], always());
        assert!(
            matches!(result, Err(ShortcutLedgerError::Settings(_))),
            "got {result:?}"
        );
        assert_eq!(fake.value(MUTTER, "switch-windows"), words(&["stripped"]));
        assert!(
            locked.ledger.get(&target.ledger_key()).is_some(),
            "entry retained on failure"
        );
    }

    #[test]
    fn restore_sweep_host_failure_retains_one_and_restores_later() {
        let (_dir, path) = temp_ledger();
        let a = ForeignShortcutKey::new(MUTTER, "switch-windows").expect("a");
        let b = ForeignShortcutKey::new(MEDIA, "volume-down").expect("b");
        seed_applied(&path, &a.ledger_key(), &["<Alt>Tab"], &["stripped-a"]);
        seed_applied(
            &path,
            &b.ledger_key(),
            &["XF86AudioLowerVolume"],
            &["stripped-b"],
        );
        let fake = FakeRunner::seeded(&[
            ((MUTTER, "switch-windows"), &["stripped-a"]),
            ((MEDIA, "volume-down"), &["stripped-b"]),
        ]);
        // Holder A's schema vanished (distro upgrade): its read fails.
        fake.fail_gets
            .lock()
            .expect("fail gets")
            .insert((MUTTER.to_owned(), "switch-windows".to_owned()));
        let store = fake.fake_store();
        let mut locked = LockedGnomeShortcutLedger::open(&path).expect("open");
        let result = locked.restore_all(&store, &[], always());
        match result {
            Err(ShortcutLedgerError::RestoreIncomplete { failures }) => {
                assert_eq!(failures.len(), 1);
                assert_eq!(failures[0].ledger_key, a.ledger_key());
            }
            other => panic!("expected RestoreIncomplete, got {other:?}"),
        }
        // Later holder restored independently; failed holder retained.
        assert!(
            locked.ledger.get(&a.ledger_key()).is_some(),
            "failed preimage retained"
        );
        assert!(
            locked.ledger.get(&b.ledger_key()).is_none(),
            "later holder restored"
        );
        assert_eq!(
            fake.value(MEDIA, "volume-down"),
            words(&["XF86AudioLowerVolume"])
        );
        assert_eq!(fake.value(MUTTER, "switch-windows"), words(&["stripped-a"]));
    }

    #[test]
    fn restore_sweep_stops_on_gate_loss() {
        let (_dir, path) = temp_ledger();
        let a = ForeignShortcutKey::new(MUTTER, "switch-windows").expect("a");
        let b = ForeignShortcutKey::new(MEDIA, "volume-down").expect("b");
        seed_applied(&path, &a.ledger_key(), &["<Alt>Tab"], &["stripped-a"]);
        seed_applied(
            &path,
            &b.ledger_key(),
            &["XF86AudioLowerVolume"],
            &["stripped-b"],
        );
        let fake = FakeRunner::seeded(&[
            ((MUTTER, "switch-windows"), &["stripped-a"]),
            ((MEDIA, "volume-down"), &["stripped-b"]),
        ]);
        let store = fake.fake_store();
        // Gate passes for entry + first holder's write, then is lost.
        let checks = std::cell::Cell::new(0u32);
        let gate = || {
            checks.set(checks.get() + 1);
            checks.get() <= 2
        };
        let mut locked = LockedGnomeShortcutLedger::open(&path).expect("open");
        let result = locked.restore_all(&store, &[], &gate);
        assert!(
            matches!(result, Err(ShortcutLedgerError::OwnershipRefused)),
            "got {result:?}"
        );
        assert!(
            locked.ledger.get(&a.ledger_key()).is_none(),
            "first holder restored"
        );
        assert!(
            locked.ledger.get(&b.ledger_key()).is_some(),
            "second holder retained"
        );
        assert_eq!(fake.value(MEDIA, "volume-down"), words(&["stripped-b"]));
    }

    #[test]
    fn restore_sweep_type_error_fails_closed() {
        let (_dir, path) = temp_ledger();
        let a = ForeignShortcutKey::new(MUTTER, "switch-windows").expect("a");
        let b = ForeignShortcutKey::new(MEDIA, "volume-down").expect("b");
        seed_applied(&path, &a.ledger_key(), &["<Alt>Tab"], &["stripped-a"]);
        seed_applied(
            &path,
            &b.ledger_key(),
            &["XF86AudioLowerVolume"],
            &["stripped-b"],
        );
        let fake = FakeRunner::seeded(&[
            ((MUTTER, "switch-windows"), &["stripped-a"]),
            ((MEDIA, "volume-down"), &["stripped-b"]),
        ]);
        // Holder B's live value is no longer an `as` at all.
        fake.raw_values.lock().expect("raw").insert(
            (MEDIA.to_owned(), "volume-down".to_owned()),
            "true".to_owned(),
        );
        let store = fake.fake_store();
        let mut locked = LockedGnomeShortcutLedger::open(&path).expect("open");
        let result = locked.restore_all(&store, &[], always());
        assert!(
            matches!(
                result,
                Err(ShortcutLedgerError::Settings(
                    GnomeSettingsError::InvalidValue { .. }
                ))
            ),
            "got {result:?}"
        );
        assert!(
            locked.ledger.get(&a.ledger_key()).is_none(),
            "first holder restored"
        );
        assert!(
            locked.ledger.get(&b.ledger_key()).is_some(),
            "type-error holder retained"
        );
    }

    #[test]
    fn restore_gate_loss_race_refuses_without_write() {
        let (_dir, path) = temp_ledger();
        let target = ForeignShortcutKey::new(MUTTER, "switch-windows").expect("target");
        seed_applied(&path, &target.ledger_key(), &["<Alt>Tab"], &["stripped"]);
        let fake = FakeRunner::seeded(&[((MUTTER, "switch-windows"), &["stripped"])]);
        let store = fake.fake_store();
        // Ownership is lost while reading: entry gate passes is false
        // here from the start, so no host read may happen at all.
        let mut locked = LockedGnomeShortcutLedger::open(&path).expect("open");
        let result = locked.restore_one(&target, &store, &[], never());
        assert!(matches!(result, Err(ShortcutLedgerError::OwnershipRefused)));
        assert!(fake.calls().is_empty(), "calls: {:?}", fake.calls());
        assert!(locked.ledger.get(&target.ledger_key()).is_some());
    }

    #[test]
    fn empty_and_missing_ledger_query_nothing() {
        let (_dir, path) = temp_ledger();
        let fake = FakeRunner::default();
        let fake = Arc::new(fake);
        let store = fake.fake_store();
        // Missing ledger: empty outcome, no ledger file published, no
        // runner calls (no Shell, no foreign reads).
        let outcome = restore_shortcuts_at_with(&path, &store, &[], always()).expect("restore");
        assert!(outcome.is_empty());
        assert!(!path.exists(), "missing ledger must stay missing");
        assert!(fake.calls().is_empty(), "calls: {:?}", fake.calls());
        // Login recovery on a missing ledger likewise queries nothing.
        let recovered = recover_orphaned_shortcuts_at(&path, &store, &[]).expect("recover");
        assert_eq!(recovered, RecoverOutcome::EmptyLedger);
        assert!(fake.calls().is_empty(), "calls: {:?}", fake.calls());
        // The fast return happens before any creation: no lock file.
        assert!(!shortcut_ledger_lock_path(&path).exists());
        // An existing-but-empty ledger behaves the same.
        std::fs::write(&path, br#"{"version":1,"entries":{}}"#).expect("empty doc");
        let recovered = recover_orphaned_shortcuts_at(&path, &store, &[]).expect("recover empty");
        assert_eq!(recovered, RecoverOutcome::EmptyLedger);
        assert!(fake.calls().is_empty(), "calls: {:?}", fake.calls());
    }

    #[test]
    fn missing_recovery_creates_nothing() {
        let dir = tempfile::tempdir().expect("tempdir");
        let nested_parent = dir.path().join("no").join("such").join("dir");
        let path = nested_parent.join(GNOME_SHORTCUT_PREIMAGE_FILE);
        let fake = Arc::new(FakeRunner::default());
        let store = fake.fake_store();
        // Login recovery, the injected restore core and the broker
        // fenced entry all acknowledge a missing ledger without
        // creating the parent directory, the lock file or the ledger.
        assert_eq!(
            recover_orphaned_shortcuts_at(&path, &store, &[]).expect("recover missing"),
            RecoverOutcome::EmptyLedger
        );
        assert!(
            restore_shortcuts_at_with(&path, &store, &[], always())
                .expect("restore missing")
                .is_empty()
        );
        assert!(
            restore_shortcuts_at_fenced(&path, always())
                .expect("fenced missing")
                .is_empty()
        );
        assert!(
            !nested_parent.exists(),
            "no config directory may be created"
        );
        assert!(!shortcut_ledger_lock_path(&path).exists());
        assert!(!path.exists());
        assert!(fake.calls().is_empty(), "calls: {:?}", fake.calls());
    }

    #[test]
    fn corrupt_ledger_refuses_and_stays_byte_identical() {
        let (_dir, path) = temp_ledger();
        std::fs::write(&path, b"not json at all").expect("corrupt seed");
        let before = std::fs::read(&path).expect("bytes");
        let fake = Arc::new(FakeRunner::default());
        let store = fake.fake_store();
        let result = restore_shortcuts_at_with(&path, &store, &[], always());
        assert!(
            matches!(result, Err(ShortcutLedgerError::Ledger(_))),
            "got {result:?}"
        );
        assert_eq!(std::fs::read(&path).expect("bytes after"), before);
        assert!(fake.calls().is_empty());
    }

    #[test]
    fn lock_held_race_refuses_zero_host_calls() {
        let (_dir, path) = temp_ledger();
        let target = ForeignShortcutKey::new(MUTTER, "switch-windows").expect("target");
        seed_applied(&path, &target.ledger_key(), &["<Alt>Tab"], &["stripped"]);
        let fake = FakeRunner::seeded(&[((MUTTER, "switch-windows"), &["stripped"])]);
        let store = fake.fake_store();
        let _holder = LockedGnomeShortcutLedger::open(&path).expect("holder");
        let result = restore_shortcuts_at_with(&path, &store, &[], always());
        assert!(
            matches!(result, Err(ShortcutLedgerError::LockHeld)),
            "got {result:?}"
        );
        assert!(fake.calls().is_empty(), "calls: {:?}", fake.calls());
    }

    fn shell_config_fake(enabled: &[&str], disabled: &[&str]) -> Arc<FakeRunner> {
        FakeRunner::seeded(&[
            (("org.gnome.shell", "enabled-extensions"), enabled),
            (("org.gnome.shell", "disabled-extensions"), disabled),
            (("org.gnome.shell", "disable-user-extensions"), &["false"]),
        ])
    }

    #[test]
    fn login_recovery_enabled_restores_nothing() {
        let (_dir, path) = temp_ledger();
        let target = ForeignShortcutKey::new(MUTTER, "switch-windows").expect("target");
        seed_applied(&path, &target.ledger_key(), &["<Alt>Tab"], &["stripped"]);
        let fake = shell_config_fake(&[GNOME_EXTENSION_UUID], &[]);
        fake.plant(MUTTER, "switch-windows", &["stripped"]);
        let store = fake.fake_store();
        let outcome = recover_orphaned_shortcuts_at(&path, &store, &[]).expect("recover");
        assert_eq!(outcome, RecoverOutcome::ExtensionEnabled);
        assert!(fake.set_calls().is_empty());
        assert_eq!(fake.value(MUTTER, "switch-windows"), words(&["stripped"]));
    }

    #[test]
    fn login_recovery_disabled_restores_orphans() {
        let (_dir, path) = temp_ledger();
        let target = ForeignShortcutKey::new(MUTTER, "switch-windows").expect("target");
        seed_applied(&path, &target.ledger_key(), &["<Alt>Tab"], &["stripped"]);
        let fake = shell_config_fake(&[], &[GNOME_EXTENSION_UUID]);
        fake.plant(MUTTER, "switch-windows", &["stripped"]);
        let store = fake.fake_store();
        let outcome = recover_orphaned_shortcuts_at(&path, &store, &[]).expect("recover");
        assert_eq!(
            outcome,
            RecoverOutcome::Restored(RestoreAllOutcome {
                restored: vec![target.ledger_key()],
                already_restored: vec![],
                preserved: vec![],
            })
        );
        assert_eq!(fake.value(MUTTER, "switch-windows"), words(&["<Alt>Tab"]));
        assert!(
            ShortcutPreimageLedger::<Vec<String>>::open(&path)
                .expect("reopen")
                .entries()
                .is_empty()
        );
    }

    #[test]
    fn login_recovery_unreadable_config_fails_closed() {
        let (_dir, path) = temp_ledger();
        let target = ForeignShortcutKey::new(MUTTER, "switch-windows").expect("target");
        seed_applied(&path, &target.ledger_key(), &["<Alt>Tab"], &["stripped"]);
        let fake = shell_config_fake(&[], &[]);
        fake.plant(MUTTER, "switch-windows", &["stripped"]);
        fake.fail_gets.lock().expect("fail gets").insert((
            "org.gnome.shell".to_owned(),
            "enabled-extensions".to_owned(),
        ));
        let store = fake.fake_store();
        let outcome = recover_orphaned_shortcuts_at(&path, &store, &[]).expect("recover");
        assert_eq!(outcome, RecoverOutcome::ExtensionStateUnknown);
        assert!(fake.set_calls().is_empty());
        assert_eq!(fake.value(MUTTER, "switch-windows"), words(&["stripped"]));
        assert!(
            ShortcutPreimageLedger::<Vec<String>>::open(&path)
                .expect("reopen")
                .entries()
                .len()
                == 1
        );
    }

    /// Real compiled-fixture round trip under a per-child `keyfile`
    /// backend: a foreign-named stock schema compiled into a temp
    /// `--schemadir`, values isolated under a temp `XDG_CONFIG_HOME`.
    /// Skips (does not fail) when the host lacks the tools or when
    /// `GSETTINGS_BACKEND` is already set in this process.
    #[test]
    fn compiled_foreign_fixture_apply_and_restore() {
        if std::env::var_os("GSETTINGS_BACKEND").is_some_and(|v| !v.is_empty()) {
            return;
        }
        let glib_compile_ok = std::process::Command::new("glib-compile-schemas")
            .arg("--version")
            .output()
            .is_ok_and(|output| output.status.success());
        // Launch only: gsettings exits 1 even for `--version` when the
        // host has no schemas installed.
        let gsettings_ok = std::process::Command::new("gsettings")
            .arg("--version")
            .env("DBUS_SESSION_BUS_ADDRESS", "disabled:")
            .output()
            .is_ok();
        if !glib_compile_ok || !gsettings_ok {
            return;
        }
        let schema_dir = tempfile::tempdir().expect("schema tempdir");
        let config_dir = tempfile::tempdir().expect("config tempdir");
        let schema_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<schemalist>
  <schema id="org.gnome.mutter.keybindings" path="/org/gnome/mutter/keybindings/">
    <key name="switch-windows" type="as">
      <default>['&lt;Super&gt;Tab']</default>
    </key>
  </schema>
</schemalist>
"#;
        std::fs::write(
            schema_dir
                .path()
                .join("org.gnome.mutter.keybindings.gschema.xml"),
            schema_xml,
        )
        .expect("schema xml");
        let compiled = std::process::Command::new("glib-compile-schemas")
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
                "DBUS_SESSION_BUS_ADDRESS".to_owned(),
                "disabled:".to_owned(),
            ),
            (
                "XDG_CONFIG_HOME".to_owned(),
                config_dir.path().to_string_lossy().into_owned(),
            ),
        ];
        let target = ForeignShortcutKey::new(MUTTER, "switch-windows").expect("target");
        let defaults = store
            .get_strv(MUTTER, "switch-windows", &env)
            .expect("compiled default reads");
        if defaults != words(&["<Super>Tab"]) {
            // The host system schema shadowed the fixture dir; this
            // environment cannot prove the fixture path, so skip
            // rather than touch real state through the wrong schema.
            return;
        }
        let (_ledger_dir, path) = temp_ledger();
        let mut locked = LockedGnomeShortcutLedger::open(&path).expect("open");
        let intended = words(&["<Super>Tab", "mystery-entry"]);
        locked
            .apply_one(&target, &defaults, &intended, &store, &env, always())
            .expect("fixture apply");
        assert_eq!(
            store
                .get_strv(MUTTER, "switch-windows", &env)
                .expect("read back"),
            intended
        );
        let outcome = locked
            .restore_all(&store, &env, always())
            .expect("fixture restore");
        assert_eq!(outcome.restored, vec![target.ledger_key()]);
        assert_eq!(
            store
                .get_strv(MUTTER, "switch-windows", &env)
                .expect("restored read"),
            defaults
        );
        let _ = GNOME_SCHEMA_ID;
    }
}
