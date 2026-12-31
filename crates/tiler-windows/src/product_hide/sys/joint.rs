#![forbid(unsafe_code)]
use super::*;

/// ---- Joint hide/reveal primitives (select/send/rollback) ---- ///
/// Shared prepare/post/finish behind the single-window
/// [`hide_managed_claim`] / [`reveal_product_claim_to`] below, so paths
/// cannot diverge in safety: identical commit-before-hide, identical
/// identity/nonce/ledger ownership, identical failure recovery. Single
/// paths keep the per-window pumped bound.
///
/// A prepared hide owns its target through the returned
/// [`HeldProcess`] guard: the caller keeps every guard alive until its
/// finish ran, exactly like the single path keeps `held` across its post.
///
/// Shape refusal for one product claim: kind plus tag format. Shape
/// refusals never trigger orphan cleanup and never touch the ledger.
pub(crate) fn check_claim_shape(claim: &WindowIdentity) -> Result<()> {
    use crate::model::WindowClaimKind;
    if claim.kind != WindowClaimKind::Product {
        return Err(err("refuse: not a product claim"));
    }
    if !valid_claim_tag(&claim.tag) {
        return Err(err("refuse: bad product tag"));
    }
    Ok(())
}

/// Watcher, identity-only pre-read, target hold, and durable preimage for
/// one managed hide, without any ledger or visibility effect. The caller
/// validates shape first ([`check_claim_shape`]: shape refusals take no
/// cleanup) and commits ([`commit_hide_claim`]) before posting.
pub(crate) fn pre_hide_checks(
    owner: &ProcessIdentity,
    claim: &WindowIdentity,
    dir: &Path,
) -> Result<(ProductSnapshot, HeldProcess)> {
    verify_watcher_ready(dir, owner)?;
    prepare_hide(owner, claim)
}

/// Watcher-free hide preparation: shape, identity-only pre-read, and
/// target hold, with no ledger or visibility effect. The batch path
/// verifies the watcher once for the whole phase and then prepares
/// each window through here; the single path keeps its per-window
/// watcher check in [`pre_hide_checks`]. The caller commits
/// ([`commit_hide_claim`] or the batch bulk commit) before posting.
pub(crate) fn prepare_hide(
    owner: &ProcessIdentity,
    claim: &WindowIdentity,
) -> Result<(ProductSnapshot, HeldProcess)> {
    let _cost_span =
        crate::tiling_sys::trace::cost_span(crate::tiling_sys::trace::CostBucket::HidePrepare);
    check_claim_shape(claim)?;
    let pre = query_recovery(claim.hwnd, owner)?;
    if pre.pid != claim.process.pid
        || pre.process != claim.process
        || pre.nonce.as_deref() != Some(claim.tag.as_str())
        || !pre.visible
    {
        return Err(err("refuse: hide pre-readback mismatch"));
    }
    let held = {
        let _cost_span =
            crate::tiling_sys::trace::cost_span(crate::tiling_sys::trace::CostBucket::HideProcess);
        hold_target_verified(pre.pid, &pre.process)?
    };
    Ok((pre, held))
}

/// Durable ledger preimage for one managed hide: the fresh iconic/maximized
/// show state captured from the pre-hide read, so independent restore
/// returns the pre-hide state even on paths that never saw the hide.
#[must_use]
pub(crate) fn durable_hide_claim(claim: &WindowIdentity, pre: &ProductSnapshot) -> WindowIdentity {
    // Intent-first mark: the claim committed before the post carries
    // `hide_uncertain: true`, so a crash during the post/poll keeps the
    // possibly-landing hide recoverable. Proven hidden clears only the
    // returned in-memory claim (see the hide wrapper); the durable bit
    // stays conservatively `true` while hidden until the next natural
    // ledger write flushes it.
    WindowIdentity {
        hide_uncertain: true,
        show: WindowShowState {
            minimized: pre.iconic,
            maximized: pre.maximized,
        },
        ..claim.clone()
    }
}

/// Outcome of committing the durable hide claim before its post: the
/// marked claim to post, or the already-marked exact ledger row that
/// must not be posted again.
pub(crate) enum HideCommit {
    /// Fresh append, or an exact existing row re-armed: the claim to
    /// post carries `hide_uncertain: true` durably before any post.
    Committed(WindowIdentity),
    /// An exact `(hwnd, process, tag, Product)` row already reads
    /// marked pending through this store (durable mark, no staged
    /// clear): the caller returns it without posting again.
    Pending(WindowIdentity),
}

/// Commit-before-hide: append the durable claim to the recovery ledger,
/// or upsert an exact existing row. No visibility effect. The claim is
/// owned from here even when the later post/readback reports uncertain.
/// Times only the store commit into `ledger_ms`.
///
/// A same-HWND row that is not the exact `(hwnd, process, tag,
/// Product)` claim is a collision and refuses with no write. An exact
/// row reading confirmed (including a lease-staged clear over the
/// conservative durable mark) is re-armed in place: only the mark is
/// rewritten, so exactly one row survives and the row's original show
/// preimage is retained rather than the fresh pre-hide read an
/// externally revealed window now presents. An exact row still reading
/// pending returns [`HideCommit::Pending`] and commits nothing.
pub(crate) fn commit_hide_claim(
    store: &LedgerStore,
    owner: &ProcessIdentity,
    durable: &WindowIdentity,
    ledger_ms: &mut u64,
) -> Result<HideCommit> {
    // Once-read edit: the decision and the publish share the single
    // parse inside `edit_committed` (owner gate and staged-clear
    // overlay identical to the former read-then-commit sequence,
    // which re-parsed on every nested commit).
    let mut decision: Option<std::result::Result<HideCommit, &'static str>> = None;
    let t0 = std::time::Instant::now();
    let applied = store
        .edit_committed(owner, |existing| {
            if let Some(row) = existing.windows.iter().find(|w| w.hwnd == durable.hwnd) {
                let exact = row.kind == WindowClaimKind::Product
                    && row.process == durable.process
                    && row.tag == durable.tag;
                if !exact {
                    decision = Some(Err("refuse: hide claim collides with existing ledger row"));
                    return None;
                }
                if row.hide_uncertain {
                    decision = Some(Ok(HideCommit::Pending(row.clone())));
                    return None;
                }
                let mut rearmed = row.clone();
                rearmed.hide_uncertain = true;
                decision = Some(Ok(HideCommit::Committed(rearmed.clone())));
                return Some(crate::model::RecoveryLedger {
                    v: crate::model::LEDGER_SCHEMA_VERSION,
                    owner: existing.owner.clone(),
                    windows: existing
                        .windows
                        .iter()
                        .map(|w| {
                            if w.hwnd == durable.hwnd {
                                rearmed.clone()
                            } else {
                                w.clone()
                            }
                        })
                        .collect(),
                    mouse_snap: existing.mouse_snap,
                });
            }
            decision = Some(Ok(HideCommit::Committed(durable.clone())));
            let mut windows = existing.windows.clone();
            windows.push(durable.clone());
            Some(crate::model::RecoveryLedger {
                v: crate::model::LEDGER_SCHEMA_VERSION,
                owner: existing.owner.clone(),
                windows,
                mouse_snap: existing.mouse_snap,
            })
        })
        .map_err(store_err)?;
    let _ = applied;
    match decision {
        Some(Ok(HideCommit::Committed(marked))) => {
            *ledger_ms =
                ledger_ms.saturating_add(t0.elapsed().as_millis().min(u128::from(u64::MAX)) as u64);
            Ok(HideCommit::Committed(marked))
        }
        Some(Ok(HideCommit::Pending(row))) => Ok(HideCommit::Pending(row)),
        Some(Err(msg)) => Err(err(msg)),
        // The closure never ran: the ledger is missing under the lease.
        None => Err(err("refuse: ledger missing under owner lease")),
    }
}

/// Nonactivating show command for one reveal, from the durable ledger
/// preimage: originally minimized restores minimized (`SW_SHOWMINNOACTIVE`),
/// otherwise `SW_SHOWNA`, which preserves native maximized placement. The
/// `minimized` parameter carries the in-memory hide-time state for
/// preimage-less (v3) claims; a durable minimized preimage always wins.
#[must_use]
pub(crate) fn reveal_show_cmd(claim: &WindowIdentity, minimized: bool) -> i32 {
    use windows_sys::Win32::UI::WindowsAndMessaging::{SW_SHOWMINNOACTIVE, SW_SHOWNA};
    match product_show_restore(WindowShowState {
        minimized: claim.show.minimized || minimized,
        maximized: claim.show.maximized,
    }) {
        ProductShowRestore::ShowMinimized => SW_SHOWMINNOACTIVE,
        ProductShowRestore::ShowNormal | ProductShowRestore::ShowMaximized => SW_SHOWNA,
    }
}

/// Fresh visibility readback for one window: `Some(visible)` on a
/// live window, `None` when verifiably destroyed (`IsWindow` false).
/// Production never inspects fabricated HWNDs.
pub(crate) fn batch_is_visible(hwnd_u64: u64) -> Option<bool> {
    #[cfg(test)]
    {
        if fake::active(hwnd_u64) {
            fake::on_visibility_read(hwnd_u64);
            fake::record_snapshot(hwnd_u64);
            return fake::with(hwnd_u64, |w| w.alive.then_some(w.visible)).flatten();
        }
    }
    if !crate::ffi::is_window(hwnd_u64) {
        return None;
    }
    Some(crate::ffi::is_visible(hwnd_u64))
}

/// Classified post-hide finish for one window: the post-pid fence plus
/// the identity/nonce/hidden readback, in one classification. The post
/// already ran (accepted), so callers must not lose the in-session
/// record on an ambiguous finish: only `LifetimeEnd` - independently
/// proven destroyed/recycled - retires the claim; `Ambiguous` keeps
/// the durable mark and returns the marked accepted claim.
pub(crate) enum HideFinish {
    /// Fence held and exact identity proven hidden.
    Confirmed,
    /// Destroyed/recycled proven by the readback (absent, sid/session
    /// mismatch, or process/nonce mismatch): retire the note.
    LifetimeEnd,
    /// Everything else: fence broken without lifetime proof, read
    /// error, or still visible at finish. Mark retained.
    Ambiguous,
}

pub(crate) fn classify_hide_finish(
    owner: &ProcessIdentity,
    claim: &WindowIdentity,
    held: &HeldProcess,
    pre_pid: u32,
) -> HideFinish {
    let _cost_span =
        crate::tiling_sys::trace::cost_span(crate::tiling_sys::trace::CostBucket::HideFinish);
    let fence_ok = held.is_alive() && pid_current(claim.hwnd, pre_pid);
    let recovered = {
        let _cost_span =
            crate::tiling_sys::trace::cost_span(crate::tiling_sys::trace::CostBucket::HideProcess);
        query_recovery(claim.hwnd, owner)
    };
    match recovered {
        Err(e) => {
            let msg = e.to_string();
            if msg.starts_with("absent:") || msg.contains("sid/session mismatch") {
                HideFinish::LifetimeEnd
            } else {
                HideFinish::Ambiguous
            }
        }
        Ok(back) => {
            if back.process != claim.process || back.nonce.as_deref() != Some(claim.tag.as_str()) {
                HideFinish::LifetimeEnd
            } else if back.visible || !fence_ok {
                HideFinish::Ambiguous
            } else {
                HideFinish::Confirmed
            }
        }
    }
}

/// One prepared reveal awaiting its post: the live pid plus hold plus show
/// command. Already-visible and retired claims never reach this: they
/// resolve during preparation with no post.
pub(crate) struct PreparedReveal {
    pub(crate) held: HeldProcess,
    pub(crate) pid: u32,
    pub(crate) show_cmd: i32,
}

/// Reveal readiness: either a verified post to issue or a settled teardown
/// that needed no post.
pub(crate) enum RevealReady {
    Post(PreparedReveal),
    Done(super::ProductTeardown),
}

/// Reveal preparation through the posted phase: liveness, identity-only
/// pre-read with recycle fencing, already-visible short-circuit (nonce plus
/// note removal, exactly like the single path), target hold, and the
/// nonactivating show command from the durable preimage (maximized/
/// minimized restoration preserved). `Err` carries the single-path
/// vocabulary: `absent:*` (caller retires) versus `uncertain:*` (caller
/// keeps the ledger). No visibility effect.
pub(crate) fn prepare_reveal(
    store: &LedgerStore,
    owner: &ProcessIdentity,
    claim: &WindowIdentity,
    minimized: bool,
    ledger_ms: &mut u64,
) -> Result<RevealReady> {
    let _cost_span =
        crate::tiling_sys::trace::cost_span(crate::tiling_sys::trace::CostBucket::HidePrepare);
    use super::ProductTeardown;
    use crate::model::WindowClaimKind;
    if claim.kind != WindowClaimKind::Product {
        return Err(err("refuse: not a product claim"));
    }
    let hwnd = claim.hwnd;
    if !live_hwnd(hwnd) {
        remove_product_note(store, owner, hwnd, ledger_ms)?;
        return Ok(RevealReady::Done(ProductTeardown::Retired));
    }
    let snap = match query_recovery(hwnd, owner) {
        Ok(s) => s,
        Err(e) => {
            let msg = e.to_string();
            if msg.starts_with("absent:") {
                remove_product_note(store, owner, hwnd, ledger_ms)?;
                return Ok(RevealReady::Done(ProductTeardown::Retired));
            }
            if msg.contains("sid/session mismatch") {
                remove_product_note(store, owner, hwnd, ledger_ms)?;
                return Ok(RevealReady::Done(ProductTeardown::Retired));
            }
            return Err(err(format!("uncertain: reveal pre-read {msg}")));
        }
    };
    if snap.process != claim.process || snap.nonce.as_deref() != Some(claim.tag.as_str()) {
        remove_product_note(store, owner, hwnd, ledger_ms)?;
        return Ok(RevealReady::Done(ProductTeardown::Retired));
    }
    if snap.visible {
        if claim.hide_uncertain {
            // Exact-verified still-visible marked claim: the queued
            // hide may yet land, so keep the nonce and the ledger note
            // and report the expected hold as typed `Uncertain` (not an
            // error): graceful teardown keeps the ledger like any
            // uncertain residue without treating it as a failure; the
            // watcher stops for typed-`Uncertain`-only holds, so the
            // retained row waits for a later restore or adoption pass.
            return Ok(RevealReady::Done(ProductTeardown::Uncertain));
        }
        remove_nonce_checked(hwnd, &claim.tag, &claim.process, owner)?;
        remove_product_note(store, owner, hwnd, ledger_ms)?;
        return Ok(RevealReady::Done(ProductTeardown::AlreadyVisible));
    }
    let held = {
        let _cost_span =
            crate::tiling_sys::trace::cost_span(crate::tiling_sys::trace::CostBucket::HideProcess);
        match hold_target_verified(snap.pid, &snap.process) {
            Ok(h) => h,
            Err(e) if e.to_string().starts_with("absent:") => {
                remove_product_note(store, owner, hwnd, ledger_ms)?;
                return Ok(RevealReady::Done(ProductTeardown::Retired));
            }
            Err(e) => return Err(err(format!("uncertain: reveal held {e}"))),
        }
    };
    let show_cmd = reveal_show_cmd(claim, minimized);
    Ok(RevealReady::Post(PreparedReveal {
        held,
        pid: snap.pid,
        show_cmd,
    }))
}

/// Post-reveal finish with the pre-post hold: when `guard` carries the
/// prepared hold plus pid, the post-pid fence runs exactly like the single
/// path; `None` skips only the fence (used where the hold could not be
/// carried, never in batch phases).
pub(crate) fn finish_reveal_guarded(
    store: &LedgerStore,
    owner: &ProcessIdentity,
    claim: &WindowIdentity,
    guard: Option<(&HeldProcess, u32)>,
    ledger_ms: &mut u64,
) -> Result<super::ProductTeardown> {
    let _cost_span =
        crate::tiling_sys::trace::cost_span(crate::tiling_sys::trace::CostBucket::HideFinish);
    use super::ProductTeardown;
    let hwnd = claim.hwnd;
    let back = match query_recovery(hwnd, owner) {
        Ok(back) => back,
        Err(e) => {
            let msg = e.to_string();
            if msg.starts_with("absent:") || msg.contains("sid/session mismatch") {
                remove_product_note(store, owner, hwnd, ledger_ms)?;
                return Ok(ProductTeardown::Retired);
            }
            return Err(err(format!("uncertain: reveal readback {e}")));
        }
    };
    if back.process != claim.process || back.nonce.as_deref() != Some(claim.tag.as_str()) {
        remove_product_note(store, owner, hwnd, ledger_ms)?;
        return Ok(ProductTeardown::Retired);
    }
    if guard.is_some_and(|(held, pid)| !held.is_alive() || !pid_current(hwnd, pid)) {
        return Err(err("uncertain: reveal post-pid changed"));
    }
    if !back.visible {
        return Err(err("uncertain: reveal readback mismatch (kept ledger)"));
    }
    remove_nonce_checked(hwnd, &claim.tag, &claim.process, owner)?;
    remove_product_note(store, owner, hwnd, ledger_ms)?;
    Ok(ProductTeardown::Revealed)
}

pub fn hold_target_verified(pid: u32, expected: &ProcessIdentity) -> Result<HeldProcess> {
    #[cfg(test)]
    {
        if let Some(verdict) = fake::hold_verified(pid, expected) {
            return verdict;
        }
    }
    let held = match HeldProcess::open(pid) {
        Ok(h) => h,
        Err(IdentityError::Absent) => return Err(err("absent: target pid absent")),
        Err(e) => return Err(err(format!("error: target held {e}"))),
    };
    let live = match held.identity() {
        Ok(l) => l,
        Err(IdentityError::Absent) => return Err(err("absent: target pid absent")),
        Err(e) => return Err(err(format!("error: target identity {e}"))),
    };
    if live != *expected || !held.is_alive() {
        return Err(err("absent: target identity changed (recycled)"));
    }
    Ok(held)
}

pub(super) fn pid_current(hwnd_u64: u64, pid: u32) -> bool {
    #[cfg(test)]
    {
        if fake::active(hwnd_u64) {
            return fake::with(hwnd_u64, |w| w.alive && w.pid == pid).unwrap_or(false);
        }
    }
    let current = crate::ffi::window_pid(hwnd_u64);
    current != 0 && current == pid
}
