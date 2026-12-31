#![forbid(unsafe_code)]
use super::*;

struct RevealSlot {
    claim: WindowIdentity,
    held: Option<HeldProcess>,
    pid: u32,
    show_cmd: i32,
    outcome: Option<BatchRevealOutcome>,
    retire: bool,
    posted_ok: bool,
    finish: bool,
}

/// Durable batch reveal: prepare every claim fresh (identity-only
/// pre-read with recycle fencing), post every admissible reveal
/// before settlement, confirm under one shared absolute deadline,
/// remove each proved window's nonce BEFORE the single batched
/// retirement ledger commit, and keep marked+visible claims as
/// typed pending holds. Zero owner messages are pumped; hookless
/// callers pass no waiter and no gate. See [`BatchRevealOutcome`]
/// for the per-window mapping.
pub(crate) fn reveal_claims_batch(
    store: &LedgerStore,
    owner: &ProcessIdentity,
    requests: &[BatchRevealRequest],
    ctx: BatchRevealContext<'_>,
) -> Vec<BatchRevealOutcome> {
    reveal_claims_batch_with_deadline(
        store,
        owner,
        requests,
        ctx,
        Duration::from_millis(BATCH_PHASE_DEADLINE_MS),
    )
}

fn reveal_claims_batch_with_deadline(
    store: &LedgerStore,
    owner: &ProcessIdentity,
    requests: &[BatchRevealRequest],
    ctx: BatchRevealContext<'_>,
    budget: Duration,
) -> Vec<BatchRevealOutcome> {
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWMINNOACTIVE;
    let deadline = DeadlineClock::now() + budget;
    let BatchRevealContext {
        mode,
        gate,
        waiter,
        mut sink,
    } = ctx;
    if requests.is_empty() {
        return Vec::new();
    }
    if let Some(rows) = sink.as_deref_mut() {
        rows.begin_batch(false);
    }
    let mut slots: Vec<RevealSlot> = requests
        .iter()
        .map(|req| RevealSlot {
            claim: req.claim.clone(),
            held: None,
            pid: 0,
            show_cmd: 0,
            outcome: None,
            retire: false,
            posted_ok: false,
            finish: false,
        })
        .collect();
    // Prepare: like the single reveal preparation, minus the
    // per-window ledger writes (retirements defer to one settlement
    // commit; already-visible nonce removal still happens now,
    // before that commit).
    for (slot, req) in slots.iter_mut().zip(requests.iter()) {
        let claim = &slot.claim;
        if claim.kind != WindowClaimKind::Product {
            slot.outcome = Some(BatchRevealOutcome::Uncertain(claim.clone()));
            continue;
        }
        if !live_hwnd(claim.hwnd) {
            slot.outcome = Some(BatchRevealOutcome::Retired(claim.clone()));
            slot.retire = true;
            continue;
        }
        let snap = match query_recovery(claim.hwnd, owner) {
            Ok(s) => s,
            Err(e) => {
                if is_lifetime_end_msg(&e.to_string()) {
                    slot.outcome = Some(BatchRevealOutcome::Retired(claim.clone()));
                    slot.retire = true;
                } else {
                    slot.outcome = Some(BatchRevealOutcome::Uncertain(claim.clone()));
                }
                continue;
            }
        };
        if snap.process != claim.process || snap.nonce.as_deref() != Some(claim.tag.as_str()) {
            slot.outcome = Some(BatchRevealOutcome::Retired(claim.clone()));
            slot.retire = true;
            continue;
        }
        if snap.visible {
            if claim.hide_uncertain {
                // Verified-visible pending hold: keep nonce and row,
                // post nothing, wait on nothing.
                slot.outcome = Some(BatchRevealOutcome::PendingHold(claim.clone()));
            } else {
                match remove_nonce_checked(claim.hwnd, &claim.tag, &claim.process, owner) {
                    Ok(_) => {
                        slot.outcome = Some(BatchRevealOutcome::AlreadyVisible(claim.clone()));
                        slot.retire = true;
                    }
                    Err(_) => {
                        slot.outcome = Some(BatchRevealOutcome::Uncertain(claim.clone()));
                    }
                }
            }
            continue;
        }
        match hold_target_verified(snap.pid, &snap.process) {
            Ok(held) => {
                slot.pid = snap.pid;
                slot.held = Some(held);
                slot.show_cmd = reveal_show_cmd(claim, req.minimized);
            }
            Err(e) => {
                if is_lifetime_end_msg(&e.to_string()) {
                    slot.outcome = Some(BatchRevealOutcome::Retired(claim.clone()));
                    slot.retire = true;
                } else {
                    slot.outcome = Some(BatchRevealOutcome::Uncertain(claim.clone()));
                }
            }
        }
    }
    // Post loop: fresh exact recheck plus the adapter gate right
    // before each post, all posts before settlement. A window that
    // became visible meanwhile settles as already-visible; gate
    // refusals stay genuine unresolved with the row kept.
    for slot in slots.iter_mut() {
        if slot.outcome.is_some() || slot.held.is_none() {
            continue;
        }
        let claim = slot.claim.clone();
        match recheck_exact(owner, &claim) {
            Err(_) => {
                slot.outcome = Some(BatchRevealOutcome::Uncertain(claim));
            }
            Ok(None) => {
                slot.outcome = Some(BatchRevealOutcome::Retired(claim));
                slot.retire = true;
            }
            Ok(Some(snap)) => {
                if snap.visible {
                    if claim.hide_uncertain {
                        // Became visible between preparation and this
                        // recheck, but a queued hide may yet land:
                        // keep nonce and row, post nothing - the same
                        // pending hold as preparation.
                        slot.outcome = Some(BatchRevealOutcome::PendingHold(claim));
                    } else {
                        match remove_nonce_checked(claim.hwnd, &claim.tag, &claim.process, owner) {
                            Ok(_) => {
                                slot.outcome = Some(BatchRevealOutcome::AlreadyVisible(claim));
                                slot.retire = true;
                            }
                            Err(_) => {
                                slot.outcome = Some(BatchRevealOutcome::Uncertain(claim));
                            }
                        }
                    }
                    continue;
                }
                let check = BatchGateCheck {
                    hwnd: claim.hwnd,
                    claim: &slot.claim,
                    snapshot: &snap,
                    hide: false,
                };
                match gate_verdict(gate, &check) {
                    BatchGateVerdict::Allow => {}
                    BatchGateVerdict::HookPending => {
                        slot.outcome = Some(BatchRevealOutcome::HookPending(claim));
                        continue;
                    }
                    _ => {
                        slot.outcome = Some(BatchRevealOutcome::Uncertain(claim));
                        continue;
                    }
                }
                let posted = match mode {
                    VisibilityMode::PumpedShowAsync => {
                        post_async_traced(claim.hwnd, slot.show_cmd, sink.as_deref_mut())
                    }
                    VisibilityMode::NonactivatingPos if slot.show_cmd == SW_SHOWMINNOACTIVE => {
                        post_async_traced(claim.hwnd, slot.show_cmd, sink.as_deref_mut())
                    }
                    VisibilityMode::NonactivatingPos => {
                        post_async_pos_traced(claim.hwnd, false, sink.as_deref_mut())
                    }
                };
                if posted {
                    slot.posted_ok = true;
                    slot.finish = true;
                } else {
                    // Definite refusal: the post never accepted, so
                    // there is nothing to finish or poll. Row and
                    // nonce stay for a later genuine retry.
                    slot.outcome = Some(BatchRevealOutcome::PostFailed(claim));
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
        let note = confirm_shared(&posted_hwnds, true, deadline, waiter);
        if let Some(rows) = sink.as_deref_mut() {
            rows.note_batch_poll(&note);
        }
    }
    // Finish per posted window, mirroring the single guarded finish:
    // exact recheck first (proven lifetime end retires even when
    // the pid fence trips), then the fence gates the nonce removal
    // (which precedes the batched retirement commit below).
    for slot in slots.iter_mut() {
        if !slot.finish {
            continue;
        }
        let claim = slot.claim.clone();
        let held = slot.held.as_ref().expect("finish slot holds its target");
        match recheck_exact(owner, &claim) {
            Err(_) => {
                slot.outcome = Some(BatchRevealOutcome::Uncertain(claim));
            }
            Ok(None) => {
                slot.outcome = Some(BatchRevealOutcome::Retired(claim));
                slot.retire = true;
            }
            Ok(Some(snap)) => {
                if !held.is_alive() || !pid_current(claim.hwnd, slot.pid) || !snap.visible {
                    slot.outcome = Some(BatchRevealOutcome::Uncertain(claim));
                    continue;
                }
                match remove_nonce_checked(claim.hwnd, &claim.tag, &claim.process, owner) {
                    Ok(_) => {
                        slot.outcome = Some(BatchRevealOutcome::Revealed(claim));
                        slot.retire = true;
                    }
                    Err(_) => {
                        slot.outcome = Some(BatchRevealOutcome::Uncertain(claim));
                    }
                }
            }
        }
    }
    // ONE batched retirement commit for every proved window. A
    // failure keeps the rows and reports genuine Uncertain (nonces
    // already removed for Revealed/AlreadyVisible stay removed).
    let retire: Vec<WindowIdentity> = slots
        .iter()
        .filter(|s| s.retire)
        .map(|s| s.claim.clone())
        .collect();
    if !retire.is_empty() {
        let t0 = Instant::now();
        let edit = ledger_windows_edit(store, owner, |windows| {
            let before = windows.len();
            windows.retain(|w| !retire.iter().any(|claim| exact_claim(w, claim)));
            windows.len() != before
        });
        let failed = edit.is_err();
        if matches!(edit, Ok(LedgerEdit::Published))
            && let Some(rows) = sink.as_mut()
        {
            rows.note_batch_ledger(millis_since(t0));
        }
        if failed {
            for slot in slots.iter_mut() {
                if slot.retire && slot.outcome.is_some() {
                    slot.outcome = Some(BatchRevealOutcome::Uncertain(slot.claim.clone()));
                }
            }
        }
    }
    slots
        .into_iter()
        .map(|slot| {
            slot.outcome
                .unwrap_or_else(|| BatchRevealOutcome::Uncertain(slot.claim.clone()))
        })
        .collect()
}
