//! Durable first-touch preimages for explicit host shortcut mutations.
//!
//! One shared ledger records, per host-supplied key, the exact native value
//! observed before OmniTiler first touches that key (`original`, immutable)
//! plus a single tagged state:
//!
//! - `Applied(v)` — `v` was written by OmniTiler and verified by exact host
//!   readback; the entry is settled at its owned value.
//! - `Pending { before, intended }` — an apply was persisted before
//!   dispatch: `before` is the exact freshly read owned value the apply
//!   started from, `intended` is the exact value it writes (or wrote) to
//!   the host. Readback has not been verified yet (or a crash intervened).
//!
//! There is deliberately only one state slot: authorized host values are
//! exactly the fresh `before` and the `intended` of the newest pending
//! dispatch, plus the settled `Applied` value. Superseding a pending apply
//! rotates `before` to the exact freshly read owned value, so a landed but
//! unverified value stays recoverable and stale states are dropped rather
//! than ever being authorized again.
//!
//! Future hosts plug in their own native representation as the generic `V`:
//! ordered multi-chord values (`Vec<String>`), absence/inherited sentinels
//! (`Option<…>` or a host enum), and native toggles/SPI structs all fit
//! without this module imposing any host serialization. The phase tags
//! (`Applied` / `Pending`) keep state distinct even when `V` itself is
//! optional: a verified native absence is `Applied(None)`-shaped on disk,
//! never confused with "no recorded state". Chord stripping is provided
//! separately by [`strip_colliding_chords`], which only ever removes exact
//! colliding chord strings and never parses or rewrites the rest.
//!
//! ## Lifecycle (explicit calls only; no startup, background, or lock churn)
//!
//! 1. Freshly read the host value `before`, then
//!    [`ShortcutPreimageLedger::prepare`] it together with the exact
//!    intended replacement. For a new key, `before` becomes the immutable
//!    first-touch original. The `Pending { before, intended }` state is
//!    atomically published — and the parent directory synced — *before*
//!    returning, so the pair is durable before the first host write. For
//!    an existing entry, `before` must exactly equal a currently owned
//!    value (the settled `Applied` value, or a pending `before`/`intended`
//!    either of which may be what the host now holds); anything else is
//!    external drift and is refused rather than silently claimed.
//! 2. Write the host through the caller's own mechanism.
//! 3. Re-read the host; only if the readback exactly equals the recorded
//!    `intended`, call [`ShortcutPreimageLedger::record_applied`], which
//!    settles the entry at `Applied(intended)`. An unknown or mismatched
//!    readback is never recorded.
//! 4. Restore is conditional: freshly read the host value and ask
//!    [`ShortcutPreimageLedger::plan_restore`]. Restoring the original is
//!    authorized only when the fresh read exactly equals a value this entry
//!    currently owns (see above). A fresh read equal to the original needs
//!    no write ([`RestorePlanEntry::AlreadyRestored`]). Any other value is
//!    preserved and reported, never overwritten. After a verified restore,
//!    [`ShortcutPreimageLedger::confirm_restored`] removes the entry
//!    durably.
//!
//! ## Crash semantics
//!
//! - Crash after `prepare` but before the host write: `Pending` survives
//!   with the host still at `before`; restore planning recognizes `before`.
//! - Crash after the host write but before readback is recorded: the host
//!   holds exactly `intended`, which restore planning (e.g. login-time
//!   orphan restore) recognizes — or the caller verifies the readback and
//!   adopts it via `record_applied`. A third, externally edited value is
//!   never adopted or overwritten.
//! - Crash during a superseding apply: preparing the newest intended value
//!   rotates `before` to the exact freshly read owned value (which may be
//!   the previous pending's landed `intended`), so an interruption before
//!   the newest dispatch still leaves the live value recoverable, and no
//!   stale value is authorized.
//! - Failed or partial restores retain their entries; only a verified
//!   `confirm_restored` removes one.
//!
//! ## Durability fencing
//!
//! Publishing renames a synced same-directory temporary into place and then
//! syncs the parent directory (on Unix) before any mutator returns success,
//! so a successful return authorizes a host write only against durable
//! state. If the rename committed but the directory sync fails, the
//! in-memory change is kept (it matches the committed rename) and the
//! ledger is fenced: further mutators refuse until a directory sync
//! succeeds. If publishing fails before the rename, in-memory changes are
//! rolled back. `open` likewise syncs the parent directory of an existing
//! ledger before handing it out, refusing to open an unfenced ledger.
//!
//! The ledger file is a versioned JSON document. Reads are bounded by
//! [`MAX_LEDGER_BYTES`]. A structurally corrupt, oversized, or
//! unknown-version file is refused and left byte-for-byte unchanged — it is
//! never silently reset, because that would destroy recovery information.
//! Concurrent writers are outside the contract, as in `storage.rs`. The
//! publish helper here is deliberately local rather than shared with
//! `storage.rs`: settings saves intentionally swallow directory-sync
//! failures, while this ledger must propagate them and track whether the
//! rename committed.

use std::collections::BTreeMap;
use std::error::Error;
use std::fmt;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize, de::DeserializeOwned};

/// Ledger document version. Unknown versions are refused, never overwritten.
const LEDGER_VERSION: u64 = 1;

/// Bound applied before parsing. A legitimate ledger is tiny; refusing an
/// oversized file avoids unbounded allocation on corrupt or hostile input.
pub const MAX_LEDGER_BYTES: u64 = 1024 * 1024;

/// The single tagged state of one entry. Exactly one owned value is settled
/// (`Applied`), or one apply is in flight between its exact freshly read
/// owned `before` value and its exact `intended` replacement. The tags keep
/// phases distinct on disk even when `V` is itself an optional native
/// value, so a verified native absence is never confused with no state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
enum EntryState<V> {
    Applied(V),
    Pending { before: V, intended: V },
}

/// One durable preimage: the immutable first-touch original plus the current
/// verified value or the pending write's before-and-after values.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PreimageEntry<V> {
    original: V,
    state: EntryState<V>,
}

impl<V> PreimageEntry<V> {
    /// The exact value observed before OmniTiler first touched the key.
    /// Never overwritten after recording.
    pub fn original(&self) -> &V {
        &self.original
    }

    /// The settled verified value, when this entry is `Applied`. When `V`
    /// is itself optional, a verified native absence returns `Some(&None)`.
    pub fn applied(&self) -> Option<&V> {
        match &self.state {
            EntryState::Applied(value) => Some(value),
            EntryState::Pending { .. } => None,
        }
    }

    /// The exact freshly read owned value a pending apply started from, when
    /// this entry is `Pending`.
    pub fn pending_before(&self) -> Option<&V> {
        match &self.state {
            EntryState::Applied(_) => None,
            EntryState::Pending { before, .. } => Some(before),
        }
    }

    /// The exact intended value of a pending apply that has been persisted
    /// but not yet verified by readback, when this entry is `Pending`.
    pub fn pending_intended(&self) -> Option<&V> {
        match &self.state {
            EntryState::Applied(_) => None,
            EntryState::Pending { intended, .. } => Some(intended),
        }
    }
}

/// Outcome of [`ShortcutPreimageLedger::prepare`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrepareOutcome {
    /// A new first-touch entry was recorded in its `Pending` state and
    /// published durably. The caller may now dispatch the host write.
    Recorded,
    /// An existing entry was put into (or rotated to) the prepared
    /// `Pending { before, intended }` state and published durably. The
    /// caller may now dispatch the host write.
    PendingRecorded,
    /// The entry already holds exactly this `Pending { before, intended }`
    /// pair durably; nothing was published. The caller may dispatch (or
    /// re-dispatch) the write.
    AlreadyRecorded,
}

/// Decision returned by [`ShortcutPreimageLedger::plan_restore`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestorePlanEntry<'a, V> {
    /// The host still holds a value this entry currently owns (the settled
    /// `Applied` value, or a pending `before`/`intended`); writing this
    /// original back is authorized.
    RestoreOriginal(&'a V),
    /// The host already holds exactly the recorded original: restoration is
    /// complete and no write is needed. The caller may verify and call
    /// [`ShortcutPreimageLedger::confirm_restored`] to drop the entry.
    AlreadyRestored,
    /// Do not write the host: the fresh read matches no value this entry
    /// owns (an external edit or other foreign state). The entry is
    /// retained for a later retry or for the caller to surface to the user.
    Preserve,
}

/// On-disk envelope. Unknown fields are refused so a future format change
/// cannot be silently misread by this version.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LedgerDocument<V> {
    version: u64,
    entries: BTreeMap<String, PreimageEntry<V>>,
}

/// Borrowed projection used only for serialization at publish time.
#[derive(Serialize)]
struct PersistedDocument<'a, V> {
    version: u64,
    entries: &'a BTreeMap<String, PreimageEntry<V>>,
}

/// A publish failure. `committed` reports whether the atomic rename already
/// happened: if so, in-memory state must keep the change (memory matches
/// disk) and the ledger is fenced until a directory sync succeeds; if not,
/// in-memory changes are rolled back.
struct PersistFailure {
    error: PreimageLedgerError,
    committed: bool,
}

/// Persistent preimage ledger over host-native values of type `V`.
///
/// `V` is the caller's native value representation and must round-trip
/// through serde JSON exactly: equality is the safety mechanism, so a lossy
/// or normalizing representation would weaken every guarantee above.
#[derive(Debug)]
pub struct ShortcutPreimageLedger<V> {
    path: PathBuf,
    entries: BTreeMap<String, PreimageEntry<V>>,
    /// Set when a rename committed but its parent-directory sync failed.
    /// Mutators refuse (after a resync attempt) while fenced.
    unsynced: bool,
}

impl<V: Clone + PartialEq + Serialize + DeserializeOwned> ShortcutPreimageLedger<V> {
    /// Open the ledger at a caller-selected `path`.
    ///
    /// A missing file yields an empty ledger and creates nothing on disk
    /// until the first publish. A corrupt, oversized, or unknown-version
    /// file returns an error and is left byte-for-byte unchanged. For an
    /// existing file, the parent directory is synced before the ledger is
    /// handed out; a sync failure refuses the open rather than returning an
    /// unfenced ledger.
    pub fn open(path: impl Into<PathBuf>) -> Result<Self, PreimageLedgerError> {
        let path = path.into();
        let file = match File::open(&path) {
            Ok(file) => file,
            Err(source) if source.kind() == io::ErrorKind::NotFound => {
                return Ok(Self {
                    path,
                    entries: BTreeMap::new(),
                    unsynced: false,
                });
            }
            Err(source) => {
                return Err(PreimageLedgerError::Io { path, source });
            }
        };
        let mut bytes = Vec::new();
        file.take(MAX_LEDGER_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|source| PreimageLedgerError::Io {
                path: path.clone(),
                source,
            })?;
        if bytes.len() as u64 > MAX_LEDGER_BYTES {
            return Err(PreimageLedgerError::TooLarge {
                path,
                size: bytes.len() as u64,
                limit: MAX_LEDGER_BYTES,
            });
        }
        // Classify the envelope version before parsing entry shapes, so an
        // older/newer format is refused as unsupported rather than as a
        // shape-corrupt document of this version.
        #[derive(Deserialize)]
        struct VersionProbe {
            version: u64,
        }
        let probe: VersionProbe =
            serde_json::from_slice(&bytes).map_err(|error| PreimageLedgerError::Corrupt {
                path: path.clone(),
                reason: error.to_string(),
            })?;
        if probe.version != LEDGER_VERSION {
            return Err(PreimageLedgerError::UnsupportedVersion {
                path,
                found: probe.version,
            });
        }
        let document: LedgerDocument<V> =
            serde_json::from_slice(&bytes).map_err(|error| PreimageLedgerError::Corrupt {
                path: path.clone(),
                reason: error.to_string(),
            })?;
        // The file exists, so its directory must exist too. Sync it before
        // handing out the ledger: a later no-op prepare (identical pending)
        // authorizes a host write without publishing, and that authorization
        // is only sound against a synced directory.
        sync_directory(parent_directory(&path)).map_err(|source| PreimageLedgerError::Io {
            path: path.clone(),
            source,
        })?;
        Ok(Self {
            path,
            entries: document.entries,
            unsynced: false,
        })
    }

    /// Put `key` into the `Pending { before, intended }` state and publish
    /// durably before returning, so the caller may safely dispatch the host
    /// write only after this succeeds.
    ///
    /// `before` is the host value freshly read for this call. For a new key
    /// it is recorded as the immutable first-touch original. For an existing
    /// entry it must exactly equal a currently owned value — the settled
    /// `Applied` value, or either side of a pending pair (the host may hold
    /// `before` if dispatch never landed, or `intended` if it did). The new
    /// pending state rotates `before` to this exact fresh read, so after a
    /// superseding prepare the only authorized values are this `before` and
    /// the new `intended`; stale states are dropped. Anything else is
    /// external drift over an owned entry and is refused with
    /// [`PreimageLedgerError::DriftDetected`] rather than silently claimed.
    /// Re-preparing the identical pair is a no-op
    /// ([`PrepareOutcome::AlreadyRecorded`]) and publishes nothing.
    pub fn prepare(
        &mut self,
        key: impl Into<String>,
        before: V,
        intended: V,
    ) -> Result<PrepareOutcome, PreimageLedgerError> {
        let key = key.into();
        if key.is_empty() {
            return Err(PreimageLedgerError::InvalidKey);
        }
        self.ensure_synced()?;

        enum Action {
            Create,
            ReplacePending,
            Noop,
        }
        let action = match self.entries.get(&key) {
            None => Action::Create,
            Some(entry) => {
                let (noop, owned) = match &entry.state {
                    EntryState::Applied(applied) => (false, applied == &before),
                    EntryState::Pending {
                        before: pending_before,
                        intended: pending_intended,
                    } => (
                        pending_before == &before && pending_intended == &intended,
                        pending_before == &before || pending_intended == &before,
                    ),
                };
                if !owned {
                    return Err(PreimageLedgerError::DriftDetected { key });
                }
                if noop {
                    Action::Noop
                } else {
                    Action::ReplacePending
                }
            }
        };

        match action {
            Action::Noop => Ok(PrepareOutcome::AlreadyRecorded),
            Action::Create => {
                self.entries.insert(
                    key.clone(),
                    PreimageEntry {
                        original: before.clone(),
                        state: EntryState::Pending { before, intended },
                    },
                );
                match self.persist() {
                    Ok(()) => Ok(PrepareOutcome::Recorded),
                    Err(failure) => {
                        if !failure.committed {
                            self.entries.remove(&key);
                        }
                        Err(failure.error)
                    }
                }
            }
            Action::ReplacePending => {
                let old_state = match self.entries.get_mut(&key) {
                    Some(entry) => std::mem::replace(
                        &mut entry.state,
                        EntryState::Pending { before, intended },
                    ),
                    None => {
                        return Err(PreimageLedgerError::UnknownKey { key });
                    }
                };
                match self.persist() {
                    Ok(()) => Ok(PrepareOutcome::PendingRecorded),
                    Err(failure) => {
                        if !failure.committed
                            && let Some(entry) = self.entries.get_mut(&key)
                        {
                            entry.state = old_state;
                        }
                        Err(failure.error)
                    }
                }
            }
        }
    }

    /// Settle a prepared `key` at `Applied(verified)` after the caller has
    /// freshly read the host and found it holds exactly the pending
    /// `intended` value, and publish durably before returning. The
    /// first-touch original is never touched.
    ///
    /// Refused when the key was never prepared, when no apply is pending,
    /// or when `verified` does not exactly equal the recorded `intended`
    /// value — an unknown readback is never adopted as authority. This is
    /// also the adoption path after a crash between dispatch and readback:
    /// reopen, freshly read, and record only on exact intended equality.
    pub fn record_applied(&mut self, key: &str, verified: V) -> Result<(), PreimageLedgerError> {
        self.ensure_synced()?;
        let old_state = {
            let entry =
                self.entries
                    .get_mut(key)
                    .ok_or_else(|| PreimageLedgerError::UnknownKey {
                        key: key.to_owned(),
                    })?;
            match &entry.state {
                EntryState::Applied(_) => {
                    return Err(PreimageLedgerError::NoPendingApply {
                        key: key.to_owned(),
                    });
                }
                EntryState::Pending { intended, .. } if *intended != verified => {
                    return Err(PreimageLedgerError::ReadbackMismatch {
                        key: key.to_owned(),
                    });
                }
                EntryState::Pending { .. } => {}
            }
            std::mem::replace(&mut entry.state, EntryState::Applied(verified))
        };
        match self.persist() {
            Ok(()) => Ok(()),
            Err(failure) => {
                if !failure.committed
                    && let Some(entry) = self.entries.get_mut(key)
                {
                    entry.state = old_state;
                }
                Err(failure.error)
            }
        }
    }

    /// Decide whether `key` may be conditionally restored given the freshly
    /// read host value `current`. Returns `None` for unknown keys.
    ///
    /// A fresh read equal to the original always needs no write. Otherwise
    /// restoring is authorized only from a value this entry currently owns:
    /// the settled `Applied` value, or either side of a pending pair (its
    /// `before` if the interrupted dispatch never landed, its `intended` if
    /// it did — orphan restore). Any other value is preserved and reported.
    /// This function never writes anything; the caller performs the host
    /// write and then verifies it (see [`Self::confirm_restored`]).
    pub fn plan_restore<'a>(&'a self, key: &str, current: &V) -> Option<RestorePlanEntry<'a, V>> {
        let entry = self.entries.get(key)?;
        if current == &entry.original {
            return Some(RestorePlanEntry::AlreadyRestored);
        }
        let owned = match &entry.state {
            EntryState::Applied(applied) => applied == current,
            EntryState::Pending { before, intended } => before == current || intended == current,
        };
        Some(if owned {
            RestorePlanEntry::RestoreOriginal(&entry.original)
        } else {
            RestorePlanEntry::Preserve
        })
    }

    /// Complete a conditional restore of `key`: the caller has written the
    /// original to the host (or found it already there) and verified by
    /// exact readback that the host now holds `restored`. The entry is then
    /// removed and published durably.
    ///
    /// A readback that does not exactly equal the recorded original is
    /// refused and the entry is retained for retry.
    pub fn confirm_restored(&mut self, key: &str, restored: &V) -> Result<(), PreimageLedgerError> {
        self.ensure_synced()?;
        let matches_original = {
            let entry = self
                .entries
                .get(key)
                .ok_or_else(|| PreimageLedgerError::UnknownKey {
                    key: key.to_owned(),
                })?;
            &entry.original == restored
        };
        if !matches_original {
            return Err(PreimageLedgerError::ReadbackMismatch {
                key: key.to_owned(),
            });
        }
        let removed = self.entries.remove(key);
        match self.persist() {
            Ok(()) => Ok(()),
            Err(failure) => {
                if !failure.committed
                    && let Some(entry) = removed
                {
                    self.entries.insert(key.to_owned(), entry);
                }
                Err(failure.error)
            }
        }
    }

    /// The durable entry for `key`, if any.
    pub fn get(&self, key: &str) -> Option<&PreimageEntry<V>> {
        self.entries.get(key)
    }

    /// All entries, keyed by host-supplied key in sorted order. Includes
    /// pending and partially restored entries, which are retained until a
    /// verified restore confirms them.
    pub fn entries(&self) -> &BTreeMap<String, PreimageEntry<V>> {
        &self.entries
    }

    /// The path this ledger publishes to.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Refuse work while a previous publish committed its rename but could
    /// not sync the parent directory. The rename is already in place, so
    /// syncing the directory now is exactly the missing durability step; if
    /// it still fails, the ledger stays fenced.
    fn ensure_synced(&mut self) -> Result<(), PreimageLedgerError> {
        if self.unsynced {
            sync_directory(parent_directory(&self.path)).map_err(|source| {
                PreimageLedgerError::Io {
                    path: self.path.clone(),
                    source,
                }
            })?;
            self.unsynced = false;
        }
        Ok(())
    }

    fn persist(&mut self) -> Result<(), PersistFailure> {
        let document = PersistedDocument {
            version: LEDGER_VERSION,
            entries: &self.entries,
        };
        let failure = |error: PreimageLedgerError| PersistFailure {
            error,
            committed: false,
        };
        let bytes = serde_json::to_vec(&document)
            .map_err(|error| failure(PreimageLedgerError::Serialize(error.to_string())))?;
        let size = bytes.len() as u64;
        if size > MAX_LEDGER_BYTES {
            return Err(failure(PreimageLedgerError::TooLarge {
                path: self.path.clone(),
                size,
                limit: MAX_LEDGER_BYTES,
            }));
        }
        match write_atomic(&self.path, &bytes) {
            Ok(()) => {
                self.unsynced = false;
                Ok(())
            }
            Err(publish) => {
                if publish.committed {
                    // Memory matches the committed rename; only the
                    // directory sync is outstanding, so fence instead of
                    // rolling back.
                    self.unsynced = true;
                }
                Err(PersistFailure {
                    error: PreimageLedgerError::Io {
                        path: self.path.clone(),
                        source: publish.source,
                    },
                    committed: publish.committed,
                })
            }
        }
    }
}

/// Remove exactly the `colliding` chord strings from an ordered native chord
/// list, preserving every other chord — including unknown/native strings
/// this module cannot parse, duplicates, empty strings, and relative order.
///
/// Comparison is exact string equality against each colliding chord; nothing
/// is normalized, parsed, or reformatted. When every chord collides the
/// result is empty; mapping that to a host's native "no binding"
/// representation is the caller's job. When nothing collides, the result is
/// a clone of the input.
pub fn strip_colliding_chords(chords: &[String], colliding: &[String]) -> Vec<String> {
    if colliding.is_empty() {
        return chords.to_vec();
    }
    chords
        .iter()
        .filter(|chord| !colliding.iter().any(|other| other == *chord))
        .cloned()
        .collect()
}

/// Why publishing failed. `committed` becomes true only once the atomic
/// rename has happened; a directory-sync failure after that point is a
/// committed-but-unsynced failure, unlike every pre-rename failure.
struct PublishFailure {
    source: io::Error,
    committed: bool,
}

/// Same-directory temporary file, `sync_all`, atomic rename, then parent
/// directory sync. Unlike `storage.rs::write_atomic`, a directory-sync
/// failure is propagated (marked committed) because callers here must not
/// authorize a host write until the rename is durable.
fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), PublishFailure> {
    let uncommitted = |source: io::Error| PublishFailure {
        source,
        committed: false,
    };
    let parent = parent_directory(path);
    fs::create_dir_all(parent).map_err(uncommitted)?;
    let mut temp = tempfile::Builder::new()
        .prefix(".preimage-ledger.")
        .suffix(".tmp")
        .tempfile_in(parent)
        .map_err(uncommitted)?;
    temp.as_file_mut().write_all(bytes).map_err(uncommitted)?;
    temp.as_file().sync_all().map_err(uncommitted)?;
    temp.persist(path).map_err(|error| PublishFailure {
        source: error.error,
        committed: false,
    })?;
    sync_directory(parent).map_err(|source| PublishFailure {
        source,
        committed: true,
    })?;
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

/// Ledger failures. Structural problems (I/O, corrupt or unknown-version
/// documents) leave the on-disk file untouched; contract violations
/// (unknown key, unverified readback, drift) leave the ledger unchanged.
#[derive(Debug)]
pub enum PreimageLedgerError {
    Io {
        path: PathBuf,
        source: io::Error,
    },
    Corrupt {
        path: PathBuf,
        reason: String,
    },
    UnsupportedVersion {
        path: PathBuf,
        found: u64,
    },
    TooLarge {
        path: PathBuf,
        size: u64,
        limit: u64,
    },
    Serialize(String),
    UnknownKey {
        key: String,
    },
    ReadbackMismatch {
        key: String,
    },
    NoPendingApply {
        key: String,
    },
    DriftDetected {
        key: String,
    },
    InvalidKey,
}

impl fmt::Display for PreimageLedgerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, source } => {
                write!(f, "preimage ledger {}: {source}", path.display())
            }
            Self::Corrupt { path, reason } => {
                write!(f, "preimage ledger {} is corrupt: {reason}", path.display())
            }
            Self::UnsupportedVersion { path, found } => write!(
                f,
                "preimage ledger {} has unsupported version {found}",
                path.display()
            ),
            Self::TooLarge { path, size, limit } => write!(
                f,
                "preimage ledger {} is {size} bytes, over the {limit}-byte limit",
                path.display()
            ),
            Self::Serialize(reason) => write!(f, "preimage ledger serialization failed: {reason}"),
            Self::UnknownKey { key } => {
                write!(f, "no preimage entry recorded for key {key:?}")
            }
            Self::ReadbackMismatch { key } => write!(
                f,
                "verified readback for key {key:?} does not equal the value recorded in the ledger"
            ),
            Self::NoPendingApply { key } => write!(
                f,
                "no pending apply recorded for key {key:?}; prepare it before recording an applied value"
            ),
            Self::DriftDetected { key } => write!(
                f,
                "host value for key {key:?} has drifted from every state the preimage ledger owns; refusing to apply over it"
            ),
            Self::InvalidKey => write!(f, "preimage ledger key must not be empty"),
        }
    }
}

impl Error for PreimageLedgerError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use tempfile::TempDir;

    type StrvLedger = ShortcutPreimageLedger<Vec<String>>;

    fn v(words: &[&str]) -> Vec<String> {
        words.iter().map(|word| word.to_string()).collect()
    }

    fn ledger_path(dir: &TempDir) -> PathBuf {
        dir.path().join("ledger.json")
    }

    /// Minimal fake host: a key/value map with injectable write failures.
    /// The ledger under test never talks to it directly; tests drive the
    /// documented caller sequence (prepare -> host write -> verify readback
    /// -> record) exactly as a real host backend would. Dropping and
    /// reopening the ledger simulates a crash at that exact point.
    #[derive(Default)]
    struct FakeHost {
        values: BTreeMap<String, Vec<String>>,
        fail_writes: bool,
    }

    impl FakeHost {
        fn read(&self, key: &str) -> Vec<String> {
            self.values.get(key).cloned().unwrap_or_default()
        }

        fn write(&mut self, key: &str, value: Vec<String>) -> Result<(), &'static str> {
            if self.fail_writes {
                return Err("injected host write failure");
            }
            self.values.insert(key.to_string(), value);
            Ok(())
        }
    }

    /// Full verified apply for one key through the documented sequence.
    fn apply(ledger: &mut StrvLedger, host: &mut FakeHost, key: &str, intended: Vec<String>) {
        let current = host.read(key);
        ledger
            .prepare(key, current, intended.clone())
            .expect("prepare");
        host.write(key, intended.clone()).expect("host write");
        assert_eq!(host.read(key), intended, "readback must match intent");
        ledger
            .record_applied(key, intended)
            .expect("record applied");
    }

    /// Full verified conditional restore for one key; returns false when the
    /// ledger prescribes preserving the host value.
    fn restore(ledger: &mut StrvLedger, host: &mut FakeHost, key: &str) -> bool {
        let current = host.read(key);
        match ledger.plan_restore(key, &current) {
            Some(RestorePlanEntry::RestoreOriginal(original)) => {
                let original = original.clone();
                host.write(key, original.clone()).expect("host write");
                assert_eq!(host.read(key), original);
                ledger
                    .confirm_restored(key, &original)
                    .expect("confirm restored");
                true
            }
            Some(RestorePlanEntry::AlreadyRestored) => {
                let original = ledger.get(key).expect("entry").original().clone();
                ledger
                    .confirm_restored(key, &original)
                    .expect("confirm restored");
                true
            }
            Some(RestorePlanEntry::Preserve) => false,
            None => panic!("unknown key {key}"),
        }
    }

    #[test]
    fn strip_removes_only_colliding_chords_preserving_order_unknowns_and_duplicates() {
        let original = v(&[
            "<Super>q",
            "weird::unparsed+native<Thing>",
            "<Super>a",
            "<Super>q",
            "",
            "<Ctrl><Alt>b",
            "<Super>a",
        ]);
        let stripped = strip_colliding_chords(&original, &v(&["<Super>a"]));
        assert_eq!(
            stripped,
            v(&[
                "<Super>q",
                "weird::unparsed+native<Thing>",
                "<Super>q",
                "",
                "<Ctrl><Alt>b",
            ])
        );

        // No collision and no colliding list both keep every chord in order.
        assert_eq!(
            strip_colliding_chords(&original, &v(&["<Super>absent"])),
            original
        );
        assert_eq!(strip_colliding_chords(&original, &[]), original);

        // Every chord colliding strips everything; the caller maps the empty
        // list to its native "no binding" representation.
        assert!(strip_colliding_chords(&v(&["x", "x"]), &v(&["x"])).is_empty());
    }

    #[test]
    fn apply_twice_keeps_first_touch_original() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = ledger_path(&dir);
        let mut host = FakeHost::default();
        host.values.insert("k".into(), v(&["orig-1", "orig-2"]));

        let mut ledger = StrvLedger::open(&path).expect("open");
        assert_eq!(
            ledger
                .prepare("k", host.read("k"), v(&["applied-1"]))
                .expect("prepare first"),
            PrepareOutcome::Recorded
        );
        host.write("k", v(&["applied-1"])).expect("host write");
        ledger
            .record_applied("k", v(&["applied-1"]))
            .expect("record");

        // Second apply passes the freshly read host value (the settled
        // applied value) as `before`; the original is kept.
        assert_eq!(
            ledger
                .prepare("k", host.read("k"), v(&["applied-2"]))
                .expect("prepare second"),
            PrepareOutcome::PendingRecorded
        );
        host.write("k", v(&["applied-2"])).expect("host write");
        ledger
            .record_applied("k", v(&["applied-2"]))
            .expect("record");

        let reopened = StrvLedger::open(&path).expect("reopen");
        let entry = reopened.get("k").expect("entry survives reopen");
        assert_eq!(entry.original(), &v(&["orig-1", "orig-2"]));
        assert_eq!(entry.applied(), Some(&v(&["applied-2"])));
        assert_eq!(entry.pending_before(), None);
        assert_eq!(entry.pending_intended(), None);
    }

    #[test]
    fn first_apply_crash_before_write_keeps_paired_pending_and_original_state() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = ledger_path(&dir);
        let mut host = FakeHost::default();
        host.values.insert("k".into(), v(&["orig"]));

        let mut ledger = StrvLedger::open(&path).expect("open");
        assert_eq!(
            ledger
                .prepare("k", host.read("k"), v(&["intended"]))
                .expect("prepare"),
            PrepareOutcome::Recorded
        );
        assert!(path.exists(), "pending pair publishes before host writes");
        // Crash here: host write never dispatched.
        drop(ledger);

        let reopened = StrvLedger::open(&path).expect("reopen");
        let entry = reopened.get("k").expect("prepared entry is durable");
        assert_eq!(entry.original(), &v(&["orig"]));
        assert_eq!(entry.applied(), None);
        assert_eq!(entry.pending_before(), Some(&v(&["orig"])));
        assert_eq!(entry.pending_intended(), Some(&v(&["intended"])));
        // Host still holds the original: nothing to write.
        assert_eq!(
            reopened.plan_restore("k", &host.read("k")),
            Some(RestorePlanEntry::AlreadyRestored)
        );
        // The recorded intended is recognized if it ever lands...
        assert_eq!(
            reopened.plan_restore("k", &v(&["intended"])),
            Some(RestorePlanEntry::RestoreOriginal(&v(&["orig"])))
        );
        // ...but a third value never is.
        assert_eq!(
            reopened.plan_restore("k", &v(&["third"])),
            Some(RestorePlanEntry::Preserve)
        );
    }

    #[test]
    fn first_apply_crash_after_write_orphan_restores_from_intended() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = ledger_path(&dir);
        let mut host = FakeHost::default();
        host.values.insert("k".into(), v(&["orig"]));

        let mut ledger = StrvLedger::open(&path).expect("open");
        ledger
            .prepare("k", host.read("k"), v(&["intended"]))
            .expect("prepare");
        host.write("k", v(&["intended"])).expect("host write");
        // Crash after dispatch, before verified readback is recorded.
        drop(ledger);

        let mut reopened = StrvLedger::open(&path).expect("reopen orphan");
        let entry = reopened.get("k").expect("pending entry survives");
        assert_eq!(entry.original(), &v(&["orig"]));
        assert_eq!(entry.applied(), None, "unverified apply is not adopted");
        assert_eq!(entry.pending_intended(), Some(&v(&["intended"])));
        // Login-time orphan restore recognizes the exact intended state.
        assert!(restore(&mut reopened, &mut host, "k"));
        assert_eq!(host.read("k"), v(&["orig"]));
        assert!(
            reopened.get("k").is_none(),
            "verified restore removes entry"
        );
    }

    #[test]
    fn subsequent_apply_crash_before_write_restores_from_before() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = ledger_path(&dir);
        let mut host = FakeHost::default();
        host.values.insert("k".into(), v(&["orig"]));

        let mut ledger = StrvLedger::open(&path).expect("open");
        apply(&mut ledger, &mut host, "k", v(&["applied-1"]));

        // Second apply prepares Pending{before: applied-1, intended:
        // applied-2} but crashes before the host write is dispatched.
        assert_eq!(
            ledger
                .prepare("k", host.read("k"), v(&["applied-2"]))
                .expect("prepare second"),
            PrepareOutcome::PendingRecorded
        );
        drop(ledger);

        let mut reopened = StrvLedger::open(&path).expect("reopen");
        let entry = reopened.get("k").expect("entry survives crash");
        assert_eq!(entry.original(), &v(&["orig"]));
        assert_eq!(entry.applied(), None, "settled value superseded by pending");
        assert_eq!(entry.pending_before(), Some(&v(&["applied-1"])));
        assert_eq!(entry.pending_intended(), Some(&v(&["applied-2"])));
        // Host still holds `before`: restore from there.
        assert_eq!(host.read("k"), v(&["applied-1"]));
        assert!(restore(&mut reopened, &mut host, "k"));
        assert_eq!(host.read("k"), v(&["orig"]));
    }

    #[test]
    fn subsequent_apply_crash_after_write_recognizes_both_pending_sides_only() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = ledger_path(&dir);
        let mut host = FakeHost::default();
        host.values.insert("k".into(), v(&["orig"]));

        let mut ledger = StrvLedger::open(&path).expect("open");
        apply(&mut ledger, &mut host, "k", v(&["applied-1"]));
        ledger
            .prepare("k", host.read("k"), v(&["applied-2"]))
            .expect("prepare second");
        host.write("k", v(&["applied-2"])).expect("host write");
        // Crash after dispatch, before recording the verified readback.
        drop(ledger);

        let mut reopened = StrvLedger::open(&path).expect("reopen");
        let entry = reopened.get("k").expect("entry survives crash");
        assert_eq!(entry.original(), &v(&["orig"]), "first-touch original kept");
        assert_eq!(entry.applied(), None, "unverified intended is not adopted");
        // Both pending sides are recognized...
        assert_eq!(
            reopened.plan_restore("k", &v(&["applied-2"])),
            Some(RestorePlanEntry::RestoreOriginal(&v(&["orig"])))
        );
        assert_eq!(
            reopened.plan_restore("k", &v(&["applied-1"])),
            Some(RestorePlanEntry::RestoreOriginal(&v(&["orig"])))
        );
        // ...a third/externally edited value never is.
        assert_eq!(
            reopened.plan_restore("k", &v(&["external"])),
            Some(RestorePlanEntry::Preserve)
        );

        // Adoption requires an exact intended readback; anything else is
        // refused and the pending apply is retained.
        let error = reopened
            .record_applied("k", v(&["external"]))
            .expect_err("mismatched adoption must be refused");
        assert!(matches!(
            error,
            PreimageLedgerError::ReadbackMismatch { .. }
        ));
        assert_eq!(
            reopened.get("k").expect("entry").pending_intended(),
            Some(&v(&["applied-2"]))
        );

        // Verify the actual host readback and adopt, then restore works.
        reopened
            .record_applied("k", host.read("k"))
            .expect("adopt exact intended after verified readback");
        let entry = reopened.get("k").expect("entry");
        assert_eq!(entry.applied(), Some(&v(&["applied-2"])));
        assert_eq!(entry.pending_intended(), None);
        assert!(restore(&mut reopened, &mut host, "k"));
        assert_eq!(host.read("k"), v(&["orig"]));
    }

    #[test]
    fn interrupted_superseding_apply_keeps_landed_value_recoverable() {
        // Regression: A settled, A->B dispatched and landed (live B), then
        // B->C prepared but interrupted before dispatch. The live B must
        // stay recoverable to the first original, and stale A (different
        // from the original) must no longer be authorized.
        let dir = tempfile::tempdir().expect("tempdir");
        let path = ledger_path(&dir);
        let mut host = FakeHost::default();
        host.values.insert("k".into(), v(&["orig"]));

        let mut ledger = StrvLedger::open(&path).expect("open");
        apply(&mut ledger, &mut host, "k", v(&["a"]));

        // A->B lands, crash before the readback is recorded.
        ledger
            .prepare("k", host.read("k"), v(&["b"]))
            .expect("prepare B");
        host.write("k", v(&["b"])).expect("dispatch B");
        drop(ledger);

        // Supersede with B->C prepared from the exact fresh read B, then
        // crash before C is dispatched. `before` must have rotated to B.
        let mut reopened = StrvLedger::open(&path).expect("reopen after B landed");
        assert_eq!(
            reopened
                .prepare("k", host.read("k"), v(&["c"]))
                .expect("prepare C superseding"),
            PrepareOutcome::PendingRecorded
        );
        let entry = reopened.get("k").expect("entry");
        assert_eq!(entry.original(), &v(&["orig"]), "first-touch original kept");
        assert_eq!(
            entry.pending_before(),
            Some(&v(&["b"])),
            "before rotated to landed B"
        );
        assert_eq!(entry.pending_intended(), Some(&v(&["c"])));
        drop(reopened);

        let mut reopened = StrvLedger::open(&path).expect("reopen after interruption");
        assert_eq!(host.read("k"), v(&["b"]), "C was never dispatched");
        // Live B (the landed value, now `before`) restores to the original.
        assert_eq!(
            reopened.plan_restore("k", &v(&["b"])),
            Some(RestorePlanEntry::RestoreOriginal(&v(&["orig"])))
        );
        // Stale A is no longer an owned state and is refused.
        assert_eq!(
            reopened.plan_restore("k", &v(&["a"])),
            Some(RestorePlanEntry::Preserve)
        );
        assert!(restore(&mut reopened, &mut host, "k"));
        assert_eq!(host.read("k"), v(&["orig"]));
    }

    #[test]
    fn prepare_refuses_to_apply_over_external_drift_on_owned_entries() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = ledger_path(&dir);
        let mut host = FakeHost::default();
        host.values.insert("k".into(), v(&["orig"]));

        let mut ledger = StrvLedger::open(&path).expect("open");
        apply(&mut ledger, &mut host, "k", v(&["applied"]));

        // Settled entry, host externally edited away from our applied
        // value: preparing a new apply over it must refuse, not claim it.
        host.values.insert("k".into(), v(&["user-edit"]));
        let error = ledger
            .prepare("k", host.read("k"), v(&["next"]))
            .expect_err("drift over settled entry must refuse");
        assert!(matches!(error, PreimageLedgerError::DriftDetected { .. }));
        assert_eq!(
            ledger.plan_restore("k", &host.read("k")),
            Some(RestorePlanEntry::Preserve)
        );
        let persisted = StrvLedger::open(&path).expect("reopen");
        let entry = persisted.get("k").expect("entry unchanged on disk");
        assert_eq!(entry.applied(), Some(&v(&["applied"])));
        assert_eq!(entry.pending_intended(), None);

        // Pending entry whose host drifted to a third value likewise
        // refuses a retry prepare instead of adopting the drift as `before`.
        host.values.insert("k2".into(), v(&["orig-2"]));
        ledger
            .prepare("k2", host.read("k2"), v(&["intended-2"]))
            .expect("prepare k2");
        host.values.insert("k2".into(), v(&["drifted"]));
        let error = ledger
            .prepare("k2", host.read("k2"), v(&["intended-2"]))
            .expect_err("drift over pending entry must refuse");
        assert!(matches!(error, PreimageLedgerError::DriftDetected { .. }));
        assert_eq!(
            ledger.get("k2").expect("entry").pending_intended(),
            Some(&v(&["intended-2"]))
        );
    }

    #[test]
    fn restore_requires_owned_equality_and_preserves_external_edits() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = ledger_path(&dir);
        let mut host = FakeHost::default();
        host.values.insert("k".into(), v(&["orig"]));

        let mut ledger = StrvLedger::open(&path).expect("open");
        apply(&mut ledger, &mut host, "k", v(&["applied"]));

        // Exact applied equality authorizes restoring the original; the
        // original itself needs no write; anything else is preserved.
        assert_eq!(
            ledger.plan_restore("k", &v(&["applied"])),
            Some(RestorePlanEntry::RestoreOriginal(&v(&["orig"])))
        );
        assert_eq!(
            ledger.plan_restore("k", &v(&["orig"])),
            Some(RestorePlanEntry::AlreadyRestored)
        );
        assert_eq!(
            ledger.plan_restore("k", &v(&["applied", "external-edit"])),
            Some(RestorePlanEntry::Preserve)
        );

        // An external edit through the fake host is left exactly as-is and
        // the entry is retained for a later attempt.
        host.values.insert("k".into(), v(&["user-edit"]));
        assert!(!restore(&mut ledger, &mut host, "k"));
        assert_eq!(host.read("k"), v(&["user-edit"]));
        assert!(ledger.get("k").is_some(), "drift retains the entry");
    }

    #[test]
    fn already_restored_when_host_holds_original_after_crash_before_confirm() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = ledger_path(&dir);
        let mut host = FakeHost::default();
        host.values.insert("k".into(), v(&["orig"]));

        let mut ledger = StrvLedger::open(&path).expect("open");
        apply(&mut ledger, &mut host, "k", v(&["applied"]));
        // Restore write dispatched, crash before confirm_restored.
        host.write("k", v(&["orig"])).expect("host write");
        drop(ledger);

        let mut reopened = StrvLedger::open(&path).expect("reopen");
        assert_eq!(
            reopened.plan_restore("k", &host.read("k")),
            Some(RestorePlanEntry::AlreadyRestored)
        );
        assert!(restore(&mut reopened, &mut host, "k"), "no write needed");
        assert_eq!(host.read("k"), v(&["orig"]));
        assert!(reopened.get("k").is_none());
    }

    #[test]
    fn partial_restore_failure_retains_entries_and_retry_completes() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = ledger_path(&dir);
        let mut host = FakeHost::default();
        host.values.insert("k1".into(), v(&["orig-1"]));
        host.values.insert("k2".into(), v(&["orig-2"]));

        let mut ledger = StrvLedger::open(&path).expect("open");
        apply(&mut ledger, &mut host, "k1", v(&["applied-1"]));
        apply(&mut ledger, &mut host, "k2", v(&["applied-2"]));

        // k1 restores and confirms; k2's host write fails, so the caller
        // never confirms and the entry must be retained.
        assert!(restore(&mut ledger, &mut host, "k1"));
        host.fail_writes = true;
        let current = host.read("k2");
        let RestorePlanEntry::RestoreOriginal(original) =
            ledger.plan_restore("k2", &current).expect("plan")
        else {
            panic!("expected restore plan for k2");
        };
        assert!(host.write("k2", original.clone()).is_err());
        drop(ledger);

        let mut reopened = StrvLedger::open(&path).expect("reopen");
        assert!(
            reopened.get("k1").is_none(),
            "confirmed restore stays removed"
        );
        assert!(reopened.get("k2").is_some(), "failed restore retains entry");
        assert_eq!(host.read("k2"), v(&["applied-2"]), "host never changed");

        // Retry with a healthy host completes the restore.
        host.fail_writes = false;
        assert!(restore(&mut reopened, &mut host, "k2"));
        assert_eq!(host.read("k2"), v(&["orig-2"]));
        assert!(reopened.entries().is_empty());
    }

    #[test]
    fn confirm_restored_rejects_readback_unequal_to_original() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = ledger_path(&dir);
        let mut host = FakeHost::default();
        host.values.insert("k".into(), v(&["orig"]));

        let mut ledger = StrvLedger::open(&path).expect("open");
        apply(&mut ledger, &mut host, "k", v(&["applied"]));

        let error = ledger
            .confirm_restored("k", &v(&["not-the-original"]))
            .expect_err("mismatched readback must be refused");
        assert!(matches!(
            error,
            PreimageLedgerError::ReadbackMismatch { .. }
        ));
        assert!(ledger.get("k").is_some(), "entry retained on refusal");
        assert!(StrvLedger::open(&path).expect("reopen").get("k").is_some());
    }

    #[test]
    fn record_and_confirm_require_prepared_pending_keys() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = ledger_path(&dir);
        let mut ledger = StrvLedger::open(&path).expect("open");

        let error = ledger
            .record_applied("never-prepared", v(&["x"]))
            .expect_err("record without prepare must be refused");
        assert!(matches!(error, PreimageLedgerError::UnknownKey { .. }));

        let error = ledger
            .confirm_restored("never-prepared", &v(&["x"]))
            .expect_err("confirm without prepare must be refused");
        assert!(matches!(error, PreimageLedgerError::UnknownKey { .. }));

        assert!(matches!(
            ledger
                .prepare("", v(&["x"]), v(&["y"]))
                .expect_err("empty key"),
            PreimageLedgerError::InvalidKey
        ));

        // After a verified record the entry is settled; recording again
        // without a fresh pending apply is refused.
        ledger
            .prepare("k", v(&["orig"]), v(&["applied"]))
            .expect("prepare");
        ledger.record_applied("k", v(&["applied"])).expect("record");
        let error = ledger
            .record_applied("k", v(&["applied"]))
            .expect_err("record without pending must be refused");
        assert!(matches!(error, PreimageLedgerError::NoPendingApply { .. }));
    }

    #[test]
    fn prepare_publish_failure_leaves_no_phantom_entry() {
        let dir = tempfile::tempdir().expect("tempdir");
        // Open while the parent is still absent (empty ledger), then put a
        // regular file where the parent directory must be created, so the
        // publish inside `prepare` (create_dir_all) must fail pre-rename.
        let parent = dir.path().join("home");
        let path = parent.join("ledger.json");

        let mut ledger = StrvLedger::open(&path).expect("missing file opens empty");
        fs::write(&parent, b"x").expect("write blocker file");
        let error = ledger
            .prepare("k", v(&["orig"]), v(&["intended"]))
            .expect_err("publish must fail");
        assert!(matches!(error, PreimageLedgerError::Io { .. }));
        assert!(
            ledger.get("k").is_none(),
            "no in-memory entry may survive a failed publish"
        );
    }

    // Directory sync is a no-op off Unix (`sync_directory`), so an
    // un-syncable parent can only be constructed on Unix.
    #[cfg(unix)]
    #[test]
    fn unsynced_ledger_with_unsyncable_parent_stays_fenced() {
        let dir = tempfile::tempdir().expect("tempdir");

        // Fenced with an un-syncable parent (does not exist): mutators
        // refuse and mutate nothing.
        let mut fenced = ShortcutPreimageLedger::<Vec<String>> {
            path: dir.path().join("gone").join("ledger.json"),
            entries: BTreeMap::new(),
            unsynced: true,
        };
        let error = fenced
            .prepare("k", v(&["orig"]), v(&["intended"]))
            .expect_err("fenced ledger must refuse");
        assert!(matches!(error, PreimageLedgerError::Io { .. }));
        assert!(fenced.entries().is_empty());
        assert!(fenced.unsynced, "still fenced after failed resync");
    }

    #[test]
    fn unsynced_ledger_unfences_once_directory_resync_succeeds() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = ledger_path(&dir);

        // Fencing clears once a directory sync succeeds (the tempdir
        // exists, so syncing it succeeds), and work proceeds normally.
        let mut ledger = StrvLedger::open(&path).expect("open");
        ledger.unsynced = true;
        assert_eq!(
            ledger
                .prepare("k", v(&["orig"]), v(&["intended"]))
                .expect("resync then prepare"),
            PrepareOutcome::Recorded
        );
        assert!(!ledger.unsynced);
    }

    #[test]
    fn missing_file_opens_empty_and_creates_nothing() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = ledger_path(&dir);

        let ledger = StrvLedger::open(&path).expect("open missing");
        assert!(ledger.entries().is_empty());
        assert!(!path.exists(), "open alone must not create the file");
    }

    #[test]
    fn corrupt_and_unknown_version_files_are_refused_and_untouched() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = ledger_path(&dir);

        fs::write(&path, b"not json").expect("write corrupt");
        let error = StrvLedger::open(&path).expect_err("corrupt must be refused");
        assert!(matches!(error, PreimageLedgerError::Corrupt { .. }));
        assert_eq!(fs::read(&path).expect("read back"), b"not json");

        // Entry shape may change in a later version; classify it by version
        // before attempting to deserialize its entries.
        let unknown = br#"{"version":99,"entries":[["a",["native"]]]}"#;
        fs::write(&path, unknown).expect("write unknown version");
        let error = StrvLedger::open(&path).expect_err("unknown version must be refused");
        assert!(matches!(
            error,
            PreimageLedgerError::UnsupportedVersion { found: 99, .. }
        ));
        assert_eq!(fs::read(&path).expect("read back"), unknown);
    }

    #[test]
    fn native_none_applied_and_pending_values_round_trip_distinctly() {
        // V is itself optional: a verified native absence must round-trip
        // as Some(None) in the Applied phase, never collapse into "nothing
        // recorded" or into the Pending phase.
        type OptionalLedger = ShortcutPreimageLedger<Option<Vec<String>>>;

        let dir = tempfile::tempdir().expect("tempdir");
        let path = ledger_path(&dir);

        let mut ledger = OptionalLedger::open(&path).expect("open");
        ledger
            .prepare("k", Some(v(&["orig"])), None)
            .expect("prepare with intended native absence");
        drop(ledger); // crash after dispatch of the absence, before record

        let mut reopened = OptionalLedger::open(&path).expect("reopen");
        let entry = reopened.get("k").expect("entry survives");
        assert_eq!(entry.pending_before(), Some(&Some(v(&["orig"]))));
        assert_eq!(entry.pending_intended(), Some(&None));
        assert_eq!(entry.applied(), None, "nothing verified yet");
        // Orphan restore recognizes the exact intended native absence.
        assert_eq!(
            reopened.plan_restore("k", &None),
            Some(RestorePlanEntry::RestoreOriginal(&Some(v(&["orig"]))))
        );

        reopened
            .record_applied("k", None)
            .expect("record native absence");
        let reopened = OptionalLedger::open(&path).expect("reopen again");
        let entry = reopened.get("k").expect("entry survives second reopen");
        assert_eq!(
            entry.applied(),
            Some(&None),
            "verified native None round-trips as Some(None) in Applied phase"
        );
        assert_eq!(entry.pending_before(), None);
        assert_eq!(entry.pending_intended(), None);
        assert_eq!(
            reopened.plan_restore("k", &None),
            Some(RestorePlanEntry::RestoreOriginal(&Some(v(&["orig"]))))
        );

        // A subsequent apply starting from the verified native absence
        // carries before=None in the Pending phase: the phase tag, not
        // Option nesting, keeps it distinct from "no state".
        let mut ledger = reopened;
        assert_eq!(
            ledger
                .prepare("k", None, Some(v(&["new"])))
                .expect("prepare subsequent"),
            PrepareOutcome::PendingRecorded
        );
        let entry = ledger.get("k").expect("entry");
        assert_eq!(entry.pending_before(), Some(&None));
        assert_eq!(
            ledger.plan_restore("k", &None),
            Some(RestorePlanEntry::RestoreOriginal(&Some(v(&["orig"]))))
        );

        ledger
            .confirm_restored("k", &Some(v(&["orig"])))
            .expect("confirm restore to original");
        assert!(ledger.get("k").is_none());
    }

    #[test]
    fn generic_native_representations_round_trip_through_full_cycle() {
        // Absence/inherited and toggle-shaped host values use the same
        // ledger unchanged; only the caller's `V` differs.
        #[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
        enum NativeValue {
            Absent,
            Inherited,
            Chords(Vec<String>),
            Toggle(bool),
        }

        let dir = tempfile::tempdir().expect("tempdir");
        let path = ledger_path(&dir);
        let mut ledger = ShortcutPreimageLedger::<NativeValue>::open(&path).expect("open");

        ledger
            .prepare(
                "chords",
                NativeValue::Chords(v(&["<Super>a", "<Super>b"])),
                NativeValue::Chords(strip_colliding_chords(
                    &v(&["<Super>a", "<Super>b"]),
                    &v(&["<Super>a"]),
                )),
            )
            .expect("prepare chords");
        ledger
            .record_applied("chords", NativeValue::Chords(v(&["<Super>b"])))
            .expect("record chords");
        ledger
            .prepare("spi", NativeValue::Toggle(false), NativeValue::Toggle(true))
            .expect("prepare toggle");
        ledger
            .record_applied("spi", NativeValue::Toggle(true))
            .expect("record toggle");
        ledger
            .prepare("inherited-key", NativeValue::Inherited, NativeValue::Absent)
            .expect("prepare inherited");
        ledger
            .record_applied("inherited-key", NativeValue::Absent)
            .expect("record absence");

        let mut reopened = ShortcutPreimageLedger::<NativeValue>::open(&path).expect("reopen");
        assert_eq!(
            reopened.plan_restore("chords", &NativeValue::Chords(v(&["<Super>b"]))),
            Some(RestorePlanEntry::RestoreOriginal(&NativeValue::Chords(v(
                &["<Super>a", "<Super>b",]
            ))))
        );
        assert_eq!(
            reopened.plan_restore("spi", &NativeValue::Toggle(true)),
            Some(RestorePlanEntry::RestoreOriginal(&NativeValue::Toggle(
                false
            )))
        );
        assert_eq!(
            reopened.plan_restore("inherited-key", &NativeValue::Absent),
            Some(RestorePlanEntry::RestoreOriginal(&NativeValue::Inherited))
        );
        // A fresh read already at the original needs no write.
        assert_eq!(
            reopened.plan_restore("chords", &NativeValue::Chords(v(&["<Super>a", "<Super>b"])),),
            Some(RestorePlanEntry::AlreadyRestored)
        );

        reopened
            .confirm_restored("spi", &NativeValue::Toggle(false))
            .expect("confirm toggle restore");
        assert!(reopened.get("spi").is_none());
        assert_eq!(reopened.entries().len(), 2);
    }
}
