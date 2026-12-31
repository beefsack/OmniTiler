#![forbid(unsafe_code)]
use super::*;
use std::cell::RefCell;

struct RehideSlot {
    claim: WindowIdentity,
    durable: Option<WindowIdentity>,
    held: Option<HeldProcess>,
    pre_pid: u32,
    outcome: Option<BatchRehideOutcome>,
    cleanup: CleanupKind,
    finish: bool,
    posted_ok: bool,
    post_failed: bool,
    cancel_staged: bool,
}

impl RehideSlot {
    fn retain_claim(&self) -> WindowIdentity {
        self.durable.clone().unwrap_or_else(|| self.claim.clone())
    }
}

/// Durable batch rehide of known committed claims, mirroring the
/// single [`rehide_known_claim`] safety with batch writes: fresh
/// identity/nonce preparation per window, ONE pre-post mark commit
/// for every row needing it, all admissible posts (with fresh
/// recheck plus adapter gate right before each) before settlement
/// under one shared deadline, and ONE settlement commit retiring
/// lifetime-end rows and unwinding marks of rejected/never-posted
/// exact rows (never deleting an exact confirmed row for a skip or
/// rejection). A failed settlement commit reports `Uncertain` with
/// the durable marked claim preserved. See [`BatchRehideOutcome`].
pub(crate) fn rehide_claims_batch(
    store: &LedgerStore,
    owner: &ProcessIdentity,
    claims: &[WindowIdentity],
    ctx: BatchRehideContext<'_>,
) -> Vec<BatchRehideOutcome> {
    rehide_claims_batch_with_deadline(
        store,
        owner,
        claims,
        ctx,
        Duration::from_millis(BATCH_PHASE_DEADLINE_MS),
    )
}

pub(super) fn rehide_claims_batch_with_deadline(
    store: &LedgerStore,
    owner: &ProcessIdentity,
    claims: &[WindowIdentity],
    ctx: BatchRehideContext<'_>,
    budget: Duration,
) -> Vec<BatchRehideOutcome> {
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;
    let deadline = DeadlineClock::now() + budget;
    let BatchRehideContext {
        gate,
        waiter,
        mut sink,
    } = ctx;
    if claims.is_empty() {
        return Vec::new();
    }
    if let Some(rows) = sink.as_deref_mut() {
        rows.begin_batch(true);
    }
    let mut slots: Vec<RehideSlot> = claims
        .iter()
        .map(|claim| RehideSlot {
            claim: claim.clone(),
            durable: None,
            held: None,
            pre_pid: 0,
            outcome: None,
            cleanup: CleanupKind::None,
            finish: false,
            posted_ok: false,
            post_failed: false,
            cancel_staged: false,
        })
        .collect();
    // Prepare: exact-identity pre-reads, hidden/pending skips, and
    // target holds, exactly as the single path classifies them.
    let mut candidates: Vec<usize> = Vec::new();
    for (idx, slot) in slots.iter_mut().enumerate() {
        if slot.claim.kind != WindowClaimKind::Product {
            slot.outcome = Some(BatchRehideOutcome::Refused("not-product-claim"));
            continue;
        }
        let snap = match query_recovery(slot.claim.hwnd, owner) {
            Ok(s) => s,
            Err(e) => {
                if is_lifetime_end_msg(&e.to_string()) {
                    slot.outcome = Some(BatchRehideOutcome::Retired);
                    slot.cleanup = CleanupKind::RemoveRow;
                } else {
                    slot.outcome = Some(BatchRehideOutcome::Uncertain(slot.claim.clone()));
                }
                continue;
            }
        };
        if snap.process != slot.claim.process
            || snap.nonce.as_deref() != Some(slot.claim.tag.as_str())
        {
            slot.outcome = Some(BatchRehideOutcome::Retired);
            slot.cleanup = CleanupKind::RemoveRow;
            continue;
        }
        if !snap.visible {
            let mut confirmed = slot.claim.clone();
            confirmed.hide_uncertain = false;
            slot.outcome = Some(BatchRehideOutcome::Confirmed(confirmed));
            continue;
        }
        if slot.claim.hide_uncertain {
            // Already queued/accepted for this exact claim: never
            // post a duplicate into the possibly-hung target.
            slot.outcome = Some(BatchRehideOutcome::Pending(slot.claim.clone()));
            slot.cancel_staged = true;
            continue;
        }
        match hold_target_verified(snap.pid, &snap.process) {
            Ok(held) => {
                slot.held = Some(held);
                slot.pre_pid = snap.pid;
                candidates.push(idx);
            }
            Err(e) => {
                if e.to_string().starts_with("absent:") {
                    slot.outcome = Some(BatchRehideOutcome::Retired);
                    slot.cleanup = CleanupKind::RemoveRow;
                } else {
                    slot.outcome = Some(BatchRehideOutcome::Uncertain(slot.claim.clone()));
                }
            }
        }
    }
    // ONE pre-post mark commit: flip every unmarked exact row to
    // marked durably before any post; already-marked rows skip
    // unposted; missing/inexact rows refuse without touching marks.
    #[derive(Debug, Clone, PartialEq, Eq)]
    enum MarkPlan {
        Flipped(WindowIdentity),
        AlreadyMarked(WindowIdentity),
        Missing,
        Collision,
    }
    let plans: RefCell<Vec<MarkPlan>> = RefCell::new(Vec::new());
    let candidate_claims: Vec<WindowIdentity> = candidates
        .iter()
        .map(|&idx| slots[idx].claim.clone())
        .collect();
    let mut bulk_ok = true;
    if !candidates.is_empty() {
        let t0 = Instant::now();
        let edit = ledger_windows_edit(store, owner, |windows| {
            let mut changed = false;
            let mut plans = plans.borrow_mut();
            for claim in &candidate_claims {
                match windows.iter().position(|w| w.hwnd == claim.hwnd) {
                    None => plans.push(MarkPlan::Missing),
                    Some(pos) => {
                        let row = &windows[pos];
                        let exact = row.kind == WindowClaimKind::Product
                            && row.process == claim.process
                            && row.tag == claim.tag;
                        if !exact {
                            plans.push(MarkPlan::Collision);
                        } else if row.hide_uncertain {
                            plans.push(MarkPlan::AlreadyMarked(row.clone()));
                        } else {
                            let mut marked = row.clone();
                            marked.hide_uncertain = true;
                            windows[pos] = marked.clone();
                            plans.push(MarkPlan::Flipped(marked));
                            changed = true;
                        }
                    }
                }
            }
            changed
        });
        match edit {
            Ok(LedgerEdit::Published) => {
                if let Some(rows) = sink.as_deref_mut() {
                    rows.note_batch_ledger(millis_since(t0));
                }
            }
            Ok(LedgerEdit::NoChange) => {}
            Err(_) => bulk_ok = false,
        }
        if plans.borrow().len() != candidates.len() {
            bulk_ok = false;
        }
    }
    if bulk_ok {
        let plans = plans.into_inner();
        for (plan, &idx) in plans.iter().zip(candidates.iter()) {
            let slot = &mut slots[idx];
            match plan {
                MarkPlan::Flipped(row) => {
                    slot.durable = Some(row.clone());
                }
                MarkPlan::AlreadyMarked(row) => {
                    slot.outcome = Some(BatchRehideOutcome::Pending(row.clone()));
                    slot.cancel_staged = true;
                }
                MarkPlan::Missing => {
                    slot.outcome = Some(BatchRehideOutcome::Refused("rehide-row-missing"));
                }
                MarkPlan::Collision => {
                    slot.outcome = Some(BatchRehideOutcome::Refused("rehide-row-collision"));
                }
            }
        }
    } else {
        for &idx in &candidates {
            slots[idx].outcome = Some(BatchRehideOutcome::Uncertain(slots[idx].claim.clone()));
        }
        candidates.clear();
    }
    // Post loop with fresh recheck plus gate right before each post.
    for &idx in &candidates {
        let slot = &mut slots[idx];
        let Some(durable) = slot.durable.clone() else {
            continue;
        };
        match recheck_exact(owner, &durable) {
            Err(_) => {
                slot.outcome = Some(BatchRehideOutcome::Uncertain(slot.claim.clone()));
                slot.cleanup = CleanupKind::UnwindMark;
            }
            Ok(None) => {
                slot.outcome = Some(BatchRehideOutcome::Retired);
                slot.cleanup = CleanupKind::RemoveRow;
            }
            Ok(Some(snap)) => {
                if !snap.visible {
                    let mut confirmed = durable;
                    confirmed.hide_uncertain = false;
                    slot.outcome = Some(BatchRehideOutcome::Confirmed(confirmed));
                    continue;
                }
                let check = BatchGateCheck {
                    hwnd: durable.hwnd,
                    claim: &slot.claim,
                    snapshot: &snap,
                    hide: true,
                };
                match gate_verdict(gate, &check) {
                    BatchGateVerdict::Refuse => {
                        slot.outcome = Some(BatchRehideOutcome::Refused("gate-refused"));
                        slot.cleanup = CleanupKind::UnwindMark;
                    }
                    BatchGateVerdict::Uncertain | BatchGateVerdict::HookPending => {
                        slot.outcome = Some(BatchRehideOutcome::Uncertain(slot.claim.clone()));
                        slot.cleanup = CleanupKind::UnwindMark;
                    }
                    BatchGateVerdict::Allow => {
                        let posted = post_async_traced(durable.hwnd, SW_HIDE, sink.as_deref_mut());
                        if posted {
                            slot.posted_ok = true;
                        }
                        slot.post_failed = !posted;
                        slot.finish = true;
                    }
                }
            }
        }
    }
    let posted_hwnds: Vec<u64> = slots
        .iter()
        .filter(|s| s.posted_ok)
        .map(|s| s.claim.hwnd)
        .collect();
    if !posted_hwnds.is_empty() {
        let note = confirm_shared(&posted_hwnds, false, deadline, waiter);
        if let Some(rows) = sink.as_deref_mut() {
            rows.note_batch_poll(&note);
        }
    }
    for slot in slots.iter_mut() {
        if !slot.finish {
            continue;
        }
        let durable = slot.durable.clone().expect("finish slot is marked");
        let held = slot.held.as_ref().expect("finish slot holds its target");
        let finish = classify_hide_finish(owner, &durable, held, slot.pre_pid);
        if slot.post_failed {
            // A rejected post settles as rejected unless the finish
            // independently proves lifetime end (mirrors the single
            // path: rejection unwinds, lifetime end retires).
            match finish {
                HideFinish::LifetimeEnd => {
                    slot.outcome = Some(BatchRehideOutcome::Retired);
                    slot.cleanup = CleanupKind::RemoveRow;
                }
                _ => {
                    let mut unwound = durable;
                    unwound.hide_uncertain = false;
                    slot.outcome = Some(BatchRehideOutcome::Rejected(unwound));
                    slot.cleanup = CleanupKind::UnwindMark;
                }
            }
            continue;
        }
        match finish {
            HideFinish::Confirmed => {
                let mut confirmed = durable;
                confirmed.hide_uncertain = false;
                slot.outcome = Some(BatchRehideOutcome::Confirmed(confirmed));
            }
            HideFinish::LifetimeEnd => {
                slot.outcome = Some(BatchRehideOutcome::Retired);
                slot.cleanup = CleanupKind::RemoveRow;
            }
            HideFinish::Ambiguous => {
                slot.outcome = Some(BatchRehideOutcome::Pending(durable));
            }
        }
    }
    // ONE settlement commit: retire lifetime-end rows, unwind marks
    // of rejected/never-posted exact rows (never delete those).
    let remove: Vec<WindowIdentity> = slots
        .iter()
        .filter(|s| s.cleanup == CleanupKind::RemoveRow)
        .map(|s| s.retain_claim())
        .collect();
    let unwind: Vec<WindowIdentity> = slots
        .iter()
        .filter(|s| s.cleanup == CleanupKind::UnwindMark)
        .map(|s| s.retain_claim())
        .collect();
    if !remove.is_empty() || !unwind.is_empty() {
        let t0 = Instant::now();
        let edit = ledger_windows_edit(store, owner, |windows| {
            let mut changed = false;
            windows.retain(|w| {
                if remove.iter().any(|claim| exact_claim(w, claim)) {
                    changed = true;
                    false
                } else {
                    true
                }
            });
            for w in windows.iter_mut() {
                unwind_mark_row(w, &unwind, &mut changed);
            }
            changed
        });
        let failed = edit.is_err();
        if matches!(edit, Ok(LedgerEdit::Published))
            && let Some(rows) = sink.as_mut()
        {
            rows.note_batch_ledger(millis_since(t0));
        }
        if failed {
            for slot in slots.iter_mut() {
                if slot.cleanup != CleanupKind::None && slot.outcome.is_some() {
                    slot.outcome = Some(BatchRehideOutcome::Uncertain(slot.retain_claim()));
                }
            }
        }
    }
    // Staged-clear bookkeeping after every publish: stage proven
    // hidden, cancel staged clears for pending skips.
    let mut outcomes = Vec::with_capacity(slots.len());
    for slot in &slots {
        let outcome = slot
            .outcome
            .clone()
            .unwrap_or_else(|| BatchRehideOutcome::Uncertain(slot.claim.clone()));
        if slot.cancel_staged {
            store.cancel_hide_cleared(&slot.claim);
        }
        if let BatchRehideOutcome::Confirmed(confirmed) = &outcome {
            store.stage_hide_cleared(confirmed);
        }
        outcomes.push(outcome);
    }
    outcomes
}
