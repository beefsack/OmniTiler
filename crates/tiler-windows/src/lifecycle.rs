#![forbid(unsafe_code)]
pub const DEFAULT_RUN_SECONDS: u64 = 120;
pub const MAX_RUN_SECONDS: u64 = 600;
pub const STOP_REQUEST_FILE: &str = "stop.request";
/// Exact-owner out-of-hook workspace request (normal `tile` only): one JSON
/// object naming the owner creation plus an action (`select`/`send`/`stay`/
/// `previous`/`fullscreen`/`relative`/`send-relative`/`stay-relative), a digit
/// index 0..=9 for the indexed actions, and a `previous`/`next` direction for
/// relative actions. The owner loop validates the full owner binding and
/// consumes the file once through the existing `workspace_do_select` /
/// `workspace_do_send` resolvers (plus the pure history resolvers and, for
/// `fullscreen`, the existing project-owned fullscreen toggle); the CLI
/// never actuates windows.
pub const WORKSPACE_REQUEST_FILE: &str = "workspace.request";
/// Pointer to the current per-run log file name (never geometry).
pub const RUN_CURRENT_FILE: &str = "run-current.txt";

/// Per-run unique log file name keyed by owner process creation. Historical
/// logs are never overwritten: each owner run writes its own file and updates
/// the current pointer. `creation` must be nonempty hex from process times.
#[must_use]
pub fn run_log_file_name(creation: &str) -> String {
    format!("run-{creation}.log")
}

pub const MEDIUM_RID_MIN: u32 = 8192;
pub const MEDIUM_RID_MAX: u32 = 12288;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunOptions {
    pub seconds: u64,
    pub trace: bool,
}

#[must_use]
pub fn is_medium_rid(rid: u32) -> bool {
    (MEDIUM_RID_MIN..MEDIUM_RID_MAX).contains(&rid)
}

#[must_use]
pub fn exe_paths_equal(a: &str, b: &str) -> bool {
    fn normalize(s: &str) -> impl Iterator<Item = u8> + '_ {
        // A `\\?\` extended-length prefix names the same file; strip it
        // before separator/case normalization. ASCII case folding matches
        // the rest of this crate's path comparisons.
        s.strip_prefix(r"\\?\")
            .unwrap_or(s)
            .bytes()
            .map(|byte| match byte {
                b'/' => b'\\',
                other => other.to_ascii_lowercase(),
            })
    }
    normalize(a).eq(normalize(b))
}

pub fn parse_run_args(args: &[String]) -> Result<RunOptions, String> {
    let mut seconds = DEFAULT_RUN_SECONDS;
    let mut trace = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--trace" => {
                trace = true;
                i += 1;
            }
            "--seconds" => {
                i += 1;
                let value = args.get(i).ok_or("usage: run --seconds N [--trace]")?;
                seconds = value
                    .parse::<u64>()
                    .map_err(|_| "usage: run --seconds N [--trace]")?;
                i += 1;
            }
            _ => return Err("usage: run --seconds N [--trace]".to_owned()),
        }
    }
    if seconds == 0 || seconds > MAX_RUN_SECONDS {
        return Err(format!("refuse: seconds must be 1..={MAX_RUN_SECONDS}"));
    }
    Ok(RunOptions { seconds, trace })
}

#[must_use]
pub fn stop_request_matches(contents: &str, owner_creation: &str) -> bool {
    !owner_creation.is_empty() && contents.trim() == owner_creation
}

/// Validate `restore [--all]` args: bare and `--all` are semantically
/// identical full dead-owner restores on Windows (hidden claims, Snap
/// preimage, ledger cleanup), so validation returns unit; anything else
/// refuses before any state is touched.
pub fn parse_restore_args(args: &[String]) -> Result<(), String> {
    match args {
        [] => Ok(()),
        [only] if only == "--all" => Ok(()),
        _ => Err("usage: omnitiler restore [--all]".to_owned()),
    }
}

#[cfg(windows)]
pub mod sys {
    use super::{
        RUN_CURRENT_FILE, STOP_REQUEST_FILE, is_medium_rid, run_log_file_name, stop_request_matches,
    };
    use crate::model::{
        LEDGER_SCHEMA_VERSION, MouseSnapPreimage, MouseSnapRestoreDecision, MouseSnapSetupDecision,
        RecoveryLedger, mouse_snap_owned, mouse_snap_restore_decision, mouse_snap_setup_decision,
        parse_ledger, watcher_may_restore,
    };
    use crate::native::{
        HeldProcess, IdentityError, current_exe_path, current_identity, current_integrity_level,
        ledger_directory,
    };
    use crate::storage::{LEDGER_FILE_NAME, LedgerStore};
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};

    const POLL_MS: u64 = 150;
    const STOP_WAIT_MS: u32 = 5000;

    type DynError = Box<dyn std::error::Error>;
    type Result<T> = std::result::Result<T, DynError>;

    fn err(msg: impl Into<String>) -> DynError {
        Box::new(std::io::Error::other(msg.into()))
    }

    /// Per-run proof log path (`run-<creation>.log`). In trace mode this is
    /// the per-run JSON proof file (created refusing a preexisting path);
    /// in default mode no per-run file is opened and routine evidence goes
    /// to the shared daemon log. `cmd_ready` derives the same path.
    pub fn log_path_for(dir: &Path, creation: &str) -> PathBuf {
        dir.join(run_log_file_name(creation))
    }

    /// Drops the installed owner-log bundle (drain, join, panic-hook
    /// restore) on every guarded-run exit path, including `?` returns.
    struct OwnerLogShutdownGuard;

    impl Drop for OwnerLogShutdownGuard {
        fn drop(&mut self) {
            crate::owner_log::shutdown_owner_log();
        }
    }

    fn point_current(dir: &Path, creation: &str) -> Result<()> {
        std::fs::write(dir.join(RUN_CURRENT_FILE), run_log_file_name(creation))
            .map_err(|e| err(format!("error: log pointer write: {e}")))
    }

    fn medium_caller() -> Result<crate::model::ProcessIdentity> {
        let me = current_identity().map_err(|e| err(format!("error: identity {e}")))?;
        let rid = current_integrity_level().map_err(|e| err(format!("error: integrity {e}")))?;
        if !is_medium_rid(rid) {
            return Err(err(format!("refuse: integrity {rid} is not medium")));
        }
        Ok(me)
    }

    fn open_held(pid: u32, ctx: &str) -> Result<Option<HeldProcess>> {
        match HeldProcess::open(pid) {
            Ok(held) => Ok(Some(held)),
            Err(IdentityError::Absent) => Ok(None),
            Err(e) => Err(err(format!("error: {ctx} {e}"))),
        }
    }

    fn held_live(pid: u32) -> Result<Option<(HeldProcess, crate::model::ProcessIdentity)>> {
        let Some(held) = open_held(pid, "owner")? else {
            return Ok(None);
        };
        match held.identity() {
            Ok(live) => Ok(Some((held, live))),
            Err(IdentityError::Absent) => Ok(None),
            Err(e) => Err(err(format!("error: owner {e}"))),
        }
    }

    fn open_store(dir: &Path) -> Result<LedgerStore> {
        LedgerStore::open(dir).map_err(|e| match e {
            crate::storage::StorageError::LockContended => {
                err("refuse: another owner holds the store")
            }
            other => err(format!("error: store open: {other}")),
        })
    }

    fn committed_or_none(store: &LedgerStore) -> Result<Option<RecoveryLedger>> {
        match store.committed() {
            Ok(v) => Ok(v),
            Err(crate::storage::StorageError::Ledger(_)) => Err(err("refuse: corrupt ledger")),
            Err(crate::storage::StorageError::Io(e)) => {
                Err(err(format!("error: ledger read: {e}")))
            }
            Err(e) => Err(err(format!("error: store read: {e}"))),
        }
    }

    fn read_stop(dir: &Path) -> Result<Option<String>> {
        match crate::tiling::read_control_request(&dir.join(STOP_REQUEST_FILE)) {
            crate::tiling::ControlRequestRead::Body(text) => Ok(Some(text)),
            crate::tiling::ControlRequestRead::Missing => Ok(None),
            // An oversized or non-UTF-8 body can never match the exact-owner
            // token; report an empty marker so the caller's mismatch/cleanup
            // rules apply unchanged and the file is never loaded unbounded.
            crate::tiling::ControlRequestRead::Rejected => Ok(Some(String::new())),
            crate::tiling::ControlRequestRead::Unreadable => {
                Err(err("error: stop read: unreadable"))
            }
        }
    }

    fn cleanup_own_stop(dir: &Path, own_creation: &str) -> Result<()> {
        match read_stop(dir)? {
            Some(text) if stop_request_matches(&text, own_creation) => {
                match std::fs::remove_file(dir.join(STOP_REQUEST_FILE)) {
                    Ok(()) => Ok(()),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                    Err(e) => Err(err(format!("error: stop cleanup: {e}"))),
                }
            }
            _ => Ok(()),
        }
    }

    /// Remove a stale out-of-hook workspace request left by a dead owner. Only
    /// called when no ledger is committed (no live owner), so any residue is
    /// dead and safe to drop; the live single-pending queue is never touched
    /// under a lease.
    fn cleanup_stale_workspace_request(dir: &Path) {
        let _ = std::fs::remove_file(dir.join(super::WORKSPACE_REQUEST_FILE));
    }

    /// Read one control request marker within the bounded ingress cap.
    /// Missing, oversized/non-UTF-8, and unreadable files yield `None`; the
    /// owner loop's consume-once path handles present-but-invalid bodies, so
    /// cleanup never loads an unbounded or foreign body to "decide" it.
    fn bounded_request_body(path: &Path) -> Option<String> {
        match crate::tiling::read_control_request(path) {
            crate::tiling::ControlRequestRead::Body(text) => Some(text),
            _ => None,
        }
    }

    /// Remove the owner's own workspace request marker (exact creation match
    /// only). Malformed or foreign bodies are left for the owner loop's
    /// consume-once refusal, never deleted blindly here.
    fn cleanup_own_workspace_request(dir: &Path, own_creation: &str) {
        let path = dir.join(super::WORKSPACE_REQUEST_FILE);
        let Some(text) = bounded_request_body(&path) else {
            return;
        };
        if let Ok(request) = crate::tiling::parse_workspace_request(text.trim())
            && request.creation == own_creation
        {
            let _ = std::fs::remove_file(&path);
        }
    }

    /// Remove a stale out-of-hook directional request left by a dead owner.
    /// Only called when no ledger is committed (no live owner), so any
    /// residue is dead and safe to drop; the live single-pending queue is
    /// never touched under a lease.
    fn cleanup_stale_directional_request(dir: &Path) {
        let _ = std::fs::remove_file(dir.join(crate::tiling::DIRECTIONAL_REQUEST_FILE));
    }

    /// Remove the owner's own directional request marker (exact creation
    /// match only). Malformed or foreign bodies are left for the owner
    /// loop's consume-once refusal, never deleted blindly here.
    fn cleanup_own_directional_request(dir: &Path, own_creation: &str) {
        let path = dir.join(crate::tiling::DIRECTIONAL_REQUEST_FILE);
        let Some(text) = bounded_request_body(&path) else {
            return;
        };
        if let Ok(request) = crate::tiling::parse_directional_request(text.trim())
            && request.creation == own_creation
        {
            let _ = std::fs::remove_file(&path);
        }
    }

    /// Remove the owner's own workspace-migration request marker (exact
    /// creation match only). Malformed or foreign bodies are left for the
    /// owner loop's consume-once refusal, never deleted blindly here.
    fn cleanup_own_migrate_workspace_request(dir: &Path, own_creation: &str) {
        let path = dir.join(crate::tiling::MIGRATE_WORKSPACE_REQUEST_FILE);
        let Some(text) = bounded_request_body(&path) else {
            return;
        };
        if let Ok(request) = crate::tiling::parse_migrate_workspace_request(text.trim())
            && request.creation == own_creation
        {
            let _ = std::fs::remove_file(&path);
        }
    }

    /// Remove a stale out-of-hook workspace-migration request left by a dead
    /// owner. Only called when no ledger is committed (no live owner), so any
    /// residue is dead and safe to drop; the live single-pending queue is
    /// never touched under a lease.
    fn cleanup_stale_migrate_workspace_request(dir: &Path) {
        let _ = std::fs::remove_file(dir.join(crate::tiling::MIGRATE_WORKSPACE_REQUEST_FILE));
    }

    /// Remove a stale out-of-hook output-send request left by a dead owner.
    /// Only called when no ledger is committed (no live owner), so any
    /// residue is dead and safe to drop; the live single-pending queue is
    /// never touched under a lease.
    fn cleanup_stale_send_output_request(dir: &Path) {
        let _ = std::fs::remove_file(dir.join(crate::tiling::SEND_OUTPUT_REQUEST_FILE));
    }

    /// Remove the owner's own output-send request marker (exact creation
    /// match only). Malformed or foreign bodies are left for the owner
    /// loop's consume-once refusal, never deleted blindly here.
    fn cleanup_own_send_output_request(dir: &Path, own_creation: &str) {
        let path = dir.join(crate::tiling::SEND_OUTPUT_REQUEST_FILE);
        let Some(text) = bounded_request_body(&path) else {
            return;
        };
        if let Ok(request) = crate::tiling::parse_send_output_request(text.trim())
            && request.creation == own_creation
        {
            let _ = std::fs::remove_file(&path);
        }
    }

    pub fn cmd_run(seconds: u64, trace: bool) -> Result<String> {
        run_with_callback(seconds, trace, |_owner, dir, me, _store| {
            let deadline = Some(Instant::now() + Duration::from_secs(seconds));
            poll_stop(dir, me, deadline)
        })
    }

    fn poll_stop(
        dir: &Path,
        me: &crate::model::ProcessIdentity,
        deadline: Option<Instant>,
    ) -> Result<bool> {
        loop {
            if stop_requested(dir, me)? {
                return Ok(true);
            }
            if deadline.is_some_and(|end| Instant::now() >= end) {
                return Ok(false);
            }
            std::thread::sleep(Duration::from_millis(POLL_MS));
        }
    }

    /// Non-blocking exact-owner stop check for product loops that poll on
    /// their own schedule.
    pub fn stop_requested(dir: &Path, me: &crate::model::ProcessIdentity) -> Result<bool> {
        match read_stop(dir)? {
            Some(text) if stop_request_matches(&text, &me.process_creation) => Ok(true),
            Some(_) | None => Ok(false),
        }
    }

    /// Acquire the per-user/per-session product reservation: the named
    /// mutex following the Settings singleton pattern
    /// (`Local\OmniTilerProduct-{sid}`). `Ok(None)` means a live product
    /// owner in this session already holds it. The reservation is taken
    /// before every startup side effect (recovery reclaim, first-run
    /// prompt) and held through owner cleanup; the recovery store below
    /// remains the sole restore/lease authority — the reservation only
    /// makes overlapping product startups idempotent, atomically, with
    /// no readiness inspection. The OS releases it if the holder dies.
    fn acquire_product_reservation(
        me: &crate::model::ProcessIdentity,
    ) -> Result<Option<crate::ffi::named_mutex::Guard>> {
        let safe_sid: String = me
            .user_sid
            .chars()
            .map(|c| if c == '\\' || c == '/' { '_' } else { c })
            .collect();
        let name = format!("Local\\OmniTilerProduct-{safe_sid}");
        crate::ffi::named_mutex::try_acquire(&name).map_err(err)
    }

    /// Product tiling loop seam: same owner lease/commit/stop checks as
    /// `run_with_callback`, but untimed (body returns on exact-owner stop).
    /// The body must poll [`stop_requested`] itself and return when it
    /// observes a request. The owner lease (`store`) is held throughout the
    /// body so the loop can persist fresh Snap preimages across
    /// suspend/resume. `snap_prevention` enables the default-on session-only
    /// `SPI_SETWINARRANGING FALSE` effect with ledger-backed conditional
    /// restoration.
    ///
    /// Dead-owner residue is reclaimed before the new owner commits. The
    /// crash watcher is managed centrally by the guarded run below: spawned
    /// before the body, stopped after the reveal, and left running when the
    /// reveal keeps residue so owner exit still triggers recovery.
    ///
    /// Overlapping product startups are idempotent before any side
    /// effect: after the medium-integrity guard, the product reservation
    /// decides — a second owner returns `already-running` cleanly on the
    /// held reservation alone (no ledger/readiness inspection), while the
    /// first owner holds it through teardown. Other failures keep their
    /// original errors.
    pub fn run_product(
        trace: bool,
        snap_prevention: bool,
        body: impl FnOnce(
            &crate::owner_log::OwnerLog,
            &Path,
            &crate::model::ProcessIdentity,
            &LedgerStore,
        ) -> Result<()>,
    ) -> Result<String> {
        let dir = ledger_directory().map_err(|e| err(format!("error: ledger dir: {e}")))?;
        let me = medium_caller()?;
        let Some(_reservation) = acquire_product_reservation(&me)? else {
            return Ok("{\"status\":\"already-running\"}".to_owned());
        };
        // Console-control guard for the whole product run: installed
        // after the reservation (overlapping startups stay idempotent
        // with no side effect) and held through `run_guarded` — body,
        // ledger reveal + Snap/durable-preimage restoration, and
        // watcher handling. Termination-kind handler invocations park
        // on its completion event and are released by its drop, which
        // signals completion before unregistering (normal and error
        // exits alike). Install failure degrades (default handler
        // stands), never a refused run.
        let _console_guard = crate::tray_sys::ConsoleControlGuard::install();
        crate::product_hide::sys::reclaim_dead_residue()?;
        match run_guarded(
            &dir,
            &me,
            GuardConfig {
                seconds: 0,
                trace,
                product: true,
                snap_prevention,
            },
            |owner, dir, me, store| {
                body(owner, dir, me, store)?;
                Ok(true)
            },
        ) {
            Ok(out) => Ok(out),
            // Body failures are already recorded by `run_guarded` in the
            // lane this run selected; pre-lease refusals surface unwritten.
            Err(e) => Err(e),
        }
    }

    /// Owner setup/commit/log seam; body runs on the calling thread. The spike
    /// path never takes Snap prevention: the store is passed only so the
    /// guarded lease stays shared with the product path.
    pub fn run_with_callback(
        seconds: u64,
        trace: bool,
        body: impl FnOnce(
            &crate::owner_log::OwnerLog,
            &Path,
            &crate::model::ProcessIdentity,
            &LedgerStore,
        ) -> Result<bool>,
    ) -> Result<String> {
        let dir = ledger_directory().map_err(|e| err(format!("error: ledger dir: {e}")))?;
        let me = medium_caller()?;
        run_guarded(
            &dir,
            &me,
            GuardConfig {
                seconds,
                trace,
                product: false,
                snap_prevention: false,
            },
            body,
        )
    }

    /// Session-only Snap prevention helpers. The ledger is the coordination
    /// state between setup, the active loop (suspend/resume), teardown, and
    /// crash recovery: every helper re-reads the committed preimage plus a
    /// fresh live value, so in-process and independent restore always agree.
    /// Structured JSON only, no native ids: `{"event":"mouse-snap",
    /// "phase":..., "outcome":...}`.
    fn snap_log(owner: &crate::owner_log::OwnerLog, phase: &str, outcome: &str) {
        owner.append_value(&serde_json::json!({
            "event": "mouse-snap",
            "phase": phase,
            "outcome": outcome,
        }));
    }

    /// Same-owner Snap ledger note preserving the committed windows. Refuses
    /// when the committed owner changed under the lease so a stale ledger can
    /// never overwrite another owner's preimage. `Some` records a preimage
    /// claim; `None` relinquishes the claim after a completed activation
    /// (verified restore or observed drift), permitting a later fresh
    /// recapture of the exact live preimage.
    fn snap_note(
        store: &LedgerStore,
        owner: &crate::model::ProcessIdentity,
        preimage: Option<MouseSnapPreimage>,
    ) -> Result<()> {
        let committed = committed_or_none(store)?;
        let Some(existing) = committed else {
            return Err(err("refuse: ledger missing under owner lease"));
        };
        if existing.owner != *owner {
            return Err(err("refuse: ledger owner changed under lease"));
        }
        let updated = RecoveryLedger {
            v: LEDGER_SCHEMA_VERSION,
            owner: owner.clone(),
            windows: existing.windows,
            mouse_snap: preimage,
        };
        store.commit(&updated).map_err(|e| match e {
            crate::storage::StorageError::DifferentOwner => {
                err("refuse: ledger owner changed under lease")
            }
            crate::storage::StorageError::Ledger(_) => err("refuse: corrupt ledger"),
            crate::storage::StorageError::LockContended => {
                err("refuse: another owner holds the store")
            }
            crate::storage::StorageError::Io(io) => err(format!("error: ledger commit: {io}")),
        })
    }

    /// Drive toward the `FALSE` effect: exact preimage capture, durable
    /// intent note before the first setter (write-before-effect), setter with
    /// exact readback. Failures degrade narrowly (tiling continues) with an
    /// honest outcome log; an uncertain readback retains the intent claim for
    /// later independent restore instead of downgrading it.
    fn snap_drive_disabled(
        owner: &crate::owner_log::OwnerLog,
        me: &crate::model::ProcessIdentity,
        store: &LedgerStore,
        phase: &str,
    ) {
        let live = match crate::mouse_snap::sys::get() {
            Ok(value) => value,
            Err(_) => {
                snap_log(owner, phase, "unavailable");
                return;
            }
        };
        let committed = match committed_or_none(store) {
            Ok(value) => value,
            Err(_) => {
                snap_log(owner, phase, "unavailable");
                return;
            }
        };
        let claimed = committed.as_ref().and_then(|record| record.mouse_snap);
        if mouse_snap_owned(claimed) && !live {
            // Already our verified effect; quiet.
            return;
        }
        match mouse_snap_setup_decision(Some(live)) {
            MouseSnapSetupDecision::AlreadyOff => {
                // Preserve the exact recorded preimage: an earlier activation
                // that captured original TRUE (mismatch downgrade or
                // unverified attempt) must never be overwritten by a later
                // AlreadyOff note. Only a successfully completed lifecycle
                // followed by an explicit recapture may replace it; this drive
                // is a retry within the same lease, not a new activation.
                if claimed.is_some_and(|record| record.original) {
                    snap_log(owner, phase, "preserve-preimage");
                    return;
                }
                if snap_note(
                    store,
                    me,
                    Some(MouseSnapPreimage {
                        original: false,
                        owned: false,
                    }),
                )
                .is_err()
                {
                    snap_log(owner, phase, "note-failed");
                    return;
                }
                snap_log(owner, phase, "already-off");
            }
            MouseSnapSetupDecision::Disable => {
                // Intent claim precedes the setter: a crash past this commit
                // still recovers (live `TRUE` then reads as drift-preserve,
                // live `FALSE` as ours to restore).
                if snap_note(
                    store,
                    me,
                    Some(MouseSnapPreimage {
                        original: true,
                        owned: true,
                    }),
                )
                .is_err()
                {
                    snap_log(owner, phase, "note-failed");
                    return;
                }
                match crate::mouse_snap::sys::set_verified(false) {
                    Ok(false) => snap_log(owner, phase, "disabled"),
                    Ok(true) => {
                        let _ = snap_note(
                            store,
                            me,
                            Some(MouseSnapPreimage {
                                original: true,
                                owned: false,
                            }),
                        );
                        snap_log(owner, phase, "mismatch");
                    }
                    Err(_) => snap_log(owner, phase, "unverified"),
                }
            }
            MouseSnapSetupDecision::UnknownRetain => {
                snap_log(owner, phase, "unavailable");
            }
        }
    }

    /// Conditional restoration: writes the exact original `TRUE` only while
    /// the live value is still our verified `FALSE`, then relinquishes the
    /// claim (`None`) under the lease so a later resume recaptures the exact
    /// live preimage instead of mistaking foreign `FALSE` for our effect.
    /// Foreign `TRUE` drift is preserved without a write and likewise
    /// relinquished. A failed relinquish retains the old claim with
    /// uncertainty logged, never implying safe recapture. Read failures
    /// retain the ledger for a later independent restore. Never fails hard:
    /// the caller's result is preserved and recovery evidence is kept while
    /// uncertain.
    fn snap_drive_restore(
        owner: &crate::owner_log::OwnerLog,
        me: &crate::model::ProcessIdentity,
        store: &LedgerStore,
        phase: &str,
    ) {
        let committed = match committed_or_none(store) {
            Ok(value) => value,
            Err(_) => {
                snap_log(owner, phase, "unavailable");
                return;
            }
        };
        let preimage = committed.as_ref().and_then(|record| record.mouse_snap);
        if !mouse_snap_owned(preimage) {
            return;
        }
        let live = crate::mouse_snap::sys::get().ok();
        match mouse_snap_restore_decision(preimage, live) {
            MouseSnapRestoreDecision::Restore => match crate::mouse_snap::sys::set_verified(true) {
                Ok(true) => {
                    snap_log(owner, phase, "restored");
                    // Verified TRUE write completes this activation:
                    // relinquish atomically under the lease. A failed clear
                    // retains the claim with uncertainty (never imply safe
                    // recapture while history is uncertain); the next drive
                    // retries from the retained claim.
                    if snap_note(store, me, None).is_err() {
                        snap_log(owner, phase, "note-failed");
                    }
                }
                Ok(false) => snap_log(owner, phase, "mismatch"),
                Err(_) => snap_log(owner, phase, "unavailable"),
            },
            MouseSnapRestoreDecision::PreserveDrift => {
                // Foreign TRUE drift ends this activation without a write;
                // relinquish so the completed original-TRUE claim never
                // blocks a later AlreadyOff recapture of FALSE.
                if snap_note(store, me, None).is_err() {
                    snap_log(owner, phase, "note-failed");
                } else {
                    snap_log(owner, phase, "preserved-drift");
                }
            }
            MouseSnapRestoreDecision::NoOwnedMutation => {}
            MouseSnapRestoreDecision::UncertainRetain => {
                snap_log(owner, phase, "unavailable");
            }
        }
    }

    /// Suspend entry for an inactive loop (fullscreen foreground): restore
    /// conditionally while tiling holds no geometry. Resume re-drives through
    /// [`snap_drive_disabled`] with a fresh preimage when the setting drifted.
    /// No-ops unless prevention was armed for this run.
    pub fn snap_suspend(
        owner: &crate::owner_log::OwnerLog,
        me: &crate::model::ProcessIdentity,
        store: &LedgerStore,
    ) {
        snap_drive_restore(owner, me, store, "suspend");
    }

    /// Resume entry: fresh preimage capture plus re-disable when the setting
    /// drifted during suspension (or setup degraded earlier). Retries only at
    /// these meaningful transitions, never per tick.
    pub fn snap_resume(
        owner: &crate::owner_log::OwnerLog,
        me: &crate::model::ProcessIdentity,
        store: &LedgerStore,
    ) {
        snap_drive_disabled(owner, me, store, "resume");
    }

    /// Bundled owner-run setup so the guarded entry keeps a narrow signature.
    struct GuardConfig {
        seconds: u64,
        trace: bool,
        product: bool,
        snap_prevention: bool,
    }

    /// Graceful product teardown reveals claims on success and error paths.
    /// Reports structured JSON without native IDs and preserves the caller's
    /// result. Returns true
    /// when residue was kept (the watcher must stay running in that case so
    /// owner exit still triggers recovery).
    fn teardown_product_claims(
        owner: &crate::owner_log::OwnerLog,
        me: &crate::model::ProcessIdentity,
        store: &LedgerStore,
    ) -> bool {
        let (outcomes, _) = crate::product_hide::sys::reveal_all_product(store, me);
        if outcomes.is_empty() {
            return false;
        }
        let summary: Vec<&str> = outcomes
            .iter()
            .map(|o| match o {
                crate::product_hide::ProductTeardown::Revealed => "revealed",
                crate::product_hide::ProductTeardown::AlreadyVisible => "already-visible",
                crate::product_hide::ProductTeardown::Retired => "retired",
                crate::product_hide::ProductTeardown::Uncertain => "uncertain",
            })
            .collect();
        let uncertain = crate::product_hide::teardown_keep_ledger(&outcomes);
        owner.append_value(&serde_json::json!({
            "event": "product-hide-teardown",
            "outcomes": summary,
            "residue": uncertain,
        }));
        uncertain
    }

    fn run_guarded(
        dir: &Path,
        me: &crate::model::ProcessIdentity,
        config: GuardConfig,
        body: impl FnOnce(
            &crate::owner_log::OwnerLog,
            &Path,
            &crate::model::ProcessIdentity,
            &LedgerStore,
        ) -> Result<bool>,
    ) -> Result<String> {
        let GuardConfig {
            seconds,
            trace,
            product,
            snap_prevention,
        } = config;
        let store = open_store(dir)?;
        if committed_or_none(&store)?.is_some() {
            return Err(err("refuse: ledger committed until stopped cleanup"));
        }
        cleanup_own_stop(dir, &me.process_creation)?;
        // No live owner holds the lease here: any workspace request residue is
        // dead and must not block the new owner.
        cleanup_stale_workspace_request(dir);
        cleanup_stale_directional_request(dir);
        cleanup_stale_send_output_request(dir);
        cleanup_stale_migrate_workspace_request(dir);
        // Same lease, same guarantee: no live project icon exists, so prune
        // a crash ghost through the stable GUID before this owner adds its
        // own (tolerant, unclaimed).
        let _ = crate::tray_sys::remove_stale_icon();
        let windows: Vec<crate::model::WindowIdentity> = Vec::new();
        let span = if seconds == 0 {
            "untimed".to_owned()
        } else {
            format!("seconds={seconds}")
        };
        // Open the owner log before the first row: in trace mode the
        // per-run proof file is created refusing a preexisting path (one
        // run never overwrites another; `cmd_ready` derives the same
        // path); routine evidence lands in the shared daemon log. This
        // also installs the shared panic guard (into the daemon directory
        // `panic.log`) before worker threads/native startup below.
        let log_file = log_path_for(dir, &me.process_creation);
        let proof_path = if trace {
            Some(log_file.as_path())
        } else {
            None
        };
        let owner_log = crate::owner_log::open_owner_log(trace, proof_path)
            .map_err(|e| err(format!("error: log open: {e}")))?;
        let _log_shutdown = OwnerLogShutdownGuard;
        if product {
            // Product log vocabulary: structured JSON, no native ids (no pid,
            // creation, SID, or session). Legacy spike/dev lines stay below.
            owner_log.append_line("{\"event\":\"run-start\",\"mode\":\"product\"}");
        } else {
            owner_log.append_line(&format!("run start pid={} {span}", me.pid));
        }
        if trace && !product {
            owner_log.append_proof_line(&format!(
                "run owner pid={} creation={} sid={} session={}",
                me.pid, me.process_creation, me.user_sid, me.session_id
            ));
        }
        point_current(dir, &me.process_creation)?;
        let record = RecoveryLedger {
            v: LEDGER_SCHEMA_VERSION,
            owner: (*me).clone(),
            windows,
            mouse_snap: None,
        };
        store
            .commit(&record)
            .map_err(|e| err(format!("error: ledger commit: {e}")))?;
        // Product crash watcher starts after the commit and before the body
        // (no hide can precede it) so a crash past any later commit still
        // auto-reveals. Diagnostics-only runs never spawn one.
        let mut watcher: Option<std::process::Child> = None;
        if product {
            match crate::product_hide::sys::spawn_watcher(me, dir) {
                Ok(child) => watcher = Some(child),
                Err(e) => {
                    let _ = std::fs::remove_file(dir.join(LEDGER_FILE_NAME));
                    cleanup_stale_workspace_request(dir);
                    cleanup_stale_directional_request(dir);
                    cleanup_stale_send_output_request(dir);
                    cleanup_stale_migrate_workspace_request(dir);
                    return Err(e);
                }
            }
        }
        // Mouse prevention is deferred until the loop observes an actual
        // active tick or resume: setup here must not disable while a
        // fullscreen foreground is already holding the session, only to have
        // the loop immediately restore. The loop drives the first effect via
        // resume/setup phases; teardown below plus crash restore keep the
        // lease-held guarantee.
        let snap_want = product && snap_prevention;
        // Scope-guard/finalizer shape: teardown runs on ordinary errors too.
        // It only restores while the live value is still ours and never
        // overwrites the body's result; uncertain reads retain the ledger.
        let body_result = body(&owner_log, dir, me, &store);
        // Ordinary callback-return marker: distinguishes a returned `Err`
        // from no return at all (abrupt termination leaves no marker, and
        // the existing `run-end` below is skipped on `Err`). Outcome only,
        // never the error content.
        let callback_outcome = if body_result.is_ok() { "ok" } else { "err" };
        owner_log.append_line(&format!(
            "{{\"event\":\"owner-exit\",\"phase\":\"callback-returned\",\"outcome\":\"{callback_outcome}\"}}"
        ));
        // The request queue never outlives its owner: drop our own pending
        // marker (exact creation match) on every teardown path so stop and
        // restore observe no residue.
        cleanup_own_workspace_request(dir, &me.process_creation);
        cleanup_own_directional_request(dir, &me.process_creation);
        cleanup_own_send_output_request(dir, &me.process_creation);
        cleanup_own_migrate_workspace_request(dir, &me.process_creation);
        if snap_want {
            snap_drive_restore(&owner_log, me, &store, "teardown");
        }
        // Restore before stopping the watcher. Leave it available when an
        // exact durable preimage or hide claim could not be recovered.
        let mut keep_recovery = false;
        if product {
            let (restored, pending) =
                crate::tiling_sys::restore_current_preimages(dir, &me.process_creation);
            if restored > 0 || pending {
                owner_log.append_value(&serde_json::json!({
                    "event": "durable-preimage-restore",
                    "phase": "teardown",
                    "outcome": if pending { "pending" } else { "restored" },
                    "count": restored,
                }));
            }
            keep_recovery = teardown_product_claims(&owner_log, me, &store) || pending;
        }
        if let Some(mut child) = watcher
            && !keep_recovery
        {
            crate::product_hide::sys::stop_watcher(&mut child, dir, &me.process_creation);
        }
        let stopped = match body_result {
            Ok(stopped) => stopped,
            Err(e) => {
                // Record the body failure on the lane this run selected
                // before surfacing it: verbatim on the proof lane (trace
                // mode), outcome-only on the daemon lane (routine mode
                // never carries error strings or paths).
                if owner_log.has_proof() {
                    let msg = e.to_string();
                    if product {
                        owner_log.append_proof_json(&serde_json::json!({
                            "event": "run-error",
                            "error": msg,
                        }));
                    } else {
                        owner_log.append_proof_line(&format!("run failed: {msg}"));
                    }
                } else {
                    owner_log.append_value(&serde_json::json!({
                        "event": "run-error",
                        "outcome": "err",
                    }));
                }
                return Err(e);
            }
        };
        let log_path = owner_log
            .reported_path()
            .unwrap_or_else(|| log_file.clone())
            .to_string_lossy()
            .into_owned();
        if product {
            let status = if stopped { "stopped" } else { "expired" };
            owner_log.append_line(&format!(
                "{{\"event\":\"run-end\",\"status\":\"{status}\"}}"
            ));
            Ok(serde_json::json!({"status": status, "log_path": log_path}).to_string())
        } else {
            let (status, message) = if stopped {
                ("stopped", "run stop-request observed")
            } else {
                ("expired", "run deadline expired")
            };
            owner_log.append_line(message);
            Ok(
                serde_json::json!({"status": status, "owner": me, "log_path": log_path})
                    .to_string(),
            )
        }
    }

    fn caller_owns(me: &crate::model::ProcessIdentity, record: &RecoveryLedger) -> Result<bool> {
        if me.user_sid != record.owner.user_sid || me.session_id != record.owner.session_id {
            return Ok(false);
        }
        let exe = current_exe_path().map_err(|e| err(format!("error: exe {e}")))?;
        Ok(super::exe_paths_equal(&exe, &record.owner.exe_path))
    }

    fn target_verified(held: &HeldProcess, _pid: u32) -> Result<()> {
        let rid = held
            .integrity()
            .map_err(|e| err(format!("error: target integrity {e}")))?;
        if !is_medium_rid(rid) {
            return Err(err(format!("refuse: target integrity {rid} is not medium")));
        }
        Ok(())
    }

    fn not_ready() -> Result<String> {
        Ok(serde_json::json!({"ready": false}).to_string())
    }

    pub fn cmd_ready() -> Result<String> {
        let dir: PathBuf =
            ledger_directory().map_err(|e| err(format!("error: ledger dir: {e}")))?;
        let Some(record) = unlocked(&dir)? else {
            return not_ready();
        };
        if !caller_owns(&medium_caller()?, &record)? {
            return not_ready();
        }
        let Some((held, live)) = held_live(record.owner.pid)? else {
            return not_ready();
        };
        if live != record.owner || !held.is_alive() {
            return not_ready();
        }
        match target_verified(&held, record.owner.pid) {
            Ok(()) => {}
            Err(e) if e.to_string().starts_with("refuse:") => {
                return not_ready();
            }
            Err(e) => return Err(e),
        }
        if !record.windows.is_empty() {
            for w in &record.windows {
                // Hidden claims verify identity-only: a safely hidden
                // retained member may read maximized or captionless, which
                // the strict admission gates would refuse.
                let snap = match crate::product_hide::sys::query_recovery(w.hwnd, &record.owner) {
                    Ok(s) => s,
                    Err(_) => return not_ready(),
                };
                if snap.process != w.process
                    || snap.nonce.as_deref() != Some(w.tag.as_str())
                    || snap.visible
                {
                    return not_ready();
                }
            }
        }
        // Report the lane this run actually writes: the per-run proof file
        // in trace mode, otherwise the shared daemon log.
        let proof_path = log_path_for(&dir, &record.owner.process_creation);
        let reported = if proof_path.exists() {
            proof_path
        } else {
            crate::owner_log::daemon_log_path().unwrap_or(proof_path)
        };
        let log_path = reported.to_string_lossy().into_owned();
        Ok(
            serde_json::json!({"ready": true, "owner": record.owner, "log_path": log_path})
                .to_string(),
        )
    }

    fn unlocked(dir: &Path) -> Result<Option<RecoveryLedger>> {
        match std::fs::read(dir.join(LEDGER_FILE_NAME)) {
            Ok(bytes) => {
                let text =
                    std::str::from_utf8(&bytes).map_err(|_| err("refuse: corrupt ledger"))?;
                parse_ledger(text)
                    .map(Some)
                    .map_err(|_| err("refuse: corrupt ledger"))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(err(format!("error: ledger read: {e}"))),
        }
    }

    /// Strict owner-death check: absent pid or identity is dead; access and
    /// other failures are errors (never treated as absent or alive).
    fn owner_dead(expected: &crate::model::ProcessIdentity) -> Result<bool> {
        let held = match HeldProcess::open(expected.pid) {
            Ok(h) => h,
            Err(IdentityError::Absent) => return Ok(true),
            Err(e) => return Err(err(format!("error: owner {e}"))),
        };
        let live = match held.identity() {
            Ok(l) => l,
            Err(IdentityError::Absent) => return Ok(true),
            Err(e) => return Err(err(format!("error: owner {e}"))),
        };
        if live != *expected {
            return Ok(true);
        }
        let alive = held
            .liveness()
            .map_err(|e| err(format!("error: owner {e}")))?;
        Ok(!alive)
    }

    /// Dead-owner independent restore under an already-held lease: verified
    /// hidden windows (helper and product claims) plus the optional Snap
    /// preimage. `expected` binds the exact owner while the lock is held; a
    /// replacement ledger refuses with `owner-replaced` instead of touching
    /// it. Product nonces leave only after a verified reveal or release;
    /// missing/destroyed/recycled windows retire with no writes; uncertain
    /// identities refuse and retain the ledger. Returns the window count and
    /// whether a Snap write ran.
    pub(crate) fn restore_under_lease(
        store: &LedgerStore,
        expected: Option<&crate::model::ProcessIdentity>,
    ) -> Result<(usize, bool)> {
        let dir = ledger_directory().map_err(|e| err(format!("error: ledger dir: {e}")))?;
        let me = medium_caller()?;
        let Some(record) = committed_or_none(store)? else {
            match read_stop(&dir)? {
                Some(text) if !stop_request_matches(&text, &me.process_creation) => {
                    return Err(err("refuse: orphan stop.request"));
                }
                Some(_) => cleanup_own_stop(&dir, &me.process_creation)?,
                None => {}
            }
            cleanup_own_workspace_request(&dir, &me.process_creation);
            cleanup_own_directional_request(&dir, &me.process_creation);
            cleanup_own_send_output_request(&dir, &me.process_creation);
            cleanup_own_migrate_workspace_request(&dir, &me.process_creation);
            let _ = crate::tiling_sys::recover_durable_preimages(&dir, &me.process_creation);
            // No committed owner means no live icon: prune a crash ghost, if
            // any, through the stable project GUID (tolerant, unclaimed).
            let _ = crate::tray_sys::remove_stale_icon();
            return Ok((0, false));
        };
        if !caller_owns(&me, &record)? {
            return Err(err("refuse: owner mismatch"));
        }
        if let Some(want) = expected
            && !watcher_may_restore(want, &record.owner)
        {
            return Err(err("refuse: owner-replaced"));
        }
        // Owner must be dead; PID reuse with different full identity is dead.
        if !owner_dead(&record.owner)? {
            return Err(err("refuse: owner still active"));
        }
        // R12 durable preimages: the dead owner's rows are foreign to the
        // restoring process, so the restoring session is the exclusion scope;
        // a live current session's own preimages are never touched. Runs after
        // the dead-owner proof and before revealing windows.
        let _ = crate::tiling_sys::recover_durable_preimages(&dir, &me.process_creation);
        // The owner is dead, so no live project icon exists: prune the crash
        // ghost through the stable GUID before revealing windows (tolerant,
        // unclaimed; same-user trust like every recovery step here).
        let _ = crate::tray_sys::remove_stale_icon();
        for w in &record.windows {
            match crate::product_hide::sys::reveal_product_claim(store, &record.owner, w) {
                Ok(_) => {}
                Err(e) => {
                    let msg = e.to_string();
                    // Retired claims already cleaned their ledger note;
                    // uncertain identities keep the residue.
                    if msg.starts_with("uncertain:") || msg.starts_with("error:") {
                        return Err(e);
                    }
                    return Err(err(format!("refuse: restore hwnd={} {msg}", w.hwnd)));
                }
            }
        }
        let mut snap_restored = false;
        if mouse_snap_owned(record.mouse_snap) {
            let live = crate::mouse_snap::sys::get().ok();
            match mouse_snap_restore_decision(record.mouse_snap, live) {
                MouseSnapRestoreDecision::Restore => {
                    match crate::mouse_snap::sys::set_verified(true) {
                        Ok(true) => snap_restored = true,
                        Ok(false) => {
                            return Err(err("error: mouse-snap restore mismatch"));
                        }
                        Err(e) => return Err(e),
                    }
                }
                // Foreign `TRUE` drift: preserve it, clean the resolved claim
                // with the windows below. No write under any drift.
                MouseSnapRestoreDecision::PreserveDrift => {}
                MouseSnapRestoreDecision::NoOwnedMutation => {}
                MouseSnapRestoreDecision::UncertainRetain => {
                    return Err(err("error: mouse-snap preimage read failed"));
                }
            }
        }
        let count = record.windows.len();
        cleanup_own_stop(&dir, &record.owner.process_creation)?;
        cleanup_own_workspace_request(&dir, &record.owner.process_creation);
        cleanup_own_directional_request(&dir, &record.owner.process_creation);
        cleanup_own_send_output_request(&dir, &record.owner.process_creation);
        cleanup_own_migrate_workspace_request(&dir, &record.owner.process_creation);
        std::fs::remove_file(dir.join(LEDGER_FILE_NAME))
            .map_err(|e| err(format!("error: ledger cleanup: {e}")))?;
        Ok((count, snap_restored))
    }

    fn restore_locked() -> Result<(usize, bool)> {
        let dir = ledger_directory().map_err(|e| err(format!("error: ledger dir: {e}")))?;
        if !dir.exists() {
            return Ok((0, false));
        }
        let store = open_store(&dir)?;
        restore_under_lease(&store, None)
    }

    pub fn cmd_restore() -> Result<String> {
        let (windows, snap_restored) = restore_locked()?;
        Ok(serde_json::json!({
            "restored": true,
            "windows": windows,
            "ledger_cleaned": true,
            "mouse_snap_restored": snap_restored,
        })
        .to_string())
    }

    pub fn cmd_stop(terminate: bool) -> Result<String> {
        let dir: PathBuf =
            ledger_directory().map_err(|e| err(format!("error: ledger dir: {e}")))?;
        let Some(record) = unlocked(&dir)? else {
            return Ok(stop_json(terminate, false, false));
        };
        if !caller_owns(&medium_caller()?, &record)? {
            return Err(err("refuse: owner mismatch"));
        }
        // Full ledger identity readback on a held query handle. Do not write
        // a marker, wait, or terminate on any mismatch.
        let Some((held, live)) = held_live(record.owner.pid)? else {
            return Ok(stop_json(terminate, true, true));
        };
        if live != record.owner || !held.is_alive() {
            return Ok(stop_json(terminate, true, true));
        }
        target_verified(&held, record.owner.pid)?;
        // The privileged open re-reads creation/exe/user/session/integrity
        // itself; `held` stays alive so the PID cannot be recycled between
        // the identity readback above and that open.
        let own = match crate::native::open_own_lifecycle(
            &held,
            &record.owner.process_creation,
            terminate,
        ) {
            Ok(own) => own,
            Err(IdentityError::Absent | IdentityError::CreationMismatch) => {
                return Ok(stop_json(terminate, true, true));
            }
            Err(IdentityError::NotOwn(_)) => {
                return Err(err("refuse: owner identity mismatch"));
            }
            Err(e) => return Err(err(format!("error: owner {e}"))),
        };
        if terminate {
            own.terminate()
                .map_err(|e| err(format!("error: terminate {e}")))?;
        } else {
            // Atomic stop publish (same-directory temp plus rename-replace,
            // overwriting any pending stop): the ledger watch carries
            // file-name events only, so the signaled rename must expose
            // complete content — a direct write could wake the owner on the
            // create before the body lands and lose the stop. Overwrite
            // semantics preserved: repeated stops replace, never refuse.
            match crate::storage::publish_replace(
                &dir,
                STOP_REQUEST_FILE,
                record.owner.process_creation.as_bytes(),
                "stop",
            ) {
                Ok(()) => {}
                Err(e) => {
                    return Err(err(format!("error: stop request write: {e}")));
                }
            }
        }
        let exited = own.wait(STOP_WAIT_MS);
        if !exited {
            return Err(err("error: owner exit timeout"));
        }
        // The owner loop consumes its request once, but a stop racing a
        // pending dispatch must leave no marker behind: drop the exact
        // owner's residue (creation match only) after a verified exit.
        cleanup_own_workspace_request(&dir, &record.owner.process_creation);
        cleanup_own_directional_request(&dir, &record.owner.process_creation);
        cleanup_own_send_output_request(&dir, &record.owner.process_creation);
        cleanup_own_migrate_workspace_request(&dir, &record.owner.process_creation);
        Ok(stop_json(terminate, true, true))
    }

    fn stop_json(terminate: bool, exited: bool, recovery_required: bool) -> String {
        let key = if terminate {
            "emergency_stopped"
        } else {
            "stopped"
        };
        serde_json::json!({key: exited, "owner_exited": exited, "recovery_required": recovery_required})
            .to_string()
    }
}

#[cfg(all(test, windows))]
mod fixture_test;

#[cfg(test)]
mod tests {
    use super::exe_paths_equal;

    #[test]
    fn exe_paths_equal_normalizes_extended_prefix_separators_and_ascii_case() {
        assert!(exe_paths_equal(
            r"\\?\C:\Program Files\OmniTiler\omnitiler.exe",
            "c:/program files/omnitiler/OMNITILER.EXE"
        ));
        assert!(exe_paths_equal(r"C:\a\b.exe", r"C:\a\b.exe"));
        assert!(!exe_paths_equal(r"C:\a\b.exe", r"C:\a\c.exe"));
    }
}
