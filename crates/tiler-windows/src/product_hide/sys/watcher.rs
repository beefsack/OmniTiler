#![forbid(unsafe_code)]
use super::*;

// Test-only count of `verify_watcher_ready` calls that took the
// offline fake branch, so batch tests can prove the watcher is
// checked once per phase rather than once per window. Production
// never reads this.
#[cfg(test)]
thread_local! {
    static VERIFY_CALLS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Reset the test-only watcher-verify call counter.
#[cfg(test)]
pub(crate) fn reset_verify_calls() {
    VERIFY_CALLS.with(|calls| calls.set(0));
}

/// Read the test-only watcher-verify call counter.
#[cfg(test)]
#[must_use]
pub(crate) fn verify_calls() -> u64 {
    VERIFY_CALLS.with(|calls| calls.get())
}

pub fn watcher_ready_path(dir: &Path, owner_creation: &str) -> PathBuf {
    dir.join(watcher_ready_filename(owner_creation))
}

/// Start the same-executable watcher bound to the exact owner and wait
/// until its live identity verifies. Call before the first product hide.
pub fn spawn_watcher(owner: &ProcessIdentity, dir: &Path) -> Result<std::process::Child> {
    match HeldProcess::open(owner.pid) {
        Ok(_) => {}
        Err(e) => return Err(err(format!("refuse: owner absent at watcher spawn {e}"))),
    }
    let exe_path = crate::native::current_exe_path().map_err(|e| err(format!("error: exe {e}")))?;
    let mut child = std::process::Command::new(&exe_path)
        .arg("watch-owner")
        .arg("--pid")
        .arg(owner.pid.to_string())
        .arg("--creation")
        .arg(owner.process_creation.clone())
        .spawn()
        .map_err(|e| err(format!("error: watcher spawn {e}")))?;
    let start = Instant::now();
    loop {
        match verify_watcher_ready(dir, owner) {
            Ok(()) => break,
            Err(e) if e.to_string().starts_with("refuse:") => {}
            Err(e) => {
                let _ = child.kill();
                return Err(e);
            }
        }
        if let Ok(Some(status)) = child
            .try_wait()
            .map_err(|e| err(format!("error: watcher wait {e}")))
        {
            return Err(err(format!("error: watcher exited early {status}")));
        }
        if start.elapsed() > Duration::from_millis(WATCHER_READY_TIMEOUT_MS) {
            let _ = child.kill();
            return Err(err("error: watcher readiness timeout"));
        }
        std::thread::sleep(Duration::from_millis(WATCHER_POLL_MS));
    }
    Ok(child)
}

/// Verify the live watcher: marker parses, owner creation matches, the
/// watcher pid is alive with the recorded creation, same exe/SID/session,
/// and medium integrity. Stale text alone never passes.
pub fn verify_watcher_ready(dir: &Path, owner: &ProcessIdentity) -> Result<()> {
    // Offline batch tests script their own native windows: the crash-watcher
    // readiness gate is not under test there, so an active fake backend
    // passes it without touching the filesystem or processes. Production
    // (and every existing test, which never activates the fake) is unchanged.
    #[cfg(test)]
    if super::fake::any_registered() {
        VERIFY_CALLS.with(|calls| calls.set(calls.get() + 1));
        return Ok(());
    }
    let not_ready = || err("refuse: recovery watcher not ready");
    let text = match std::fs::read_to_string(watcher_ready_path(dir, &owner.process_creation)) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(not_ready()),
        Err(e) => return Err(err(format!("error: watcher ready read: {e}"))),
    };
    let Some((creation, watcher_pid, watcher_creation)) = parse_watcher_ready(&text) else {
        return Err(not_ready());
    };
    if creation != owner.process_creation || watcher_pid == owner.pid {
        return Err(not_ready());
    }
    let held = match HeldProcess::open(watcher_pid) {
        Ok(h) => h,
        Err(_) => return Err(not_ready()),
    };
    let live = match held.identity() {
        Ok(l) => l,
        Err(_) => return Err(not_ready()),
    };
    if live.process_creation != watcher_creation || !held.is_alive() {
        return Err(not_ready());
    }
    if !exe_paths_equal(&live.exe_path, &owner.exe_path)
        || live.user_sid != owner.user_sid
        || live.session_id != owner.session_id
    {
        return Err(not_ready());
    }
    match held.integrity() {
        Ok(rid) if is_medium_rid(rid) => Ok(()),
        Ok(_) => Err(not_ready()),
        Err(_) => Err(not_ready()),
    }
}

/// Remove the ready marker only while its exact branded contents are
/// still the expected ones (owner creation, watcher pid, watcher
/// creation). A successor watcher's marker under the same file name
/// never matches and is left untouched; a missing marker is fine.
fn remove_exact_watcher_ready(dir: &Path, owner_creation: &str, expected_contents: &str) {
    let path = watcher_ready_path(dir, owner_creation);
    match std::fs::read_to_string(&path) {
        Ok(text) if text == expected_contents => {
            let _ = std::fs::remove_file(&path);
        }
        _ => {}
    }
}

/// Owner-side ready-marker removal: the marker goes only while it still
/// parses to this exact owner creation and the stopped child's pid, so
/// a successor watcher's marker is never removed by the old owner.
fn remove_watcher_ready_for_pid(dir: &Path, owner_creation: &str, watcher_pid: u32) {
    let path = watcher_ready_path(dir, owner_creation);
    let Ok(text) = std::fs::read_to_string(&path) else {
        return;
    };
    if let Some((creation, pid, _)) = parse_watcher_ready(&text)
        && creation == owner_creation
        && pid == watcher_pid
    {
        let _ = std::fs::remove_file(&path);
    }
}

/// Run one watcher body, then always remove this watcher's exact ready
/// marker (success, refusal, and error alike) without touching a
/// successor marker that replaced the file meanwhile.
fn with_watcher_ready_cleanup<T>(
    dir: &Path,
    owner_creation: &str,
    expected_contents: &str,
    body: impl FnOnce() -> Result<T>,
) -> Result<T> {
    let result = body();
    remove_exact_watcher_ready(dir, owner_creation, expected_contents);
    result
}

pub fn stop_watcher(child: &mut std::process::Child, dir: &Path, owner_creation: &str) {
    let _ = child.kill();
    // Block on the child's borrowed process handle instead of polling
    // `try_wait`. The signaled state is persistent, so a watcher that
    // already exited by the time we wait (or exited on its own) returns
    // at once rather than missing the wakeup.
    let _ = crate::ffi::wait_for_child_exit(child, 2000);
    // Reap without blocking: `Some` after a signaled wait, `None`
    // (still running) when the 2s wait timed out, as before.
    let _ = child.try_wait();
    remove_watcher_ready_for_pid(dir, owner_creation, child.id());
}

fn peek_ledger(dir: &Path) -> Result<Option<crate::model::RecoveryLedger>> {
    match std::fs::read(dir.join(LEDGER_FILE_NAME)) {
        Ok(bytes) => {
            let text = std::str::from_utf8(&bytes).map_err(|_| err("refuse: corrupt ledger"))?;
            crate::model::parse_ledger(text)
                .map(Some)
                .map_err(|_| err("refuse: corrupt ledger"))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(err(format!("error: ledger read: {e}"))),
    }
}

/// Retry the lease until obtained or the ledger is verifiably gone or
/// replaced, then restore under that same lease. Contention never reports
/// handled success: exhaustion preserves the failure for the next reclaim.
/// One full restore pass is the whole job: a typed outcome holding only
/// verified-visible pending claims is a clean exit (the slim ledger stays
/// for a later restore or adoption; the watcher never waits on a live
/// window), while genuine unresolved rows or Snap surface as `Err`. The
/// exact ready-marker removal lives in the caller, so it runs on every
/// exit from here, errors included.
fn watcher_restore(expected: &ProcessIdentity) -> Result<String> {
    let dir =
        crate::native::ledger_directory().map_err(|e| err(format!("error: ledger dir: {e}")))?;
    let start = Instant::now();
    loop {
        match LedgerStore::open(&dir) {
            Ok(store) => match crate::lifecycle::sys::restore_under_lease(&store, Some(expected)) {
                Ok(outcome) if !outcome.has_genuine_unresolved() => {
                    if outcome.keeps_ledger() {
                        // Holds-only residue is a clean watcher exit, but the
                        // slim ledger stays: report the retained pending
                        // claims truthfully, not a completed restore.
                        return Ok(serde_json::json!({
                            "watched": true, "outcome": "retained", "windows": outcome.windows,
                            "pending": outcome.verified_visible_holds.len(),
                        })
                        .to_string());
                    }
                    return Ok(serde_json::json!({
                        "watched": true, "outcome": "restored", "windows": outcome.windows,
                    })
                    .to_string());
                }
                Ok(outcome) => {
                    return Err(err(format!(
                        "uncertain: watcher restore incomplete unresolved_windows={} mouse_snap_unresolved={}",
                        outcome.unresolved_windows.len(),
                        outcome.snap_unresolved,
                    )));
                }
                Err(e) if e.to_string() == "refuse: owner-replaced" => {
                    return Ok(serde_json::json!({
                        "watched": false, "outcome": "owner-replaced",
                    })
                    .to_string());
                }
                Err(e) => return Err(e),
            },
            Err(crate::storage::StorageError::LockContended) => match peek_ledger(&dir)? {
                None => {
                    return Ok(
                        serde_json::json!({"watched": true, "outcome": "no-ledger"}).to_string()
                    );
                }
                Some(record) if !watcher_may_restore(expected, &record.owner) => {
                    return Ok(serde_json::json!({
                        "watched": false, "outcome": "owner-replaced",
                    })
                    .to_string());
                }
                Some(_) => {
                    if start.elapsed() > Duration::from_millis(STORE_ACQUIRE_TIMEOUT_MS) {
                        return Err(err("error: watcher store contended"));
                    }
                    std::thread::sleep(Duration::from_millis(WATCHER_POLL_MS));
                }
            },
            Err(e) => return Err(store_err(e)),
        }
    }
}

/// Watcher entry: `omnitiler watch-owner --pid PID --creation HEX`.
/// Binds the exact owner, publishes readiness, waits on the held owner
/// handle, then restores. Never touches a replacement owner's ledger.
pub fn cmd_watch_owner(pid: u32, creation: &str) -> Result<String> {
    if pid == 0 || creation.is_empty() {
        return Err(err("usage: watch-owner --pid PID --creation HEX"));
    }
    let dir =
        crate::native::ledger_directory().map_err(|e| err(format!("error: ledger dir: {e}")))?;
    let me = crate::native::current_identity().map_err(|e| err(format!("error: exe {e}")))?;
    // One query handle reads the full live identity and then pins the PID
    // across the privileged open; never construct the expected identity from
    // the caller's creation argument alone.
    let (held_opt, captured) = match HeldProcess::open(pid) {
        Ok(held) => match held.identity() {
            Ok(live) if live.process_creation == creation => {
                match crate::native::open_own_lifecycle(&held, creation, false) {
                    Ok(own) => (Some(own), Some(live)),
                    Err(IdentityError::Absent | IdentityError::CreationMismatch) => (None, None),
                    Err(IdentityError::NotOwn(_)) => {
                        return Err(err("refuse: owner identity mismatch"));
                    }
                    Err(e) => return Err(err(format!("error: owner bind {e}"))),
                }
            }
            Ok(_) => (None, None),
            Err(IdentityError::Absent) => (None, None),
            Err(e) => return Err(err(format!("error: owner bind {e}"))),
        },
        Err(IdentityError::Absent) => (None, None),
        Err(e) => return Err(err(format!("error: owner bind {e}"))),
    };
    let ready_contents = render_watcher_ready(creation, me.pid, &me.process_creation);
    std::fs::write(watcher_ready_path(&dir, creation), &ready_contents)
        .map_err(|e| err(format!("error: watcher ready write: {e}")))?;
    // Every exit past the ready write (restored, owner-replaced, error)
    // removes this watcher's exact marker; a successor marker written
    // under the same file name meanwhile is left untouched.
    with_watcher_ready_cleanup(&dir, creation, &ready_contents, || {
        if let Some(held) = held_opt {
            held.wait(u32::MAX);
        }
        let expected = match captured {
            Some(full) => full,
            None => match peek_ledger(&dir)? {
                Some(record)
                    if record.owner.pid == pid && record.owner.process_creation == creation =>
                {
                    record.owner
                }
                _ => {
                    return Ok(serde_json::json!({
                        "watched": false, "outcome": "owner-replaced",
                    })
                    .to_string());
                }
            },
        };
        watcher_restore(&expected)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "omnitiler-watcher-ready-{tag}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    #[test]
    fn watcher_ready_cleanup_on_error_removes_own_marker() {
        let dir = temp_dir("own-on-error");
        let path = watcher_ready_path(&dir, "owner-hex");
        let contents = render_watcher_ready("owner-hex", 4242, "watcher-hex");
        std::fs::write(&path, &contents).expect("ready seed");
        let result: Result<String> =
            with_watcher_ready_cleanup(&dir, "owner-hex", &contents, || {
                Err(err("error: restore failed"))
            });
        assert!(result.is_err(), "the body error still propagates");
        assert!(!path.exists(), "own ready marker removed even on Err");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn watcher_ready_cleanup_preserves_successor_marker() {
        let dir = temp_dir("successor");
        let path = watcher_ready_path(&dir, "owner-hex");
        let contents = render_watcher_ready("owner-hex", 4242, "watcher-hex");
        let successor = render_watcher_ready("owner-hex", 5555, "successor-hex");
        std::fs::write(&path, &contents).expect("ready seed");
        let body_path = path.clone();
        let result: Result<String> =
            with_watcher_ready_cleanup(&dir, "owner-hex", &contents, || {
                std::fs::write(&body_path, &successor).expect("successor seed");
                Ok("{}".to_owned())
            });
        assert!(result.is_ok());
        assert_eq!(
            std::fs::read_to_string(&path).expect("successor marker"),
            successor,
            "successor marker untouched by the old watcher cleanup"
        );
        // Owner-side exact-pid removal follows the same branding: the old
        // owner's stopped-child pid leaves the successor marker, the
        // successor pid removes only its own.
        remove_watcher_ready_for_pid(&dir, "owner-hex", 4242);
        assert_eq!(
            std::fs::read_to_string(&path).expect("successor marker"),
            successor
        );
        remove_watcher_ready_for_pid(&dir, "owner-hex", 5555);
        assert!(!path.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
