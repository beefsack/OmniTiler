#![forbid(unsafe_code)]
use super::*;

/// Outcome of one durable re-hide of a known committed claim. The
/// returned claim is the exact original claim (same HWND, process,
/// nonce, and show preimage): `Confirmed`/`Pending` differ only in the
/// durable mark, so the caller's stored record distinguishes a proven
/// hide from an accepted post lacking proof by `claim.hide_uncertain`.
/// `Retired` means definite lifetime end; its ledger note is already
/// removed.
pub enum RehideOutcome {
    /// Proven exact hidden. The returned claim reads cleared in memory
    /// only; the durable bit stays conservatively marked while hidden
    /// until the next natural ledger write flushes it.
    Confirmed(WindowIdentity),
    /// Accepted post lacking proof (poll timeout), or an already-marked
    /// claim still visible (no duplicate post issued). The returned
    /// claim is marked; the durable mark stays.
    Pending(WindowIdentity),
    /// Destroyed/recycled: ledger note retired, no window write ran
    /// for the retirement itself.
    Retired,
}

/// Re-hide a known committed claim without a new admission: an app
/// external reveal without foreground must return to hidden under the
/// exact same claim, never re-admitted into the wrong domain. The
/// uncertain-hide mark is persisted BEFORE the post (the claim already
/// has a ledger row, so this rewrites only its mark), so the quiet
/// re-hide of a confirmed claim never leaves unmarked queued work; a
/// claim whose row is already marked is not posted again. Verifies
/// live process plus exact nonce before and after the posted hide.
/// Signature note for callers: this API now takes the store (for the
/// pre-post mark) and returns [`RehideOutcome`] instead of `bool`;
/// production callers in the quiet-tick sweep migrate with it.
pub fn rehide_known_claim(
    store: &LedgerStore,
    owner: &ProcessIdentity,
    claim: &WindowIdentity,
) -> std::result::Result<RehideOutcome, DynError> {
    rehide_known_claim_traced(store, owner, claim, None)
}

/// Traced rehide for the quiet-tick sweep: when `sink` is armed the posted
/// hide records its API row and the poll wait joins it like every other
/// post (see [`post_visibility_traced`]); the row's `ledger_ms` carries
/// the pre-post mark commit (and any retire/unwind commit) exactly like
/// the hide wrapper. `None` records nothing.
pub(crate) fn rehide_known_claim_traced(
    store: &LedgerStore,
    owner: &ProcessIdentity,
    claim: &WindowIdentity,
    mut sink: Option<&mut VisibilityPostTrace>,
) -> std::result::Result<RehideOutcome, DynError> {
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;
    if claim.kind != WindowClaimKind::Product {
        return Err(err("refuse: not a product claim"));
    }
    let hwnd = claim.hwnd;
    let mut ledger_ms = 0u64;
    let back = match query_recovery(hwnd, owner) {
        Ok(s) => s,
        Err(e) => {
            let msg = e.to_string();
            if msg.starts_with("absent:") || msg.contains("sid/session mismatch") {
                remove_product_note(store, owner, hwnd, &mut ledger_ms)?;
                return Ok(RehideOutcome::Retired);
            }
            return Err(err(format!("uncertain: rehide pre-read {msg}")));
        }
    };
    if back.process != claim.process || back.nonce.as_deref() != Some(claim.tag.as_str()) {
        remove_product_note(store, owner, hwnd, &mut ledger_ms)?;
        return Ok(RehideOutcome::Retired);
    }
    if !back.visible {
        // Exact hidden already: confirmed in memory only (no post, no
        // clear commit; the clear stages lease-locally and the durable
        // bit stays conservative until the next natural commit).
        let mut confirmed = claim.clone();
        confirmed.hide_uncertain = false;
        store.stage_hide_cleared(&confirmed);
        return Ok(RehideOutcome::Confirmed(confirmed));
    }
    if claim.hide_uncertain {
        // A hide is already queued/accepted for this exact claim and
        // it is visible again: cancel any staged clear (re-arm) and
        // never post a duplicate into the possibly-hung target.
        store.cancel_hide_cleared(claim);
        return Ok(RehideOutcome::Pending(claim.clone()));
    }
    let held = match hold_target_verified(back.pid, &back.process) {
        Ok(h) => h,
        Err(e) if e.to_string().starts_with("absent:") => {
            remove_product_note(store, owner, hwnd, &mut ledger_ms)?;
            return Ok(RehideOutcome::Retired);
        }
        Err(e) => return Err(err(format!("uncertain: rehide held {e}"))),
    };
    // Persist the mark before the post: no post runs without a durable
    // marked row. A row already marked in the ledger (stale in-memory
    // claim) reports pending with no duplicate post.
    let marked_claim = match update_hide_uncertain_note(store, owner, hwnd, true, &mut ledger_ms)? {
        Some((row, true)) => {
            store.cancel_hide_cleared(&row);
            return Ok(RehideOutcome::Pending(row));
        }
        Some((row, false)) => row,
        None => return Err(err("refuse: rehide claim missing from ledger")),
    };
    let post_result =
        post_visibility_traced(hwnd, SW_HIDE, false, HIDE_TIMEOUT_MS, sink.as_deref_mut());
    match post_result {
        Ok(()) => {}
        Err(e) if e.to_string().starts_with("absent:") => {
            let _ = remove_product_note(store, owner, hwnd, &mut ledger_ms);
            if let Some(rows) = sink.as_deref_mut() {
                rows.note_ledger(hwnd, ledger_ms);
            }
            return Ok(RehideOutcome::Retired);
        }
        Err(e) if e.to_string().starts_with("error: visibility post failed") => {
            // Definitely rejected: unwind only the preparatory mark,
            // restoring this pre-existing (confirmed) claim's row.
            let unwound = update_hide_uncertain_note(store, owner, hwnd, false, &mut ledger_ms);
            if let Some(rows) = sink.as_deref_mut() {
                rows.note_ledger(hwnd, ledger_ms);
            }
            return match unwound {
                Ok(_) => Err(e),
                Err(ue) => Err(err(format!(
                    "uncertain: rehide post rejected and marker unwind failed: {ue}"
                ))),
            };
        }
        Err(e) if e.to_string().starts_with("uncertain:") => {
            // Accepted post lacking proof: pending with the marked
            // claim, durable mark retained; no synthetic success.
            if let Some(rows) = sink.as_deref_mut() {
                rows.note_ledger(hwnd, ledger_ms);
            }
            return Ok(RehideOutcome::Pending(marked_claim));
        }
        Err(e) => {
            if let Some(rows) = sink.as_deref_mut() {
                rows.note_ledger(hwnd, ledger_ms);
            }
            return Err(e);
        }
    }
    match classify_hide_finish(owner, &marked_claim, &held, back.pid) {
        HideFinish::Confirmed => {
            if let Some(rows) = sink.as_deref_mut() {
                rows.note_ledger(hwnd, ledger_ms);
            }
            // Proven exact hidden: clear only the returned in-memory
            // claim and stage it lease-locally (no standalone clear
            // commit; see the hide wrapper).
            let mut confirmed = marked_claim;
            confirmed.hide_uncertain = false;
            store.stage_hide_cleared(&confirmed);
            Ok(RehideOutcome::Confirmed(confirmed))
        }
        HideFinish::LifetimeEnd => {
            let _ = remove_product_note(store, owner, hwnd, &mut ledger_ms);
            if let Some(rows) = sink.as_deref_mut() {
                rows.note_ledger(hwnd, ledger_ms);
            }
            Ok(RehideOutcome::Retired)
        }
        HideFinish::Ambiguous => {
            // Accepted post, ambiguous finish readback: keep the
            // in-session record as pending with the durable mark.
            if let Some(rows) = sink {
                rows.note_ledger(hwnd, ledger_ms);
            }
            Ok(RehideOutcome::Pending(marked_claim))
        }
    }
}

/// Best-effort orphan cleanup for an admitted-but-uncommitted nonce.
/// Removes the window-lifetime nonce ONLY when the fresh committed ledger
/// proves no same-HWND product claim exists AND the live window still
/// carries the full expected process plus the exact nonce. Any ledger
/// with a same-HWND claim, any unreadable ledger, or any process/nonce
/// mismatch retains the residue. Never fails: the caller's error stands.
pub(crate) fn maybe_cleanup_orphan(
    store: &LedgerStore,
    owner: &ProcessIdentity,
    claim: &WindowIdentity,
) {
    let committed = match store.committed() {
        Ok(Some(record)) => record,
        // Unreadable or absent ledger: retain, never touch the window.
        _ => return,
    };
    if committed.owner != *owner {
        return;
    }
    // Any same-HWND product claim (any tag) blocks removal: a colliding
    // claim retires without foreign writes, never by deleting the nonce.
    if committed
        .windows
        .iter()
        .any(|w| w.hwnd == claim.hwnd && w.kind == WindowClaimKind::Product)
    {
        return;
    }
    let snap = match query_recovery(claim.hwnd, owner) {
        Ok(s) => s,
        // Destroyed/recycled/absent: nonce is gone or not ours.
        Err(_) => return,
    };
    if snap.pid != claim.process.pid
        || snap.process != claim.process
        || snap.nonce.as_deref() != Some(claim.tag.as_str())
    {
        return;
    }
    let _ = remove_nonce_checked(claim.hwnd, &claim.tag, &claim.process, owner);
}

/// Hide an already-managed claim admitted via [`admit_managed_claim`]:
/// the caller holds the full expected process identity plus the exact
/// window-lifetime nonce from that explicit admission, so the fresh
/// pre/post reads are identity-only ([`query_recovery`]) rather than a
/// strict candidate admission. Retained minimized/maximized/captionless
/// members admitted as managed hide here. The fresh show state
/// (iconic, maximized) is captured from the pre-hide read and committed
/// to the ledger BEFORE hiding, so independent restore (watcher,
/// standalone, graceful teardown) returns the durable pre-hide state.
/// Returns the committed claim carrying the durable preimage.
pub fn hide_managed_claim(
    store: &LedgerStore,
    owner: &ProcessIdentity,
    claim: &WindowIdentity,
    dir: &Path,
) -> Result<WindowIdentity> {
    hide_managed_claim_with_mode(store, owner, claim, dir, VisibilityMode::PumpedShowAsync)
}

/// Mode-parameterized hide. Only the visibility post differs.
pub(crate) fn hide_managed_claim_with_mode(
    store: &LedgerStore,
    owner: &ProcessIdentity,
    claim: &WindowIdentity,
    dir: &Path,
    mode: VisibilityMode,
) -> Result<WindowIdentity> {
    hide_managed_claim_with_mode_traced(store, owner, claim, dir, mode, None)
}

/// Traced hide for the world route: the actual visibility post records
/// into `sink` when armed (see [`post_visibility_traced`]). Admission,
/// ledger, and readback behavior are identical; early vetos record
/// nothing.
pub(crate) fn hide_managed_claim_with_mode_traced(
    store: &LedgerStore,
    owner: &ProcessIdentity,
    claim: &WindowIdentity,
    dir: &Path,
    mode: VisibilityMode,
    mut sink: Option<&mut VisibilityPostTrace>,
) -> Result<WindowIdentity> {
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;
    // Shape refusal takes no cleanup, as before.
    check_claim_shape(claim)?;
    let (pre, held) = match pre_hide_checks(owner, claim, dir) {
        Ok(v) => v,
        Err(e) => {
            maybe_cleanup_orphan(store, owner, claim);
            return Err(e);
        }
    };
    let fresh = durable_hide_claim(claim, &pre);
    let mut ledger_ms = 0;
    // Exact-row outcomes ride the same commit-before-post gate: a
    // pending row returns unposted, and a confirmed reused row posts
    // with its retained original show preimage (see `commit_hide_claim`).
    let durable = match commit_hide_claim(store, owner, &fresh, &mut ledger_ms) {
        Ok(HideCommit::Pending(row)) => return Ok(row),
        Ok(HideCommit::Committed(marked)) => marked,
        Err(e) => {
            maybe_cleanup_orphan(store, owner, claim);
            return Err(e);
        }
    };
    let _ = &held;
    // The sink is split so the post borrows it for the poll join while the
    // wrapper keeps the handle to stamp the operation ledger total onto
    // the same row after the finish leg ran (or the absent note removal).
    let post_result = match mode {
        VisibilityMode::PumpedShowAsync => post_visibility_traced(
            claim.hwnd,
            SW_HIDE,
            false,
            HIDE_TIMEOUT_MS,
            sink.as_deref_mut(),
        ),
        VisibilityMode::NonactivatingPos => post_visibility_pos_traced(
            claim.hwnd,
            true,
            false,
            HIDE_TIMEOUT_MS,
            sink.as_deref_mut(),
        ),
    };
    match post_result {
        Ok(()) => {}
        Err(e) if e.to_string().starts_with("absent:") => {
            // Exact lifetime end during the post/poll: retire the note
            // (the durable mark dies with the row), as before.
            let _ = remove_product_note(store, owner, claim.hwnd, &mut ledger_ms);
            if let Some(rows) = sink {
                rows.note_ledger(claim.hwnd, ledger_ms);
            }
            return Err(e);
        }
        Err(e) if e.to_string().starts_with("error: visibility post failed") => {
            // Definitely rejected post: no work was queued, so unwind
            // only the preparatory mark (the note stays, exactly as a
            // failed hide kept its ledger claim before the mark
            // existed). A failed unwind retains the durable mark and
            // reports uncertain instead of a clean refusal.
            let unwound =
                update_hide_uncertain_note(store, owner, claim.hwnd, false, &mut ledger_ms);
            if let Some(rows) = sink {
                rows.note_ledger(claim.hwnd, ledger_ms);
            }
            return match unwound {
                Ok(_) => Err(e),
                Err(ue) => Err(err(format!(
                    "uncertain: hide post rejected and marker unwind failed: {ue}"
                ))),
            };
        }
        Err(e) if e.to_string().starts_with("uncertain:") => {
            // Accepted post lacking proof (poll timeout): the queued
            // work may yet land, so the durable mark stays and the
            // caller gets `Ok` with the marked claim - accepted, never
            // synthetic success. The caller's own readback (the stored
            // claim's mark) distinguishes this from a proven hide; a
            // later exact-hidden observation confirms it.
            if let Some(rows) = sink {
                rows.note_ledger(claim.hwnd, ledger_ms);
            }
            return Ok(durable);
        }
        Err(e) => {
            if let Some(rows) = sink {
                rows.note_ledger(claim.hwnd, ledger_ms);
            }
            return Err(e);
        }
    }
    match classify_hide_finish(owner, claim, &held, pre.pid) {
        HideFinish::Confirmed => {
            if let Some(rows) = sink {
                rows.note_ledger(claim.hwnd, ledger_ms);
            }
            // Proven exact hidden: clear only the returned in-memory
            // claim. No standalone clear commit runs here (switch
            // budget): the clear is staged lease-locally in the store
            // and the durable bit conservatively stays `true` while
            // hidden until the next natural commit through this store
            // flushes it.
            let mut confirmed = durable;
            confirmed.hide_uncertain = false;
            store.stage_hide_cleared(&confirmed);
            Ok(confirmed)
        }
        HideFinish::LifetimeEnd => {
            let _ = remove_product_note(store, owner, claim.hwnd, &mut ledger_ms);
            if let Some(rows) = sink {
                rows.note_ledger(claim.hwnd, ledger_ms);
            }
            Err(err("absent: hide target lifetime ended"))
        }
        HideFinish::Ambiguous => {
            // Accepted post, ambiguous finish readback: return the
            // marked claim so the in-session record is kept; the
            // durable mark stays and the caller's own readback decides
            // the receipt. No synthetic success.
            if let Some(rows) = sink {
                rows.note_ledger(claim.hwnd, ledger_ms);
            }
            Ok(durable)
        }
    }
}

/// Nonactivating hide for remembered-focus pure-view switches.
pub fn hide_managed_claim_nonactivating(
    store: &LedgerStore,
    owner: &ProcessIdentity,
    claim: &WindowIdentity,
    dir: &Path,
) -> Result<WindowIdentity> {
    hide_managed_claim_with_mode(store, owner, claim, dir, VisibilityMode::NonactivatingPos)
}

pub fn reveal_product_claim(
    store: &LedgerStore,
    owner: &ProcessIdentity,
    claim: &WindowIdentity,
) -> std::result::Result<super::ProductTeardown, DynError> {
    reveal_product_claim_to(store, owner, claim, claim.show.minimized)
}

/// Identity-safe reveal with show-state preservation from the durable
/// ledger preimage. The committed [`WindowShowState`] selects the
/// nonactivating show command (`SW_SHOWMINNOACTIVE` for originally
/// minimized, `SW_SHOWNA` otherwise, which preserves native maximized
/// placement), so a retained member returns to its pre-hide state even on
/// independent restore paths that never saw the hide. The `minimized`
/// parameter carries the in-memory hide-time state for preimage-less
/// (v3) claims; a durable minimized preimage always wins. An
/// already-visible window retires its claim without a write, preserving
/// external drift.
pub fn reveal_product_claim_to(
    store: &LedgerStore,
    owner: &ProcessIdentity,
    claim: &WindowIdentity,
    minimized: bool,
) -> std::result::Result<super::ProductTeardown, DynError> {
    reveal_product_claim_to_with_mode(
        store,
        owner,
        claim,
        minimized,
        VisibilityMode::PumpedShowAsync,
    )
}

/// Mode-parameterized reveal sharing all safety with
/// [`reveal_product_claim_to`]. Pumped posts the durable show command;
/// nonactivating posts `SetWindowPos` show, except a minimized restore
/// keeps the pumped `SW_SHOWMINNOACTIVE` post to preserve exact semantics.
pub(crate) fn reveal_product_claim_to_with_mode(
    store: &LedgerStore,
    owner: &ProcessIdentity,
    claim: &WindowIdentity,
    minimized: bool,
    mode: VisibilityMode,
) -> std::result::Result<super::ProductTeardown, DynError> {
    reveal_product_claim_to_with_mode_traced(store, owner, claim, minimized, mode, None)
}

/// Traced reveal for the world route: the actual visibility post records
/// into `sink` when armed (see [`post_visibility_traced`]). A minimized
/// restore keeps the pumped `SW_SHOWMINNOACTIVE` post even in the
/// nonactivating mode, and the record names the API that actually ran.
/// Preparation short-circuits (retired/already-visible) record nothing.
pub(crate) fn reveal_product_claim_to_with_mode_traced(
    store: &LedgerStore,
    owner: &ProcessIdentity,
    claim: &WindowIdentity,
    minimized: bool,
    mode: VisibilityMode,
    mut sink: Option<&mut VisibilityPostTrace>,
) -> std::result::Result<super::ProductTeardown, DynError> {
    use super::ProductTeardown;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWMINNOACTIVE;
    let mut ledger_ms = 0;
    let ready = prepare_reveal(store, owner, claim, minimized, &mut ledger_ms)?;
    let prep = match ready {
        RevealReady::Done(teardown) => return Ok(teardown),
        RevealReady::Post(prep) => prep,
    };
    let post_result = match mode {
        VisibilityMode::PumpedShowAsync => post_visibility_traced(
            claim.hwnd,
            prep.show_cmd,
            true,
            REVEAL_TIMEOUT_MS,
            sink.as_deref_mut(),
        ),
        VisibilityMode::NonactivatingPos if prep.show_cmd == SW_SHOWMINNOACTIVE => {
            post_visibility_traced(
                claim.hwnd,
                prep.show_cmd,
                true,
                REVEAL_TIMEOUT_MS,
                sink.as_deref_mut(),
            )
        }
        VisibilityMode::NonactivatingPos => post_visibility_pos_traced(
            claim.hwnd,
            false,
            true,
            REVEAL_TIMEOUT_MS,
            sink.as_deref_mut(),
        ),
    };
    match post_result {
        Ok(()) => {}
        Err(e) if e.to_string().starts_with("absent:") => {
            // Capture the removal verdict, stamp its ledger time onto the
            // post row, then propagate: a failed removal must not skip
            // the stamp (the ledger touch already ran).
            let removed = remove_product_note(store, owner, claim.hwnd, &mut ledger_ms);
            if let Some(rows) = sink {
                rows.note_ledger(claim.hwnd, ledger_ms);
            }
            removed?;
            return Ok(ProductTeardown::Retired);
        }
        Err(e) => {
            if let Some(rows) = sink {
                rows.note_ledger(claim.hwnd, ledger_ms);
            }
            return Err(e);
        }
    }
    let finished = finish_reveal_guarded(
        store,
        owner,
        claim,
        Some((&prep.held, prep.pid)),
        &mut ledger_ms,
    );
    if let Some(rows) = sink {
        rows.note_ledger(claim.hwnd, ledger_ms);
    }
    finished
}

/// Nonactivating reveal for remembered-focus pure-view switches.
pub fn reveal_product_claim_to_nonactivating(
    store: &LedgerStore,
    owner: &ProcessIdentity,
    claim: &WindowIdentity,
    minimized: bool,
) -> std::result::Result<super::ProductTeardown, DynError> {
    reveal_product_claim_to_with_mode(
        store,
        owner,
        claim,
        minimized,
        VisibilityMode::NonactivatingPos,
    )
}

/// Traced nonactivating reveal for the world route (see
/// [`reveal_product_claim_to_with_mode_traced`]).
pub(crate) fn reveal_product_claim_to_nonactivating_traced(
    store: &LedgerStore,
    owner: &ProcessIdentity,
    claim: &WindowIdentity,
    minimized: bool,
    sink: Option<&mut VisibilityPostTrace>,
) -> std::result::Result<super::ProductTeardown, DynError> {
    reveal_product_claim_to_with_mode_traced(
        store,
        owner,
        claim,
        minimized,
        VisibilityMode::NonactivatingPos,
        sink,
    )
}

/// Remove one HWND note from the recovery ledger under the owner lease.
/// Shared by reveal preparation/finish and batch absent recovery. Times
/// only the store commit into `ledger_ms`.
pub(crate) fn remove_product_note(
    store: &LedgerStore,
    owner: &ProcessIdentity,
    hwnd: u64,
    ledger_ms: &mut u64,
) -> Result<()> {
    // Once-read edit. A missing ledger or an
    // absent row declines the edit: no publish runs, where the former
    // sequence committed the unchanged windows vector anyway.
    let t0 = std::time::Instant::now();
    let result = store
        .edit_committed(owner, |existing| {
            if !existing.windows.iter().any(|w| w.hwnd == hwnd) {
                return None;
            }
            Some(crate::model::RecoveryLedger {
                v: crate::model::LEDGER_SCHEMA_VERSION,
                owner: existing.owner.clone(),
                windows: existing
                    .windows
                    .iter()
                    .filter(|w| w.hwnd != hwnd)
                    .cloned()
                    .collect(),
                mouse_snap: existing.mouse_snap,
            })
        })
        .map_err(store_err);
    *ledger_ms =
        ledger_ms.saturating_add(t0.elapsed().as_millis().min(u128::from(u64::MAX)) as u64);
    result.map(|_| ())
}

/// Rewrite one ledger row's uncertain-hide mark under the owner lease:
/// the pre-post mark (`true`, before any native hide post can queue
/// work) and the definitely-rejected-post unwind (`false`, error path
/// only). Proven-hidden clearing never uses this: it clears only the
/// returned in-memory claim, with no standalone clear commit, and the
/// durable bit flushes on the next natural ledger write. Returns the
/// row after the update plus whether it already carried `value` (no
/// commit ran then), or `None` when the ledger or the row is absent.
/// Times only the store commit into `ledger_ms`.
fn update_hide_uncertain_note(
    store: &LedgerStore,
    owner: &ProcessIdentity,
    hwnd: u64,
    value: bool,
    ledger_ms: &mut u64,
) -> Result<Option<(WindowIdentity, bool)>> {
    // Once-read edit: decision and publish share
    // the single parse; an already-carried value declines the edit and
    // reports `already == true` with no commit, as before.
    let mut outcome: Option<(WindowIdentity, bool)> = None;
    let mut published = false;
    let t0 = std::time::Instant::now();
    let applied = store
        .edit_committed(owner, |existing| {
            let row = existing.windows.iter().find(|w| w.hwnd == hwnd)?;
            let mut updated = row.clone();
            updated.hide_uncertain = value;
            if row.hide_uncertain == value {
                outcome = Some((updated, true));
                return None;
            }
            outcome = Some((updated.clone(), false));
            published = true;
            Some(crate::model::RecoveryLedger {
                v: crate::model::LEDGER_SCHEMA_VERSION,
                owner: existing.owner.clone(),
                windows: existing
                    .windows
                    .iter()
                    .map(|w| {
                        if w.hwnd == hwnd {
                            updated.clone()
                        } else {
                            w.clone()
                        }
                    })
                    .collect(),
                mouse_snap: existing.mouse_snap,
            })
        })
        .map_err(store_err)?;
    if published && applied.is_some() {
        *ledger_ms =
            ledger_ms.saturating_add(t0.elapsed().as_millis().min(u128::from(u64::MAX)) as u64);
    }
    Ok(outcome)
}

/// Observation of one claimed uncertain hide against fresh live state:
/// verifies the full process identity plus the exact window-lifetime
/// nonce, then classifies without any visibility post of its own.
pub enum UncertainHideObservation {
    /// Exact identity still visible: the queued hide has not landed
    /// (or not observably). No mutation; the durable mark stays. Also
    /// returned for an already-unmarked claim after exact lifetime
    /// verification, regardless of visibility: live and unchanged, with
    /// no staged-clear cancel or re-stage, so callers may poll such a
    /// claim for lifetime-end retirement only.
    Pending,
    /// Exact identity proven hidden: the returned claim reads cleared
    /// (`hide_uncertain: false`) in memory only. No ledger write runs:
    /// the durable bit stays conservatively `true` while hidden until
    /// the next natural ledger write flushes it (identical recovery
    /// while hidden), so this adds no standalone clear commit to the
    /// switch budget.
    Confirmed(WindowIdentity),
    /// Definite lifetime end (destroyed, sid/session mismatch, or
    /// process/nonce mismatch: recycled): the ledger note is retired,
    /// exactly like the reveal-preparation retirements. No window write.
    Retired,
}

/// Non-mutating exact proof that a marked claim is still visible:
/// product kind, marked claim, live full-process plus exact-nonce
/// readback, and visible. Every other outcome (unmarked, absent,
/// recycled, ambiguous read) is `false`. Callers (observation,
/// startup sweeps) can rely on `true` without retiring anything: this
/// predicate never touches the window or the ledger.
#[must_use]
pub fn marked_visible(owner: &ProcessIdentity, claim: &WindowIdentity) -> bool {
    use crate::model::WindowClaimKind;
    if claim.kind != WindowClaimKind::Product || !claim.hide_uncertain {
        return false;
    }
    match query_recovery(claim.hwnd, owner) {
        Ok(snap) => {
            snap.process == claim.process
                && snap.nonce.as_deref() == Some(claim.tag.as_str())
                && snap.visible
        }
        Err(_) => false,
    }
}

/// Observe one uncertain hide (`store`/`owner`/`claim` as in the hide
/// primitives) without posting: exact-identity hidden confirms (see
/// [`UncertainHideObservation::Confirmed`]), exact-identity visible
/// stays pending, definite lifetime end retires the note, and every
/// ambiguous readback returns `Err` with the mark retained and no
/// mutation (the only ledger touch is the retire-note removal on
/// definite lifetime end). An already-unmarked input whose exact
/// lifetime verifies returns `Pending` unchanged regardless of
/// visibility (retirement above still applies). Never re-reads the
/// store to recover an in-session result: the returned claim is this
/// observation's own.
pub fn observe_uncertain_hide(
    store: &LedgerStore,
    owner: &ProcessIdentity,
    claim: &WindowIdentity,
) -> Result<UncertainHideObservation> {
    use crate::model::WindowClaimKind;
    if claim.kind != WindowClaimKind::Product {
        return Err(err("refuse: not a product claim"));
    }
    let hwnd = claim.hwnd;
    let mut ledger_ms = 0;
    if !live_hwnd(hwnd) {
        remove_product_note(store, owner, hwnd, &mut ledger_ms)?;
        return Ok(UncertainHideObservation::Retired);
    }
    let snap = match query_recovery(hwnd, owner) {
        Ok(s) => s,
        Err(e) => {
            let msg = e.to_string();
            if msg.starts_with("absent:") || msg.contains("sid/session mismatch") {
                remove_product_note(store, owner, hwnd, &mut ledger_ms)?;
                return Ok(UncertainHideObservation::Retired);
            }
            return Err(err(format!("uncertain: observe hide pre-read {msg}")));
        }
    };
    if snap.process != claim.process || snap.nonce.as_deref() != Some(claim.tag.as_str()) {
        remove_product_note(store, owner, hwnd, &mut ledger_ms)?;
        return Ok(UncertainHideObservation::Retired);
    }
    if !claim.hide_uncertain {
        // Already cleared in memory (e.g. a failed-recovery residue the
        // caller keeps unmarked): exact lifetime is proven live, so
        // classify as unchanged without cancelling or re-staging any
        // staged clear - retirement above is the only outcome left.
        return Ok(UncertainHideObservation::Pending);
    }
    if snap.visible {
        // Visible again: any staged clear for this claim is re-armed.
        store.cancel_hide_cleared(claim);
        return Ok(UncertainHideObservation::Pending);
    }
    let mut confirmed = claim.clone();
    confirmed.hide_uncertain = false;
    store.stage_hide_cleared(&confirmed);
    Ok(UncertainHideObservation::Confirmed(confirmed))
}

/// Hookless batch reveal of every committed product claim, in ledger
/// order. This is the teardown/restore entry: it posts
/// `ShowWindowAsync` without pumping owner messages and settles all
/// windows under one shared deadline (see the batch module), retiring
/// proved rows in one ledger commit. The returned genuine list holds
/// only genuine unresolved claims (reveal errors); a verified-visible
/// pending hold reports typed `ProductTeardown::Uncertain` with no
/// genuine entry, exactly as the former per-window loop classified
/// `Ok(Uncertain)` versus `Err`.
pub fn reveal_all_product(
    store: &LedgerStore,
    owner: &ProcessIdentity,
) -> (Vec<super::ProductTeardown>, Vec<WindowIdentity>) {
    let claims: Vec<WindowIdentity> = store
        .committed()
        .ok()
        .flatten()
        .map(|r| {
            r.windows
                .into_iter()
                .filter(|w| w.kind == WindowClaimKind::Product)
                .collect()
        })
        .unwrap_or_default();
    if claims.is_empty() {
        return (Vec::new(), Vec::new());
    }
    let requests: Vec<super::BatchRevealRequest> = claims
        .iter()
        .map(|claim| super::BatchRevealRequest {
            claim: claim.clone(),
            minimized: claim.show.minimized,
        })
        .collect();
    let outcomes = super::reveal_claims_batch(
        store,
        owner,
        &requests,
        super::BatchRevealContext::default(),
    );
    let mut teardowns = Vec::with_capacity(outcomes.len());
    let mut genuine = Vec::new();
    for outcome in outcomes {
        if outcome.is_genuine_unresolved() {
            genuine.push(outcome.claim().clone());
        }
        teardowns.push(outcome.into_teardown());
    }
    (teardowns, genuine)
}
