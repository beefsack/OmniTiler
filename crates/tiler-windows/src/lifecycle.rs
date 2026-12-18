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
    /// before every startup side effect (startup restore/adoption,
    /// first-run prompt) and held through owner cleanup; the recovery
    /// store below remains the sole restore/lease authority; the
    /// reservation only makes overlapping product startups idempotent,
    /// atomically, with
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
    /// Dead-owner residue is restored under the startup lease inside the
    /// guarded run below: a clean sweep commits empty, and holds-only
    /// residue is adopted at the initial commit. The crash watcher is
    /// managed centrally by the guarded run: spawned before the body,
    /// stopped after the reveal, and left running when the reveal keeps
    /// residue so owner exit still triggers recovery.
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
        // Once-read edit: one parse inside `edit_committed` replaces
        // the former read-here plus re-read inside `commit`; the
        // missing-ledger refusal, owner gate, and committed windows
        // preservation are unchanged.
        let applied = store
            .edit_committed(owner, |existing| {
                Some(RecoveryLedger {
                    v: LEDGER_SCHEMA_VERSION,
                    owner: existing.owner.clone(),
                    windows: existing.windows.clone(),
                    mouse_snap: preimage,
                })
            })
            .map_err(|e| match e {
                crate::storage::StorageError::DifferentOwner => {
                    err("refuse: ledger owner changed under lease")
                }
                crate::storage::StorageError::Ledger(_) => err("refuse: corrupt ledger"),
                crate::storage::StorageError::LockContended => {
                    err("refuse: another owner holds the store")
                }
                crate::storage::StorageError::Io(io) => err(format!("error: ledger commit: {io}")),
            })?;
        if applied.is_none() {
            return Err(err("refuse: ledger missing under owner lease"));
        }
        Ok(())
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
    /// result. Returns true only when the crash watcher must stay running:
    /// a genuine reveal error (the Err-derived claims from
    /// `reveal_all_product`) keeps it so owner exit still triggers recovery.
    /// A typed verified-visible pending hold (`Ok(Uncertain)`, whose ledger
    /// row and nonce the reveal kept) is residue but not a watcher reason:
    /// with no genuine error alongside, the watcher stops cleanly and the
    /// slim ledger row is left for a later restore or adoption pass. The
    /// caller ORs in pending durable preimages, which keep the watcher.
    fn teardown_product_claims(
        owner: &crate::owner_log::OwnerLog,
        me: &crate::model::ProcessIdentity,
        store: &LedgerStore,
    ) -> bool {
        let (outcomes, genuine) = crate::product_hide::sys::reveal_all_product(store, me);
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
        let residue = crate::product_hide::teardown_keep_ledger(&outcomes);
        let keep_watcher = !genuine.is_empty();
        owner.append_value(&serde_json::json!({
            "event": "product-hide-teardown",
            "outcomes": summary,
            "residue": residue,
        }));
        keep_watcher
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
        // Product startups restore a dead owner's record under this same
        // lease (no separate preflight lease): a clean sweep removes the
        // ledger and the normal empty commit follows, while holds-only
        // residue is adopted at the initial commit below. Genuinely
        // unresolved residue refuses startup with the slim ledger kept.
        // The spike path keeps the plain committed-ledger refusal.
        let mut adopt_from: Option<crate::model::ProcessIdentity> = None;
        if let Some(existing) = committed_or_none(&store)? {
            if !product {
                return Err(err("refuse: ledger committed until stopped cleanup"));
            }
            let outcome = restore_under_lease(&store, Some(&existing.owner))?;
            adopt_from = startup_adoption_candidate(&outcome, &existing.owner)?;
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
        // Initial ledger commit point: adopted holds keep their exact rows
        // under the new owner (re-verified here, fail closed); every other
        // startup commits the normal empty record.
        let adopted_holds = if let Some(old_owner) = &adopt_from {
            adopt_startup_holds(&store, me, old_owner)?;
            true
        } else {
            store
                .commit(&record)
                .map_err(|e| err(format!("error: ledger commit: {e}")))?;
            false
        };
        // Product crash watcher starts after the commit and before the body
        // (no hide can precede it) so a crash past any later commit still
        // auto-reveals. Diagnostics-only runs never spawn one.
        let mut watcher: Option<std::process::Child> = None;
        if product {
            match crate::product_hide::sys::spawn_watcher(me, dir) {
                Ok(child) => watcher = Some(child),
                Err(e) => {
                    // Adopted claims are never deleted on a watcher failure:
                    // the ledger stays under this owner for the next
                    // restore/adoption. The no-claim branch removes its
                    // just-committed empty record as before.
                    if !adopted_holds {
                        let _ = std::fs::remove_file(dir.join(LEDGER_FILE_NAME));
                    }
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
                // the strict admission gates would refuse. A row marked
                // unconfirmed may yet read visible while its accepted
                // hide post is outstanding; only an unmarked row reading
                // visible refuses readiness.
                let snap = match crate::product_hide::sys::query_recovery(w.hwnd, &record.owner) {
                    Ok(s) => s,
                    Err(_) => return not_ready(),
                };
                if snap.process != w.process
                    || snap.nonce.as_deref() != Some(w.tag.as_str())
                    || (snap.visible && !w.hide_uncertain)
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

    /// Same-lease dead-owner restore result, shared by the CLI restore, the
    /// crash watcher, and a later startup adoption pass. Expected holds are
    /// the verified-visible pending claims (typed `Ok(Uncertain)` from the
    /// reveal): their ledger rows and nonces stay for a later restore or
    /// adoption, but they are not genuine failures. Genuine unresolved rows
    /// are reveal errors, and a Snap claim that could not be resolved (read
    /// failure, unverified setter, or a failed relinquish persist) also
    /// stays. `windows` counts the committed rows at sweep start.
    #[derive(Debug, Clone, PartialEq, Eq, Default)]
    pub(crate) struct LeaseRestoreOutcome {
        pub windows: usize,
        pub snap_restored: bool,
        pub verified_visible_holds: Vec<crate::model::WindowIdentity>,
        pub unresolved_windows: Vec<crate::model::WindowIdentity>,
        pub snap_unresolved: bool,
    }

    impl LeaseRestoreOutcome {
        /// True when any exact claim or the Snap claim remains unresolved
        /// for a reason other than the expected verified-visible holds.
        #[must_use]
        pub fn has_genuine_unresolved(&self) -> bool {
            !self.unresolved_windows.is_empty() || self.snap_unresolved
        }

        /// True when the slim ledger residue is kept: any unresolved row
        /// (expected hold or genuine) or an unresolved owned Snap claim.
        /// Only a fully resolved sweep removes the ledger file.
        #[must_use]
        pub fn keeps_ledger(&self) -> bool {
            !self.verified_visible_holds.is_empty() || self.has_genuine_unresolved()
        }
    }

    /// Startup adoption candidate from a same-lease restore outcome: `None`
    /// for a clean sweep (the ledger file is gone), `Some(old_owner)` for
    /// holds-only residue, and a refusal for genuinely unresolved rows or
    /// Snap. Adoption itself is re-verified at the initial commit point in
    /// [`adopt_startup_holds`].
    fn startup_adoption_candidate(
        outcome: &LeaseRestoreOutcome,
        old_owner: &crate::model::ProcessIdentity,
    ) -> Result<Option<crate::model::ProcessIdentity>> {
        if outcome.has_genuine_unresolved() {
            return Err(err(format!(
                "refuse: dead-owner residue unresolved unresolved_windows={} mouse_snap_unresolved={}",
                outcome.unresolved_windows.len(),
                outcome.snap_unresolved,
            )));
        }
        if outcome.keeps_ledger() {
            return Ok(Some(old_owner.clone()));
        }
        Ok(None)
    }

    /// Adopt holds-only dead-owner residue at the initial ledger commit
    /// point. Re-reads the committed record under this lease: the exact
    /// old owner must still own it, no owned Snap claim may remain, and
    /// every surviving row must still prove as an exact marked-visible
    /// claim (`marked_visible` fails closed on unreadable reads, so a
    /// hide landing late or a recycled window refuses here instead of
    /// adopting). Only then does the exact-owner-checked atomic adoption
    /// replace the owner, preserving version, rows, and preimage. Every
    /// refusal leaves the old record untouched for a later restore.
    fn adopt_startup_holds(
        store: &LedgerStore,
        me: &crate::model::ProcessIdentity,
        old_owner: &crate::model::ProcessIdentity,
    ) -> Result<()> {
        let Some(current) = committed_or_none(store)? else {
            return Err(err("refuse: adopted ledger missing at startup commit"));
        };
        if current.owner != *old_owner {
            return Err(err("refuse: ledger owner changed at startup adoption"));
        }
        if mouse_snap_owned(current.mouse_snap) || current.windows.is_empty() {
            return Err(err("refuse: startup adoption residue not holds-only"));
        }
        for claim in &current.windows {
            if !crate::product_hide::sys::marked_visible(old_owner, claim) {
                return Err(err("refuse: startup adoption claim not marked-visible"));
            }
        }
        match store.adopt_dead_owner(old_owner, me) {
            Ok(true) => Ok(()),
            Ok(false) => Err(err("refuse: ledger owner changed at startup adoption")),
            Err(crate::storage::StorageError::Ledger(_)) => Err(err("refuse: corrupt ledger")),
            Err(crate::storage::StorageError::LockContended) => {
                Err(err("refuse: another owner holds the store"))
            }
            Err(e) => Err(err(format!("error: ledger commit: {e}"))),
        }
    }

    /// Dead-owner independent restore under an already-held lease: verified
    /// hidden windows (helper and product claims) plus the optional Snap
    /// preimage. `expected` binds the exact owner while the lock is held; a
    /// replacement ledger refuses with `owner-replaced` instead of touching
    /// it. Product nonces leave only after a verified reveal or release;
    /// missing/destroyed/recycled windows retire with no writes. The full
    /// sweep runs in [`restore_sweep_under_lease`]: every row is attempted,
    /// Snap is decided independently of the rows, dead-owner requests are
    /// cleaned, and the ledger file is removed only when nothing remains
    /// unresolved. Residue cases return `Ok` with the typed outcome (the
    /// slim ledger is kept); pre-sweep refusals stay `Err`.
    pub(crate) fn restore_under_lease(
        store: &LedgerStore,
        expected: Option<&crate::model::ProcessIdentity>,
    ) -> Result<LeaseRestoreOutcome> {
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
            return Ok(LeaseRestoreOutcome::default());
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
        restore_sweep_under_lease(
            &dir,
            store,
            &record,
            || crate::mouse_snap::sys::get().ok(),
            || crate::mouse_snap::sys::set_verified(true),
        )
    }

    /// Full dead-owner sweep under an already-held lease, after the caller
    /// proved caller ownership, the exact-owner binding, and owner death
    /// (and ran the durable-preimage and tray pre-steps). `record` is the
    /// committed snapshot at sweep start; per-claim reveals trim the
    /// durable rows under the same lease as they resolve. Every row is
    /// attempted: hidden rows reveal, absent/recycled rows retire through
    /// the reveal, verified-visible pending holds keep their row and
    /// nonce, and genuine errors keep their row without stopping later
    /// rows. Snap is then decided independently of the rows. Dead-owner
    /// request markers are cleaned either way. The ledger file is removed
    /// only when nothing remains unresolved (no holds, no genuine rows,
    /// no unresolved owned Snap); otherwise the file stays as the slim
    /// residue (unresolved rows plus any unresolved Snap claim). A
    /// resolved Snap claim is relinquished into that residue with one
    /// persist when rows remain; when the ledger is about to be removed
    /// the relinquish write is skipped, since per-claim reveals already
    /// trimmed the file and deletion cleans the claim with no extra
    /// synced write. The Snap live read and the verified restore setter
    /// are leaf seams: production passes the native calls, tests script
    /// them without native actions.
    fn restore_sweep_under_lease(
        dir: &Path,
        store: &LedgerStore,
        record: &RecoveryLedger,
        snap_live: impl FnOnce() -> Option<bool>,
        snap_set_true: impl FnOnce() -> Result<bool>,
    ) -> Result<LeaseRestoreOutcome> {
        let mut outcome = LeaseRestoreOutcome {
            windows: record.windows.len(),
            ..LeaseRestoreOutcome::default()
        };
        // Hookless batch reveal (no waiter, no gate, no owner pump):
        // every row is prepared fresh and posted before settlement
        // under one shared deadline, and proved rows retire in one
        // ledger commit - the same per-row classification the former
        // per-window loop derived from `Ok(Uncertain)` holds versus
        // `Err` genuine rows, now typed on the outcome itself.
        let requests: Vec<crate::product_hide::sys::BatchRevealRequest> = record
            .windows
            .iter()
            .map(|w| crate::product_hide::sys::BatchRevealRequest {
                claim: w.clone(),
                minimized: w.show.minimized,
            })
            .collect();
        let outcomes = crate::product_hide::sys::reveal_claims_batch(
            store,
            &record.owner,
            &requests,
            crate::product_hide::sys::BatchRevealContext::default(),
        );
        for (w, batch_outcome) in record.windows.iter().zip(outcomes) {
            if batch_outcome.is_pending_hold() {
                // Verified-visible pending hold: the reveal kept the
                // nonce and the ledger note; record the exact claim
                // and move on without any live-window wait.
                outcome.verified_visible_holds.push(w.clone());
            } else if batch_outcome.is_genuine_unresolved() {
                outcome.unresolved_windows.push(w.clone());
            }
        }
        if mouse_snap_owned(record.mouse_snap) {
            match mouse_snap_restore_decision(record.mouse_snap, snap_live()) {
                MouseSnapRestoreDecision::Restore => match snap_set_true() {
                    // Verified TRUE readback completes the activation.
                    Ok(true) => outcome.snap_restored = true,
                    Ok(false) | Err(_) => outcome.snap_unresolved = true,
                },
                // Foreign `TRUE` drift: preserve it, no write under drift;
                // the resolved claim is relinquished below or with the
                // ledger deletion.
                MouseSnapRestoreDecision::PreserveDrift => {}
                MouseSnapRestoreDecision::NoOwnedMutation => {}
                MouseSnapRestoreDecision::UncertainRetain => {
                    outcome.snap_unresolved = true;
                }
            }
        }
        let window_residue =
            !outcome.verified_visible_holds.is_empty() || !outcome.unresolved_windows.is_empty();
        if !outcome.snap_unresolved && mouse_snap_owned(record.mouse_snap) && window_residue {
            // The ledger stays for the window residue: persist the
            // resolved Snap relinquish (preserving the trimmed rows) so
            // the slim residue carries no owned Snap claim.
            if snap_note(store, &record.owner, None).is_err() {
                outcome.snap_unresolved = true;
            }
        }
        cleanup_own_stop(dir, &record.owner.process_creation)?;
        cleanup_own_workspace_request(dir, &record.owner.process_creation);
        cleanup_own_directional_request(dir, &record.owner.process_creation);
        cleanup_own_send_output_request(dir, &record.owner.process_creation);
        cleanup_own_migrate_workspace_request(dir, &record.owner.process_creation);
        if !outcome.keeps_ledger() {
            std::fs::remove_file(dir.join(LEDGER_FILE_NAME))
                .map_err(|e| err(format!("error: ledger cleanup: {e}")))?;
        }
        Ok(outcome)
    }

    fn restore_locked() -> Result<LeaseRestoreOutcome> {
        let dir = ledger_directory().map_err(|e| err(format!("error: ledger dir: {e}")))?;
        if !dir.exists() {
            return Ok(LeaseRestoreOutcome::default());
        }
        let store = open_store(&dir)?;
        restore_under_lease(&store, None)
    }

    pub fn cmd_restore() -> Result<String> {
        let outcome = restore_locked()?;
        if outcome.keeps_ledger() {
            return Err(err(format!(
                "uncertain: restore incomplete unresolved_windows={} verified_visible_holds={} mouse_snap_unresolved={}",
                outcome.unresolved_windows.len(),
                outcome.verified_visible_holds.len(),
                outcome.snap_unresolved,
            )));
        }
        Ok(serde_json::json!({
            "restored": true,
            "windows": outcome.windows,
            "ledger_cleaned": true,
            "mouse_snap_restored": outcome.snap_restored,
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

    /// Offline sweep/teardown proofs through the fake leaf seams with an
    /// isolated temp ledger: the real reveal phase, Snap decision, and
    /// ledger trimming run; no native window, Snap, tray, or identity
    /// action does (the core receives scripted Snap leaves and the caller
    /// gates live in the wrapper).
    #[cfg(test)]
    mod restore_sweep_tests {
        use super::*;
        use crate::model::{ProcessIdentity, WindowClaimKind, WindowIdentity};
        use crate::product_hide::sys::fake::{
            FakeWindow, post_modes, register, unregister_all, with, with_mut,
        };
        use std::cell::Cell;

        fn owner() -> ProcessIdentity {
            ProcessIdentity {
                pid: 999,
                process_creation: "owner-creation".to_owned(),
                user_sid: "S-1-5-21-1000".to_owned(),
                session_id: 1,
                exe_path: "C:\\owner.exe".to_owned(),
            }
        }

        fn target(pid: u32) -> ProcessIdentity {
            ProcessIdentity {
                pid,
                process_creation: format!("target-creation-{pid}"),
                user_sid: "S-1-5-21-1000".to_owned(),
                session_id: 1,
                exe_path: "C:\\Apps\\app.exe".to_owned(),
            }
        }

        fn claim(hwnd: u64, pid: u32, tag: &str, hide_uncertain: bool) -> WindowIdentity {
            WindowIdentity {
                hwnd,
                process: target(pid),
                tag: tag.to_owned(),
                kind: WindowClaimKind::Product,
                show: Default::default(),
                hide_uncertain,
            }
        }

        fn seed(tag: &str, record: &RecoveryLedger) -> PathBuf {
            let dir = std::env::temp_dir().join(format!(
                "omnitiler-lifecycle-restore-{tag}-{}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("temp dir");
            let store = LedgerStore::open(&dir).expect("seed store open");
            store.commit(record).expect("seed commit");
            drop(store);
            dir
        }

        fn register_window(
            hwnd: u64,
            pid: u32,
            nonce: Option<String>,
            visible: bool,
            post_ok: bool,
        ) {
            register(
                hwnd,
                FakeWindow {
                    pid,
                    process: target(pid),
                    nonce,
                    member_tag: Some("member-tag-1".to_owned()),
                    visible,
                    iconic: false,
                    maximized: false,
                    alive: true,
                    post_ok,
                    defer: false,
                },
            );
        }

        fn committed(store: &LedgerStore) -> RecoveryLedger {
            store
                .committed()
                .expect("committed read")
                .expect("committed ledger")
        }

        fn hwnds(record: &RecoveryLedger) -> Vec<u64> {
            record.windows.iter().map(|w| w.hwnd).collect()
        }

        const OWNED_SNAP: Option<MouseSnapPreimage> = Some(MouseSnapPreimage {
            original: true,
            owned: true,
        });

        #[test]
        fn restore_sweep_continues_past_genuine_error_and_retires_absent() {
            let dead = owner();
            let genuine = claim(9511, 5101, "0000000000009511", true);
            let absent = claim(9512, 5102, "0000000000009512", true);
            let revealable = claim(9513, 5103, "0000000000009513", true);
            let record = RecoveryLedger {
                v: LEDGER_SCHEMA_VERSION,
                owner: dead.clone(),
                windows: vec![genuine.clone(), absent, revealable.clone()],
                mouse_snap: OWNED_SNAP,
            };
            let dir = seed("continues-past-error", &record);
            std::fs::write(dir.join(STOP_REQUEST_FILE), "owner-creation").expect("stop seed");
            let store = LedgerStore::open(&dir).expect("store reopen");
            register_window(9511, 5101, Some(genuine.tag.clone()), false, false);
            register_window(9512, 5102, None, true, true);
            register_window(9513, 5103, Some(revealable.tag.clone()), false, true);
            let setter_calls = Cell::new(0);
            let outcome = restore_sweep_under_lease(
                &dir,
                &store,
                &record,
                || Some(false),
                || {
                    setter_calls.set(setter_calls.get() + 1);
                    Ok(true)
                },
            )
            .expect("sweep completes past the genuine error");
            assert_eq!(outcome.windows, 3);
            assert_eq!(outcome.unresolved_windows, vec![genuine]);
            assert!(outcome.verified_visible_holds.is_empty());
            assert!(outcome.has_genuine_unresolved());
            assert!(outcome.keeps_ledger());
            assert!(outcome.snap_restored);
            assert!(!outcome.snap_unresolved);
            assert_eq!(setter_calls.get(), 1, "Snap decided independent of rows");
            assert_eq!(
                with(9513, |w| w.visible),
                Some(true),
                "row after the error still revealed"
            );
            let slim = committed(&store);
            assert_eq!(hwnds(&slim), vec![9511], "only the genuine row remains");
            assert_eq!(
                slim.mouse_snap, None,
                "resolved Snap relinquished in residue"
            );
            assert!(
                !dir.join(STOP_REQUEST_FILE).exists(),
                "dead-owner stop cleaned"
            );
            unregister_all();
            let _ = std::fs::remove_dir_all(&dir);
        }

        #[test]
        fn restore_sweep_verified_visible_hold_keeps_slim_ledger_and_persists_snap() {
            let dead = owner();
            let hold = claim(9601, 5201, "0000000000009601", true);
            let revealable = claim(9602, 5202, "0000000000009602", true);
            let record = RecoveryLedger {
                v: LEDGER_SCHEMA_VERSION,
                owner: dead.clone(),
                windows: vec![hold.clone(), revealable.clone()],
                mouse_snap: OWNED_SNAP,
            };
            let dir = seed("verified-visible-hold", &record);
            let store = LedgerStore::open(&dir).expect("store reopen");
            register_window(9601, 5201, Some(hold.tag.clone()), true, true);
            register_window(9602, 5202, Some(revealable.tag.clone()), false, true);
            let outcome =
                restore_sweep_under_lease(&dir, &store, &record, || Some(false), || Ok(true))
                    .expect("hold sweep");
            assert_eq!(outcome.verified_visible_holds, vec![hold.clone()]);
            assert!(outcome.unresolved_windows.is_empty());
            assert!(!outcome.has_genuine_unresolved());
            assert!(outcome.keeps_ledger());
            assert!(outcome.snap_restored);
            let slim = committed(&store);
            assert_eq!(hwnds(&slim), vec![9601]);
            assert!(slim.windows[0].hide_uncertain);
            assert_eq!(
                slim.mouse_snap, None,
                "resolved Snap persisted despite the hold"
            );
            assert_eq!(
                with(9601, |w| w.nonce.clone()),
                Some(Some(hold.tag.clone()))
            );
            assert_eq!(
                with(9601, |w| w.visible),
                Some(true),
                "hold never posted or waited on"
            );
            assert!(
                post_modes().iter().all(|(hwnd, _, _)| *hwnd != 9601),
                "no visibility post for the verified-visible hold"
            );
            // The queued hide lands: a later pass reveals the held row and
            // removes the ledger with no Snap claim left to decide.
            with_mut(9601, |w| w.visible = false);
            let later = committed(&store);
            let setter_calls = Cell::new(0);
            let outcome = restore_sweep_under_lease(
                &dir,
                &store,
                &later,
                || None,
                || {
                    setter_calls.set(setter_calls.get() + 1);
                    Ok(true)
                },
            )
            .expect("later sweep after the hide lands");
            assert!(outcome.verified_visible_holds.is_empty());
            assert!(!outcome.keeps_ledger());
            assert_eq!(setter_calls.get(), 0);
            assert!(
                !dir.join(LEDGER_FILE_NAME).exists(),
                "ledger removed once resolved"
            );
            assert_eq!(with(9601, |w| w.visible), Some(true));
            unregister_all();
            let _ = std::fs::remove_dir_all(&dir);
        }

        #[test]
        fn restore_sweep_clean_removes_ledger_and_preserves_snap_drift() {
            let dead = owner();
            let revealable = claim(9701, 5301, "0000000000009701", false);
            let absent = claim(9702, 5302, "0000000000009702", false);
            let record = RecoveryLedger {
                v: LEDGER_SCHEMA_VERSION,
                owner: dead.clone(),
                windows: vec![revealable.clone(), absent],
                mouse_snap: OWNED_SNAP,
            };
            let dir = seed("clean-drift", &record);
            std::fs::write(dir.join(STOP_REQUEST_FILE), "owner-creation").expect("stop seed");
            let store = LedgerStore::open(&dir).expect("store reopen");
            register_window(9701, 5301, Some(revealable.tag.clone()), false, true);
            register_window(9702, 5302, None, true, true);
            let setter_calls = Cell::new(0);
            let outcome = restore_sweep_under_lease(
                &dir,
                &store,
                &record,
                || Some(true),
                || {
                    setter_calls.set(setter_calls.get() + 1);
                    Ok(true)
                },
            )
            .expect("clean sweep");
            assert_eq!(outcome.windows, 2);
            assert!(
                !outcome.snap_restored,
                "foreign TRUE drift preserved, no write"
            );
            assert_eq!(setter_calls.get(), 0);
            assert!(!outcome.snap_unresolved && !outcome.keeps_ledger());
            assert!(
                !dir.join(LEDGER_FILE_NAME).exists(),
                "resolved ledger removed"
            );
            assert!(!dir.join(STOP_REQUEST_FILE).exists());
            unregister_all();
            let _ = std::fs::remove_dir_all(&dir);
        }

        /// Hookless delayed readback: the sweep's batch reveal posts
        /// without any waiter or owner pump and still observes a
        /// deferred landing through its bounded recheck fallback,
        /// resolving cleanly instead of stranding the row genuine.
        #[test]
        fn restore_sweep_hookless_delayed_readback_reveals() {
            let dead = owner();
            let revealable = claim(9650, 5250, "0000000000009650", true);
            let record = RecoveryLedger {
                v: LEDGER_SCHEMA_VERSION,
                owner: dead,
                windows: vec![revealable.clone()],
                mouse_snap: None,
            };
            let dir = seed("hookless-delayed", &record);
            let store = LedgerStore::open(&dir).expect("store reopen");
            register(
                9650,
                FakeWindow {
                    pid: 5250,
                    process: target(5250),
                    nonce: Some(revealable.tag.clone()),
                    member_tag: Some("member-tag-1".to_owned()),
                    visible: false,
                    iconic: false,
                    maximized: false,
                    alive: true,
                    post_ok: true,
                    defer: true,
                },
            );
            crate::product_hide::sys::fake::schedule_queued_land_after_visibility_reads(9650, 3);
            let outcome = restore_sweep_under_lease(&dir, &store, &record, || None, || Ok(true))
                .expect("delayed sweep");
            assert!(outcome.verified_visible_holds.is_empty());
            assert!(
                !outcome.has_genuine_unresolved(),
                "delayed landing resolves, never genuine"
            );
            assert!(!outcome.keeps_ledger());
            assert_eq!(with(9650, |w| w.visible), Some(true));
            assert_eq!(
                with(9650, |w| w.nonce.clone()),
                Some(None),
                "nonce removed before the retirement commit"
            );
            assert!(
                !dir.join(LEDGER_FILE_NAME).exists(),
                "ledger removed once resolved"
            );
            unregister_all();
            let _ = std::fs::remove_dir_all(&dir);
        }

        #[test]
        fn restore_sweep_snap_unresolved_keeps_owned_snap_slim_residue() {
            let dead = owner();
            let revealable = claim(9801, 5401, "0000000000009801", false);
            let record = RecoveryLedger {
                v: LEDGER_SCHEMA_VERSION,
                owner: dead,
                windows: vec![revealable.clone()],
                mouse_snap: OWNED_SNAP,
            };
            let dir = seed("snap-unresolved", &record);
            let store = LedgerStore::open(&dir).expect("store reopen");
            register_window(9801, 5401, Some(revealable.tag.clone()), false, true);
            let setter_calls = Cell::new(0);
            let outcome = restore_sweep_under_lease(
                &dir,
                &store,
                &record,
                || None,
                || {
                    setter_calls.set(setter_calls.get() + 1);
                    Ok(true)
                },
            )
            .expect("sweep with unreadable Snap");
            assert!(outcome.snap_unresolved);
            assert!(!outcome.snap_restored);
            assert_eq!(
                setter_calls.get(),
                0,
                "unreadable Snap never reaches the setter"
            );
            assert!(outcome.keeps_ledger(), "owned Snap blocks ledger removal");
            let slim = committed(&store);
            assert!(
                slim.windows.is_empty(),
                "revealed row trimmed from the residue"
            );
            assert_eq!(slim.mouse_snap, OWNED_SNAP, "owned Snap claim retained");
            unregister_all();
            let _ = std::fs::remove_dir_all(&dir);
        }

        #[test]
        fn teardown_expected_hold_keeps_ledger_but_not_watcher() {
            let me = owner();
            let hold = claim(9901, 5501, "0000000000009901", true);
            let revealable = claim(9902, 5502, "0000000000009902", true);
            let record = RecoveryLedger {
                v: LEDGER_SCHEMA_VERSION,
                owner: me.clone(),
                windows: vec![hold.clone(), revealable.clone()],
                mouse_snap: None,
            };
            let dir = seed("teardown-hold", &record);
            let store = LedgerStore::open(&dir).expect("store reopen");
            register_window(9901, 5501, Some(hold.tag.clone()), true, true);
            register_window(9902, 5502, Some(revealable.tag.clone()), false, true);
            let keep_watcher =
                teardown_product_claims(&crate::owner_log::OwnerLog::disabled(), &me, &store);
            assert!(
                !keep_watcher,
                "expected hold alone stops the watcher cleanly"
            );
            let slim = committed(&store);
            assert_eq!(hwnds(&slim), vec![9901], "ledger kept for the pending hold");
            assert_eq!(
                with(9901, |w| w.nonce.clone()),
                Some(Some(hold.tag.clone()))
            );
            assert!(post_modes().iter().all(|(hwnd, _, _)| *hwnd != 9901));
            unregister_all();
            let _ = std::fs::remove_dir_all(&dir);
        }

        #[test]
        fn teardown_genuine_error_keeps_watcher() {
            let me = owner();
            let genuine = claim(9951, 5601, "0000000000009951", true);
            let record = RecoveryLedger {
                v: LEDGER_SCHEMA_VERSION,
                owner: me.clone(),
                windows: vec![genuine.clone()],
                mouse_snap: None,
            };
            let dir = seed("teardown-genuine", &record);
            let store = LedgerStore::open(&dir).expect("store reopen");
            register_window(9951, 5601, Some(genuine.tag.clone()), false, false);
            let keep_watcher =
                teardown_product_claims(&crate::owner_log::OwnerLog::disabled(), &me, &store);
            assert!(keep_watcher, "genuine reveal error keeps the watcher");
            assert_eq!(hwnds(&committed(&store)), vec![9951]);
            assert_eq!(with(9951, |w| w.visible), Some(false));
            unregister_all();
            let _ = std::fs::remove_dir_all(&dir);
        }

        fn successor_owner() -> ProcessIdentity {
            let mut me = owner();
            me.pid = 1000;
            me.process_creation = "successor-creation".to_owned();
            me
        }

        #[test]
        fn startup_adopts_exact_marked_visible_dead_owner_holds() {
            let dead = owner();
            let successor = successor_owner();
            let hold = claim(9861, 5711, "0000000000009861", true);
            let record = RecoveryLedger {
                v: LEDGER_SCHEMA_VERSION,
                owner: dead.clone(),
                windows: vec![hold.clone()],
                mouse_snap: None,
            };
            let dir = seed("startup-adopt-holds", &record);
            let store = LedgerStore::open(&dir).expect("store reopen");
            register_window(9861, 5711, Some(hold.tag.clone()), true, true);
            let outcome = restore_sweep_under_lease(&dir, &store, &record, || None, || Ok(true))
                .expect("startup sweep");
            assert_eq!(outcome.verified_visible_holds, vec![hold.clone()]);
            assert!(!outcome.has_genuine_unresolved());
            assert!(outcome.keeps_ledger());
            assert_eq!(
                committed(&store).owner,
                dead,
                "the sweep alone never re-owns the record"
            );
            let candidate =
                startup_adoption_candidate(&outcome, &dead).expect("holds-only candidate");
            assert_eq!(candidate, Some(dead.clone()));
            adopt_startup_holds(&store, &successor, &dead)
                .expect("exact marked-visible holds adopt at startup");
            let adopted = committed(&store);
            assert_eq!(adopted.owner, successor);
            assert_eq!(adopted.windows, vec![hold.clone()]);
            assert_eq!(
                with(9861, |w| w.nonce.clone()),
                Some(Some(hold.tag.clone())),
                "adoption keeps the exact nonce for the new owner"
            );
            unregister_all();
            let _ = std::fs::remove_dir_all(&dir);
        }

        #[test]
        fn startup_refuses_genuinely_unresolved_dead_owner_residue() {
            let dead = owner();
            let genuine = claim(9862, 5712, "0000000000009862", true);
            let record = RecoveryLedger {
                v: LEDGER_SCHEMA_VERSION,
                owner: dead.clone(),
                windows: vec![genuine.clone()],
                mouse_snap: None,
            };
            let dir = seed("startup-refuses-genuine", &record);
            let store = LedgerStore::open(&dir).expect("store reopen");
            register_window(9862, 5712, Some(genuine.tag.clone()), false, false);
            let outcome = restore_sweep_under_lease(&dir, &store, &record, || None, || Ok(true))
                .expect("startup sweep");
            assert_eq!(outcome.unresolved_windows, vec![genuine.clone()]);
            assert!(outcome.has_genuine_unresolved());
            let refusal =
                startup_adoption_candidate(&outcome, &dead).expect_err("genuine residue refuses");
            assert!(
                refusal.to_string().contains("unresolved"),
                "refusal names the residue: {refusal}"
            );
            let kept = committed(&store);
            assert_eq!(kept.owner, dead, "refused startup preserves the old owner");
            assert_eq!(kept.windows, vec![genuine]);
            unregister_all();
            let _ = std::fs::remove_dir_all(&dir);
        }

        #[test]
        fn startup_adoption_fails_closed_when_hide_lands_late() {
            let dead = owner();
            let successor = successor_owner();
            let hold = claim(9863, 5713, "0000000000009863", true);
            let record = RecoveryLedger {
                v: LEDGER_SCHEMA_VERSION,
                owner: dead.clone(),
                windows: vec![hold.clone()],
                mouse_snap: None,
            };
            let dir = seed("startup-adopt-late-hide", &record);
            let store = LedgerStore::open(&dir).expect("store reopen");
            register_window(9863, 5713, Some(hold.tag.clone()), true, true);
            let outcome = restore_sweep_under_lease(&dir, &store, &record, || None, || Ok(true))
                .expect("startup sweep");
            assert_eq!(
                startup_adoption_candidate(&outcome, &dead).expect("holds-only candidate"),
                Some(dead.clone())
            );
            // The queued hide lands between the sweep and adoption: the claim
            // no longer proves marked-visible, so adoption fails closed and
            // the old record is preserved untouched.
            with_mut(9863, |w| w.visible = false);
            let refusal = adopt_startup_holds(&store, &successor, &dead)
                .expect_err("late hide refuses adoption");
            assert!(
                refusal.to_string().contains("marked-visible"),
                "refusal names the failed proof: {refusal}"
            );
            let kept = committed(&store);
            assert_eq!(kept.owner, dead, "failed adoption preserves the old owner");
            assert_eq!(kept.windows, vec![hold]);
            unregister_all();
            let _ = std::fs::remove_dir_all(&dir);
        }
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
