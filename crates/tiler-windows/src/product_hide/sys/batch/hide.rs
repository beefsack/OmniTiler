#![forbid(unsafe_code)]
use super::*;
use std::cell::RefCell;

struct HideSlot {
    claim: WindowIdentity,
    mode: VisibilityMode,
    fresh: Option<WindowIdentity>,
    durable: Option<WindowIdentity>,
    new_row: bool,
    held: Option<HeldProcess>,
    pre_pid: u32,
    outcome: Option<BatchHideOutcome>,
    cleanup: CleanupKind,
    finish: bool,
    posted_ok: bool,
    orphan: bool,
}

impl HideSlot {
    fn cleanup_kind(&self) -> CleanupKind {
        if self.new_row {
            CleanupKind::RemoveRow
        } else {
            CleanupKind::UnwindMark
        }
    }

    fn retain_claim(&self) -> WindowIdentity {
        self.durable.clone().unwrap_or_else(|| self.claim.clone())
    }
}

/// Durable batch hide of already-admitted claims (each admitted via
/// `admit_managed_claim*`, nonce installed): the watcher is checked
/// once, every window is freshly prepared (identity, lifetime,
/// preimage), all new/re-armed rows commit in ONE durable write
/// before any post, each post revalidates identity/nonce plus the
/// adapter gate right before it runs, all admissible posts issue
/// before settlement, and one shared absolute deadline bounds the
/// phase. Never-posted and definitely-rejected windows share ONE
/// cleanup write (new rows removed, exact re-arms unwound) followed
/// by orphan-nonce cleanup; a failed cleanup commit reports
/// `Uncertain` with the durable marked claim preserved. Proven
/// hidden windows stage their clear with no extra fsync. See
/// [`BatchHideOutcome`] for the per-window mapping.
pub(crate) fn hide_claims_batch(
    store: &LedgerStore,
    owner: &ProcessIdentity,
    requests: &[BatchHideRequest],
    ctx: BatchHideContext<'_>,
) -> Vec<BatchHideOutcome> {
    hide_claims_batch_with_deadline(
        store,
        owner,
        requests,
        ctx,
        Duration::from_millis(BATCH_PHASE_DEADLINE_MS),
    )
}

pub(super) fn hide_claims_batch_with_deadline(
    store: &LedgerStore,
    owner: &ProcessIdentity,
    requests: &[BatchHideRequest],
    ctx: BatchHideContext<'_>,
    budget: Duration,
) -> Vec<BatchHideOutcome> {
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;
    let deadline = DeadlineClock::now() + budget;
    let BatchHideContext {
        dir,
        gate,
        waiter,
        mut sink,
    } = ctx;
    if requests.is_empty() {
        return Vec::new();
    }
    if let Some(rows) = sink.as_deref_mut() {
        rows.begin_batch(true);
    }
    let mut slots: Vec<HideSlot> = requests
        .iter()
        .map(|request| HideSlot {
            claim: request.claim.clone(),
            mode: request.mode,
            fresh: None,
            durable: None,
            new_row: false,
            held: None,
            pre_pid: 0,
            outcome: None,
            cleanup: CleanupKind::None,
            finish: false,
            posted_ok: false,
            orphan: false,
        })
        .collect();
    // Watcher once per phase, before any commit or post.
    if verify_watcher_ready(dir, owner).is_err() {
        return slots
            .iter()
            .map(|_| BatchHideOutcome::Refused("watcher-not-ready"))
            .collect();
    }
    // Prepare each window fresh (shape, identity-only pre-read,
    // target hold, durable preimage). Shape refusals take no orphan
    // cleanup, mirroring the single path.
    let mut prepared: Vec<usize> = Vec::new();
    for (idx, slot) in slots.iter_mut().enumerate() {
        if check_claim_shape(&slot.claim).is_err() {
            slot.outcome = Some(BatchHideOutcome::Refused("bad-claim-shape"));
            continue;
        }
        match prepare_hide(owner, &slot.claim) {
            Ok((pre, held)) => {
                slot.pre_pid = pre.pid;
                slot.held = Some(held);
                slot.fresh = Some(durable_hide_claim(&slot.claim, &pre));
                prepared.push(idx);
            }
            Err(e) => {
                let msg = e.to_string();
                slot.orphan = true;
                slot.outcome = Some(if is_lifetime_end_msg(&msg) {
                    BatchHideOutcome::Absent
                } else if msg.starts_with("refuse: hide pre-readback mismatch") {
                    BatchHideOutcome::Refused("pre-read-mismatch")
                } else {
                    BatchHideOutcome::Uncertain(slot.claim.clone())
                });
            }
        }
    }
    // ONE durable pre-post commit for every prepared window: append
    // new rows, re-arm exact confirmed rows in place (original
    // preimage retained), skip exact pending rows unposted, refuse
    // collisions. Decisions are captured from inside the once-read
    // edit so a missing/refused ledger posts nothing.
    #[derive(Debug, Clone, PartialEq, Eq)]
    enum HidePlan {
        New(WindowIdentity),
        Rearmed(WindowIdentity),
        Pending(WindowIdentity),
        Collision,
    }
    let plans: RefCell<Vec<HidePlan>> = RefCell::new(Vec::new());
    let fresh_claims: Vec<WindowIdentity> = prepared
        .iter()
        .map(|&idx| slots[idx].fresh.clone().expect("prepared fresh claim"))
        .collect();
    let mut bulk_ok = true;
    if !prepared.is_empty() {
        let t0 = Instant::now();
        let edit = ledger_windows_edit(store, owner, |windows| {
            let mut changed = false;
            let mut plans = plans.borrow_mut();
            for fresh in &fresh_claims {
                match windows.iter().position(|w| w.hwnd == fresh.hwnd) {
                    None => {
                        windows.push(fresh.clone());
                        plans.push(HidePlan::New(fresh.clone()));
                        changed = true;
                    }
                    Some(pos) => {
                        let row = &windows[pos];
                        let exact = row.kind == WindowClaimKind::Product
                            && row.process == fresh.process
                            && row.tag == fresh.tag;
                        if !exact {
                            plans.push(HidePlan::Collision);
                        } else if row.hide_uncertain {
                            plans.push(HidePlan::Pending(row.clone()));
                        } else {
                            let mut rearmed = row.clone();
                            rearmed.hide_uncertain = true;
                            windows[pos] = rearmed.clone();
                            plans.push(HidePlan::Rearmed(rearmed));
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
            Ok(LedgerEdit::NoChange) => {
                // All pending/collision (or a declined edit): posts
                // still follow for committed plans; an absent ledger
                // yields no plans and is handled below.
            }
            Err(_) => bulk_ok = false,
        }
        if plans.borrow().len() != prepared.len() {
            // Missing ledger (closure never ran) or a refused edit:
            // nothing is durable, so nothing may post.
            bulk_ok = false;
        }
    }
    if bulk_ok {
        let plans = plans.into_inner();
        for (plan, &idx) in plans.iter().zip(prepared.iter()) {
            let slot = &mut slots[idx];
            match plan {
                HidePlan::New(durable) => {
                    slot.durable = Some(durable.clone());
                    slot.new_row = true;
                }
                HidePlan::Rearmed(durable) => {
                    slot.durable = Some(durable.clone());
                }
                HidePlan::Pending(row) => {
                    slot.outcome = Some(BatchHideOutcome::AlreadyPending(row.clone()));
                }
                HidePlan::Collision => {
                    slot.outcome = Some(BatchHideOutcome::Refused("ledger-collision"));
                    slot.orphan = true;
                }
            }
        }
    } else {
        for &idx in &prepared {
            let slot = &mut slots[idx];
            slot.outcome = Some(BatchHideOutcome::Uncertain(slot.claim.clone()));
            slot.orphan = true;
        }
        prepared.clear();
    }
    // Post loop: fresh identity/nonce revalidation plus the adapter
    // gate right before each post. All admissible posts issue before
    // any settlement work.
    for &idx in &prepared {
        let slot = &mut slots[idx];
        let Some(durable) = slot.durable.clone() else {
            continue;
        };
        match recheck_exact(owner, &durable) {
            Err(_) => {
                slot.outcome = Some(BatchHideOutcome::Uncertain(slot.claim.clone()));
                slot.cleanup = slot.cleanup_kind();
                slot.orphan = true;
            }
            Ok(None) => {
                // Proven lifetime end between the bulk commit and
                // this post: retire the row even when this phase
                // only re-armed it (skip/reject unwinds below still
                // keep a surviving exact row).
                slot.outcome = Some(BatchHideOutcome::Absent);
                slot.cleanup = CleanupKind::RemoveRow;
                slot.orphan = true;
            }
            Ok(Some(snap)) => {
                if !snap.visible {
                    // Exact identity already hidden: settle through
                    // the finish classify with no post.
                    slot.finish = true;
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
                        slot.outcome = Some(BatchHideOutcome::Refused("gate-refused"));
                        slot.cleanup = slot.cleanup_kind();
                        slot.orphan = true;
                    }
                    BatchGateVerdict::Uncertain => {
                        slot.outcome = Some(BatchHideOutcome::Uncertain(slot.claim.clone()));
                        slot.cleanup = slot.cleanup_kind();
                        slot.orphan = true;
                    }
                    BatchGateVerdict::HookPending => {
                        // Shared cleanup below removes/unwinds this row.
                        slot.outcome = Some(BatchHideOutcome::HookPending);
                        slot.cleanup = slot.cleanup_kind();
                        slot.orphan = true;
                    }
                    BatchGateVerdict::Allow => {
                        let posted = match slot.mode {
                            VisibilityMode::PumpedShowAsync => {
                                post_async_traced(durable.hwnd, SW_HIDE, sink.as_deref_mut())
                            }
                            VisibilityMode::NonactivatingPos => {
                                post_async_pos_traced(durable.hwnd, true, sink.as_deref_mut())
                            }
                        };
                        if posted {
                            slot.finish = true;
                            slot.posted_ok = true;
                        } else {
                            slot.outcome = Some(BatchHideOutcome::PostFailed);
                            slot.cleanup = slot.cleanup_kind();
                            slot.orphan = true;
                        }
                    }
                }
            }
        }
    }
    // Shared settlement wait over the accepted posts only.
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
    // Exact finish classify per posted/skipped-hidden window: only
    // independently proven lifetime end retires the row; a timeout
    // or ambiguous finish keeps the durable mark as Pending.
    for slot in slots.iter_mut() {
        if !slot.finish {
            continue;
        }
        let durable = slot.durable.clone().expect("finish slot is committed");
        let held = slot.held.as_ref().expect("finish slot holds its target");
        match classify_hide_finish(owner, &durable, held, slot.pre_pid) {
            HideFinish::Confirmed => {
                let mut confirmed = durable;
                confirmed.hide_uncertain = false;
                slot.outcome = Some(BatchHideOutcome::Confirmed(confirmed));
            }
            HideFinish::LifetimeEnd => {
                slot.outcome = Some(BatchHideOutcome::Absent);
                slot.cleanup = CleanupKind::RemoveRow;
            }
            HideFinish::Ambiguous => {
                slot.outcome = Some(BatchHideOutcome::Pending(durable));
            }
        }
    }
    // ONE settlement cleanup write: remove new/lifetime-end rows,
    // unwind re-armed exact rows. A failed write preserves every
    // affected durable marked claim as Uncertain.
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
        let cleanup_failed = edit.is_err();
        if matches!(edit, Ok(LedgerEdit::Published))
            && let Some(rows) = sink.as_mut()
        {
            rows.note_batch_ledger(millis_since(t0));
        }
        if cleanup_failed {
            for slot in slots.iter_mut() {
                if slot.cleanup != CleanupKind::None && slot.outcome.is_some() {
                    slot.outcome = Some(BatchHideOutcome::Uncertain(slot.retain_claim()));
                }
            }
        }
    }
    // Orphan-nonce cleanup after the cleanup write, mirroring the
    // single path's never-posted handling (retains whenever a
    // same-HWND ledger row stands).
    for slot in &slots {
        if slot.orphan {
            maybe_cleanup_orphan(store, owner, &slot.claim);
        }
    }
    // Proven-hidden clears stage lease-locally only now, after every
    // settlement publish, so no bulk write flushes them early and no
    // standalone clear fsync ever runs.
    let mut outcomes = Vec::with_capacity(slots.len());
    for slot in &slots {
        let outcome = slot
            .outcome
            .clone()
            .unwrap_or_else(|| BatchHideOutcome::Uncertain(slot.claim.clone()));
        if let BatchHideOutcome::Confirmed(confirmed) = &outcome {
            store.stage_hide_cleared(confirmed);
        }
        outcomes.push(outcome);
    }
    outcomes
}
