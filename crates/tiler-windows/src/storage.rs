#![forbid(unsafe_code)]
use crate::model::{
    LedgerError, ProcessIdentity, RecoveryLedger, WindowIdentity, parse_ledger, validate_ledger,
};
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};

pub const LEDGER_FILE_NAME: &str = "ledger.json";
pub const LOCK_FILE_NAME: &str = "ledger.lock";
pub const PENDING_FILE_NAME: &str = "ledger.json.pending";

#[derive(Debug)]
pub enum StorageError {
    Io(std::io::Error),
    Ledger(LedgerError),
    DifferentOwner,
    LockContended,
}

impl std::fmt::Display for StorageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(_) => f.write_str("io-error"),
            Self::Ledger(inner) => write!(f, "{inner}"),
            Self::DifferentOwner => f.write_str("different-owner"),
            Self::LockContended => f.write_str("lock-contended"),
        }
    }
}

impl std::error::Error for StorageError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(inner) => Some(inner),
            Self::Ledger(inner) => Some(inner),
            _ => None,
        }
    }
}

impl From<std::io::Error> for StorageError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value)
    }
}

#[cfg(windows)]
pub(crate) fn atomic_replace(from: &Path, to: &Path) -> Result<(), StorageError> {
    crate::ffi::move_file_replace(from, to).map_err(StorageError::Io)
}

#[cfg(not(windows))]
pub(crate) fn atomic_replace(from: &Path, to: &Path) -> Result<(), StorageError> {
    std::fs::rename(from, to).map_err(StorageError::Io)
}

/// Bounded single-pending publish failure: either the final name is already
/// taken (another request pending) or a real I/O error occurred.
#[derive(Debug)]
pub enum PublishError {
    /// The final name already exists: the pending queue is full. The caller's
    /// temp body was dropped; the existing final bytes are untouched.
    Pending,
    Io(std::io::Error),
}

impl std::fmt::Display for PublishError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Pending => f.write_str("pending"),
            Self::Io(_) => f.write_str("io-error"),
        }
    }
}

impl std::error::Error for PublishError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Pending => None,
            Self::Io(inner) => Some(inner),
        }
    }
}

fn publish_tmp_name(final_name: &str, tmp_tag: &str, attempt: u64) -> String {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let count = COUNTER.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(1);
    let tag: String = tmp_tag
        .bytes()
        .filter(|b| b.is_ascii_alphanumeric() || *b == b'-' || *b == b'_' || *b == b'.')
        .take(32)
        .map(char::from)
        .collect();
    format!(
        "{final_name}.{}-{nanos}-{count}-{attempt}.tmp",
        if tag.is_empty() {
            std::process::id().to_string()
        } else {
            format!("{}-{tag}", std::process::id())
        }
    )
}

/// Publish `bytes` to `dir/final_name` without ever exposing a partial body
/// and without overwriting an existing final: the body is written and synced
/// to a same-directory unique temp (created with `create_new`) and only then
/// published atomically with no-replace semantics (Windows `MoveFileExW`
/// without `REPLACE_EXISTING`; elsewhere a `hard_link`). A lost publish race
/// reports [`PublishError::Pending`] with the existing final untouched. The
/// caller's own temp is removed on every error path; only the winner's bytes
/// ever appear under the final name, complete and synced.
pub fn publish_no_overwrite(
    dir: &Path,
    final_name: &str,
    bytes: &[u8],
    tmp_tag: &str,
) -> Result<(), PublishError> {
    let tmp = write_tmp(dir, final_name, bytes, tmp_tag)?;
    #[cfg(windows)]
    {
        // No REPLACE_EXISTING: a present final fails here instead of being
        // overwritten, so the queued body is never torn or replaced.
        match crate::ffi::move_file_no_replace(&tmp, &dir.join(final_name)) {
            Ok(()) => Ok(()),
            Err(e) => {
                let _ = std::fs::remove_file(&tmp);
                if e.kind() == std::io::ErrorKind::AlreadyExists || e.raw_os_error() == Some(183) {
                    Err(PublishError::Pending)
                } else {
                    Err(PublishError::Io(e))
                }
            }
        }
    }
    #[cfg(not(windows))]
    {
        let final_path = dir.join(final_name);
        match std::fs::hard_link(&tmp, &final_path) {
            Ok(()) => {
                let _ = std::fs::remove_file(&tmp);
                Ok(())
            }
            Err(e) => {
                let _ = std::fs::remove_file(&tmp);
                if e.kind() == std::io::ErrorKind::AlreadyExists {
                    Err(PublishError::Pending)
                } else {
                    Err(PublishError::Io(e))
                }
            }
        }
    }
}

/// Publish `bytes` to `dir/final_name` without ever exposing a partial body,
/// replacing any existing final atomically: same synced same-directory temp
/// as [`publish_no_overwrite`], committed with replace semantics (Windows
/// `MoveFileExW` with `REPLACE_EXISTING | WRITE_THROUGH`; elsewhere a
/// rename). Readers either see the old complete body or the new complete
/// body, never a mix. For request files whose publishers must stay visible
/// to a file-name-only directory watch (e.g. the stop request): the
/// signaled rename always exposes complete content, with overwrite
/// preserved for repeated requests.
pub fn publish_replace(
    dir: &Path,
    final_name: &str,
    bytes: &[u8],
    tmp_tag: &str,
) -> Result<(), PublishError> {
    let tmp = write_tmp(dir, final_name, bytes, tmp_tag)?;
    #[cfg(windows)]
    {
        match crate::ffi::move_file_replace(&tmp, &dir.join(final_name)) {
            Ok(()) => Ok(()),
            Err(e) => {
                let _ = std::fs::remove_file(&tmp);
                Err(PublishError::Io(e))
            }
        }
    }
    #[cfg(not(windows))]
    {
        if let Err(e) = std::fs::rename(&tmp, dir.join(final_name)) {
            let _ = std::fs::remove_file(&tmp);
            return Err(PublishError::Io(e));
        }
        Ok(())
    }
}

/// Validated synced same-directory temp body shared by both publishers.
/// Returns the temp path; removes it on every error path.
fn write_tmp(
    dir: &Path,
    final_name: &str,
    bytes: &[u8],
    tmp_tag: &str,
) -> Result<PathBuf, PublishError> {
    if final_name.is_empty()
        || final_name.contains(['/', '\\'])
        || final_name == "."
        || final_name == ".."
    {
        return Err(PublishError::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "invalid final name",
        )));
    }
    std::fs::create_dir_all(dir).map_err(PublishError::Io)?;
    let mut attempt = 0u64;
    let tmp = loop {
        let name = publish_tmp_name(final_name, tmp_tag, attempt);
        let path = dir.join(&name);
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(mut file) => {
                if let Err(e) = (|| -> std::io::Result<()> {
                    use std::io::Write;
                    file.write_all(bytes)?;
                    file.sync_all()?;
                    Ok(())
                })() {
                    drop(file);
                    let _ = std::fs::remove_file(&path);
                    return Err(PublishError::Io(e));
                }
                drop(file);
                break path;
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && attempt < 8 => {
                attempt += 1;
            }
            Err(e) => return Err(PublishError::Io(e)),
        }
    };
    Ok(tmp)
}

pub struct LedgerStore {
    dir: PathBuf,
    _lock: File,
    /// Lease-local proven-hidden hide clears keyed by exact claim
    /// (hwnd, tag): staged on exact-hidden proof, overlaid by
    /// `committed()` so the next natural commit flushes them, consumed
    /// by any successful commit and cancelled on re-arm. Never
    /// persisted itself: a fresh lease reads only the durable bits.
    cleared_hides: std::sync::Mutex<std::collections::HashMap<u64, String>>,
}

impl LedgerStore {
    pub fn open(dir: &Path) -> Result<Self, StorageError> {
        std::fs::create_dir_all(dir)?;
        let lock = File::create(dir.join(LOCK_FILE_NAME))?;
        lock.try_lock().map_err(|e| match e {
            std::fs::TryLockError::WouldBlock => StorageError::LockContended,
            std::fs::TryLockError::Error(io) => StorageError::Io(io),
        })?;
        Ok(Self {
            dir: dir.to_path_buf(),
            _lock: lock,
            cleared_hides: std::sync::Mutex::new(std::collections::HashMap::new()),
        })
    }

    fn cleared_hides_lock(
        &self,
    ) -> std::sync::MutexGuard<'_, std::collections::HashMap<u64, String>> {
        self.cleared_hides
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Stage a proven-hidden clear for this exact claim in this lease
    /// only: `committed()` then reads the row cleared, so the next
    /// natural commit through this store flushes `false` without a
    /// standalone clear commit. Stage only on exact-hidden proof.
    pub fn stage_hide_cleared(&self, claim: &WindowIdentity) {
        self.cleared_hides_lock()
            .insert(claim.hwnd, claim.tag.clone());
    }

    /// Cancel a staged clear for this exact claim (re-arm: the claim is
    /// visible/pending again), leaving the durable mark untouched.
    pub fn cancel_hide_cleared(&self, claim: &WindowIdentity) {
        let mut cleared = self.cleared_hides_lock();
        if cleared.get(&claim.hwnd) == Some(&claim.tag) {
            cleared.remove(&claim.hwnd);
        }
    }

    pub fn committed(&self) -> Result<Option<RecoveryLedger>, StorageError> {
        #[cfg(windows)]
        let _cost_span =
            crate::tiling_sys::trace::cost_span(crate::tiling_sys::trace::CostBucket::LedgerRead);
        let path = self.dir.join(LEDGER_FILE_NAME);
        match std::fs::read(&path) {
            Ok(bytes) => {
                let text = std::str::from_utf8(&bytes)
                    .map_err(|_| StorageError::Ledger(LedgerError::Malformed))?;
                let mut ledger = parse_ledger(text).map_err(StorageError::Ledger)?;
                // Lease-local overlay: staged proven-hidden clears read
                // cleared through this store (graceful reads and every
                // natural write sourcing `committed()`), while the file
                // keeps the conservative durable bit until a commit
                // flushes it. Fresh leases have an empty set.
                let cleared = self.cleared_hides_lock();
                if !cleared.is_empty() {
                    for window in &mut ledger.windows {
                        if cleared.get(&window.hwnd) == Some(&window.tag) {
                            window.hide_uncertain = false;
                        }
                    }
                }
                Ok(Some(ledger))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(StorageError::Io(e)),
        }
    }

    /// Atomically adopt a dead owner's ledger under this lease: the
    /// current committed owner must equal `expected_current` exactly,
    /// otherwise `Ok(false)` and nothing is written. On a match the
    /// lease-checked record is preserved exactly (same version,
    /// windows, and mouse-Snap preimage) with only the owner replaced,
    /// through the existing synced commit; unreadable committed state
    /// propagates as `Err` and writes nothing.
    pub fn adopt_dead_owner(
        &self,
        expected_current: &ProcessIdentity,
        new_owner: &ProcessIdentity,
    ) -> Result<bool, StorageError> {
        let Some(existing) = self.committed()? else {
            return Ok(false);
        };
        if existing.owner != *expected_current {
            return Ok(false);
        }
        let record = RecoveryLedger {
            v: existing.v,
            owner: new_owner.clone(),
            windows: existing.windows,
            mouse_snap: existing.mouse_snap,
        };
        validate_ledger(&record).map_err(StorageError::Ledger)?;
        self.publish_committed(&record)?;
        Ok(true)
    }

    pub fn commit(&self, ledger: &RecoveryLedger) -> Result<(), StorageError> {
        validate_ledger(ledger).map_err(StorageError::Ledger)?;
        if self
            .committed()?
            .is_some_and(|existing| existing.owner != ledger.owner)
        {
            return Err(StorageError::DifferentOwner);
        }
        self.publish_committed(ledger)
    }

    /// Lease-scoped once-read edit/publish: reads and parses the
    /// committed record exactly once (with the staged-clear overlay
    /// `committed()` applies), refuses with [`StorageError::DifferentOwner`]
    /// when the committed owner is not `expected_owner` (nothing is
    /// written), and publishes the closure's record through the same
    /// validated synced publish as `commit`. `Ok(None)` means no ledger
    /// exists or the closure declined (`None`): nothing is written and
    /// no staged clear is consumed. `Ok(Some(record))` is the record
    /// just published. A closure record naming a different owner
    /// refuses as `DifferentOwner` before any write, so an edit can
    /// never transfer ownership; adoption stays on
    /// [`Self::adopt_dead_owner`]. Parse failures propagate as
    /// `Err(Ledger)` with nothing written, exactly like `committed()`.
    pub fn edit_committed(
        &self,
        expected_owner: &ProcessIdentity,
        edit: impl FnOnce(&RecoveryLedger) -> Option<RecoveryLedger>,
    ) -> Result<Option<RecoveryLedger>, StorageError> {
        let Some(existing) = self.committed()? else {
            return Ok(None);
        };
        if existing.owner != *expected_owner {
            return Err(StorageError::DifferentOwner);
        }
        let Some(updated) = edit(&existing) else {
            return Ok(None);
        };
        if updated.owner != *expected_owner {
            return Err(StorageError::DifferentOwner);
        }
        validate_ledger(&updated).map_err(StorageError::Ledger)?;
        self.publish_committed(&updated)?;
        Ok(Some(updated))
    }

    /// Synced atomic publish of an already-validated ledger (the exact
    /// owner gate belongs to the caller: `commit`'s different-owner
    /// check, adoption's exact-current-owner check). A successful
    /// publish consumes every staged clear: rows it carried are now
    /// durable, rows it re-armed cancel their staging.
    fn publish_committed(&self, ledger: &RecoveryLedger) -> Result<(), StorageError> {
        let committed = self.dir.join(LEDGER_FILE_NAME);
        let bytes = serde_json::to_vec_pretty(ledger)
            .map_err(|_| StorageError::Ledger(LedgerError::Malformed))?;
        let pending = self.dir.join(PENDING_FILE_NAME);
        let mut file = File::create(&pending)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        drop(file);
        atomic_replace(&pending, &committed)?;
        self.cleared_hides_lock().clear();
        Ok(())
    }
}

#[cfg(test)]
mod hide_uncertain_tests {
    use super::*;
    use crate::model::{MouseSnapPreimage, ProcessIdentity, WindowClaimKind, WindowShowState};

    fn owner() -> ProcessIdentity {
        ProcessIdentity {
            pid: 999,
            process_creation: "owner-creation".to_owned(),
            user_sid: "S-1-5-21-1000".to_owned(),
            session_id: 1,
            exe_path: "C:\\owner.exe".to_owned(),
        }
    }

    fn marked_claim(hwnd: u64, tag: &str) -> WindowIdentity {
        WindowIdentity {
            hwnd,
            process: ProcessIdentity {
                pid: 4242,
                process_creation: "proc-creation".to_owned(),
                user_sid: "S-1-5-21-1000".to_owned(),
                session_id: 1,
                exe_path: "C:\\Apps\\app.exe".to_owned(),
            },
            tag: tag.to_owned(),
            kind: WindowClaimKind::Product,
            show: WindowShowState::default(),
            hide_uncertain: true,
        }
    }

    fn seed(tag: &str, claim: WindowIdentity) -> (PathBuf, LedgerStore) {
        let dir = std::env::temp_dir().join(format!(
            "omnitiler-storage-hide-uncertain-{tag}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let store = LedgerStore::open(&dir).expect("store open");
        store
            .commit(&RecoveryLedger {
                v: crate::model::LEDGER_SCHEMA_VERSION,
                owner: owner(),
                windows: vec![claim],
                mouse_snap: None,
            })
            .expect("seed commit");
        (dir, store)
    }

    fn disk_hide_uncertain(dir: &Path, hwnd: u64) -> bool {
        let raw = std::fs::read_to_string(dir.join(LEDGER_FILE_NAME)).expect("ledger file");
        let ledger: serde_json::Value = serde_json::from_str(&raw).expect("ledger JSON");
        ledger["windows"]
            .as_array()
            .expect("windows array")
            .iter()
            .find(|w| w["hwnd"] == hwnd)
            .expect("row")["hide_uncertain"]
            .as_bool()
            .expect("bool")
    }

    fn committed_mark(store: &LedgerStore, hwnd: u64) -> bool {
        store
            .committed()
            .expect("committed read")
            .expect("ledger present")
            .windows
            .iter()
            .find(|w| w.hwnd == hwnd)
            .expect("row")
            .hide_uncertain
    }

    /// Graceful-owner overlay read + genuine flush: the staging lease
    /// reads the row cleared while the file still says marked, and the
    /// next commit sourced from `committed()` persists `false`.
    #[test]
    fn hide_uncertain_graceful_owner_overlay_then_natural_commit_flushes() {
        let claim = marked_claim(7101, "abcdef0123456789");
        let (dir, store) = seed("overlay", claim.clone());
        assert!(committed_mark(&store, 7101), "seeded marked");
        store.stage_hide_cleared(&claim);
        assert!(
            !committed_mark(&store, 7101),
            "same-lease committed() overlays the staged clear"
        );
        assert!(
            disk_hide_uncertain(&dir, 7101),
            "no standalone clear commit: disk still marked"
        );
        let current = store.committed().expect("read").expect("ledger");
        store.commit(&current).expect("natural commit");
        assert!(
            !disk_hide_uncertain(&dir, 7101),
            "the natural commit flushed the cleared bit"
        );
        assert!(!committed_mark(&store, 7101), "persisted cleared readback");
        drop(store);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Commit consumes staging: a commit that writes the row back
    /// marked (re-arm through the store) cancels the overlay instead
    /// of leaving it to contradict the new durable truth.
    #[test]
    fn hide_uncertain_commit_consumes_staged_clear() {
        let claim = marked_claim(7102, "abcdef0123456789");
        let (dir, store) = seed("consume", claim.clone());
        store.stage_hide_cleared(&claim);
        assert!(!committed_mark(&store, 7102), "staged overlay applies");
        store
            .commit(&RecoveryLedger {
                v: crate::model::LEDGER_SCHEMA_VERSION,
                owner: owner(),
                windows: vec![claim],
                mouse_snap: None,
            })
            .expect("re-arm commit writes marked");
        assert!(
            committed_mark(&store, 7102),
            "commit consumed the staging: durable true reads back"
        );
        assert!(disk_hide_uncertain(&dir, 7102));
        drop(store);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Exact-key staging and explicit re-arm cancellation: a staged
    /// clear covers only its exact (hwnd, tag), and cancelling it
    /// restores the durable marked read.
    #[test]
    fn hide_uncertain_staging_is_exact_and_rearm_cancels() {
        let claim = marked_claim(7103, "abcdef0123456789");
        let (dir, store) = seed("exact", claim.clone());
        let mut wrong_tag = claim.clone();
        wrong_tag.tag = "0123456789abcdef".to_owned();
        store.stage_hide_cleared(&wrong_tag);
        assert!(
            committed_mark(&store, 7103),
            "a different tag stages nothing for this row"
        );
        store.stage_hide_cleared(&claim);
        assert!(!committed_mark(&store, 7103), "exact claim overlays");
        store.cancel_hide_cleared(&wrong_tag);
        assert!(
            !committed_mark(&store, 7103),
            "unrelated re-arm has no effect"
        );
        store.cancel_hide_cleared(&claim);
        assert!(
            committed_mark(&store, 7103),
            "re-arm cancellation restores the durable read"
        );
        drop(store);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Adoption is exact-owner only and preserves the lease-checked
    /// record contents (version, windows, mouse-Snap) byte-for-byte
    /// apart from the owner.
    #[test]
    fn adopt_dead_owner_requires_exact_current_owner_and_preserves_contents() {
        let claim = marked_claim(7105, "abcdef0123456789");
        let dir =
            std::env::temp_dir().join(format!("omnitiler-storage-adopt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = LedgerStore::open(&dir).expect("store open");
        let snap = MouseSnapPreimage {
            original: true,
            owned: true,
        };
        store
            .commit(&RecoveryLedger {
                v: crate::model::LEDGER_SCHEMA_VERSION,
                owner: owner(),
                windows: vec![claim.clone()],
                mouse_snap: Some(snap),
            })
            .expect("seed commit");
        let substitute = ProcessIdentity {
            pid: 555,
            process_creation: "substitute-creation".to_owned(),
            user_sid: "S-1-5-21-1000".to_owned(),
            session_id: 1,
            exe_path: "C:\\substitute.exe".to_owned(),
        };
        let mut wrong_expected = owner();
        wrong_expected.process_creation = "someone-else".to_owned();
        assert!(
            !store
                .adopt_dead_owner(&wrong_expected, &substitute)
                .expect("adopt check"),
            "non-exact expected owner adopts nothing"
        );
        assert_eq!(
            store.committed().expect("read").expect("ledger").owner,
            owner(),
            "owner unchanged after refused adoption"
        );
        assert!(
            store
                .adopt_dead_owner(&owner(), &substitute)
                .expect("exact adoption"),
            "exact expected owner adopts"
        );
        let adopted = store.committed().expect("read").expect("ledger");
        assert_eq!(adopted.owner, substitute);
        assert_eq!(adopted.v, crate::model::LEDGER_SCHEMA_VERSION);
        assert_eq!(adopted.windows, vec![claim]);
        assert_eq!(adopted.mouse_snap, Some(snap));
        assert!(
            !store
                .adopt_dead_owner(&owner(), &substitute)
                .expect("second adopt check"),
            "the dead owner no longer matches after adoption"
        );
        drop(store);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Lease locality: a fresh store on the same directory has no
    /// staged clears and reads only the persisted marked bit.
    #[test]
    fn hide_uncertain_fresh_store_sees_persisted_true() {
        let claim = marked_claim(7104, "abcdef0123456789");
        let (dir, store) = seed("fresh", claim.clone());
        store.stage_hide_cleared(&claim);
        assert!(!committed_mark(&store, 7104), "first lease overlays");
        drop(store);
        let reopened = LedgerStore::open(&dir).expect("fresh lease");
        assert!(
            committed_mark(&reopened, 7104),
            "fresh lease reads the persisted marked bit only"
        );
        assert!(disk_hide_uncertain(&dir, 7104));
        drop(reopened);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn raw_ledger_bytes(dir: &Path) -> Vec<u8> {
        std::fs::read(dir.join(LEDGER_FILE_NAME)).expect("ledger file")
    }

    /// Once-read edit publishes the closure record preserving unrelated
    /// rows and the Snap preimage, and flushes a staged clear on an
    /// untouched row exactly like a natural `commit` sourcing
    /// `committed()` (the publish consumes staging).
    #[test]
    fn edit_committed_publishes_preserving_unrelated_rows_snap_and_staged_flush() {
        let keep = marked_claim(7111, "abcdef0123456789");
        let mut flip = marked_claim(7112, "0123456789abcdef");
        flip.hide_uncertain = false;
        let dir =
            std::env::temp_dir().join(format!("omnitiler-storage-edit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = LedgerStore::open(&dir).expect("store open");
        let snap = MouseSnapPreimage {
            original: true,
            owned: true,
        };
        store
            .commit(&RecoveryLedger {
                v: crate::model::LEDGER_SCHEMA_VERSION,
                owner: owner(),
                windows: vec![keep.clone(), flip.clone()],
                mouse_snap: Some(snap),
            })
            .expect("seed commit");
        store.stage_hide_cleared(&keep);
        let published = store
            .edit_committed(&owner(), |existing| {
                let windows = existing
                    .windows
                    .iter()
                    .map(|w| {
                        if w.hwnd == 7112 {
                            let mut updated = w.clone();
                            updated.hide_uncertain = true;
                            updated
                        } else {
                            w.clone()
                        }
                    })
                    .collect();
                Some(RecoveryLedger {
                    v: crate::model::LEDGER_SCHEMA_VERSION,
                    owner: existing.owner.clone(),
                    windows,
                    mouse_snap: existing.mouse_snap,
                })
            })
            .expect("edit publishes")
            .expect("edit applied");
        assert_eq!(published.mouse_snap, Some(snap), "Snap preserved");
        assert_eq!(published.windows.len(), 2, "unrelated row preserved");
        assert!(
            committed_mark(&store, 7112),
            "edited row reads marked after publish"
        );
        assert!(
            !disk_hide_uncertain(&dir, 7111),
            "staged clear on the untouched row flushed by the publish"
        );
        assert!(
            disk_hide_uncertain(&dir, 7112),
            "edited mark durable on disk"
        );
        drop(store);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Owner mismatch and parse failure refuse with nothing written:
    /// the durable bytes stay exactly as seeded/garbled.
    #[test]
    fn edit_committed_refuses_owner_mismatch_and_corrupt_without_write() {
        let claim = marked_claim(7113, "abcdef0123456789");
        let (dir, store) = seed("edit-refuse", claim);
        let before = raw_ledger_bytes(&dir);
        let mut wrong = owner();
        wrong.process_creation = "someone-else".to_owned();
        let refused = store.edit_committed(&wrong, |existing| Some(existing.clone()));
        assert!(
            matches!(refused, Err(StorageError::DifferentOwner)),
            "non-exact expected owner refuses: {refused:?}"
        );
        assert_eq!(raw_ledger_bytes(&dir), before, "nothing written on refusal");
        drop(store);
        std::fs::write(dir.join(LEDGER_FILE_NAME), b"not json").expect("corrupt seed");
        let store = LedgerStore::open(&dir).expect("reopen over corrupt file");
        let corrupt = store.edit_committed(&owner(), |existing| Some(existing.clone()));
        assert!(
            matches!(corrupt, Err(StorageError::Ledger(_))),
            "parse failure surfaces as corrupt ledger: {corrupt:?}"
        );
        assert_eq!(
            raw_ledger_bytes(&dir),
            b"not json",
            "corrupt file untouched by the refused edit"
        );
        drop(store);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Closure decline (`None`) and a missing ledger both write
    /// nothing and report `Ok(None)`: staged clears survive a decline
    /// unconsumed, and a missing ledger stays missing.
    #[test]
    fn edit_committed_decline_and_missing_write_nothing() {
        let claim = marked_claim(7114, "abcdef0123456789");
        let (dir, store) = seed("edit-decline", claim.clone());
        let before = raw_ledger_bytes(&dir);
        store.stage_hide_cleared(&claim);
        assert!(
            store
                .edit_committed(&owner(), |_| None)
                .expect("declined edit")
                .is_none(),
            "declined edit reports no publish"
        );
        assert_eq!(raw_ledger_bytes(&dir), before, "decline writes nothing");
        assert!(
            !committed_mark(&store, 7114),
            "staged clear unconsumed by a declined edit"
        );
        drop(store);
        let empty_dir = std::env::temp_dir().join(format!(
            "omnitiler-storage-edit-missing-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&empty_dir);
        let empty = LedgerStore::open(&empty_dir).expect("empty store open");
        assert!(
            empty
                .edit_committed(&owner(), |existing| Some(existing.clone()))
                .expect("missing-ledger edit")
                .is_none(),
            "missing ledger reports no publish"
        );
        assert!(
            !empty_dir.join(LEDGER_FILE_NAME).exists(),
            "missing ledger stays missing"
        );
        drop(empty);
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&empty_dir);
    }
}
