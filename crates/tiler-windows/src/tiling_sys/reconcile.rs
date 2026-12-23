#![forbid(unsafe_code)]
use super::*;

/// Auto-retire owned fullscreen markers whose chrome the application has
/// already restored, so no clear action is needed to trigger cleanup.
///
/// This is the Task 8 legacy-policy retirement's one intended survivor:
/// core-only observation never mints a fullscreen exit (commands do), so a
/// marker left behind after an external restore would otherwise keep
/// claiming tiler ownership, be replayed over the window by a later explicit
/// exit, and survive as a durable R12 row that a future startup could restore
/// over already-normal chrome. Metadata removal only: no style, frame,
/// activation or z-order write runs here, and a fullscreen/transitional/
/// unreadable/recycled/drifted shape keeps its marker. Candidates need a
/// verified workspace home and a fresh observed or retained row whose live
/// fullscreen fact is positively false; the retirement re-proves the exact
/// lifetime, style restoration and marker equality immediately before
/// clearing (see [`super::fullscreen::retire_restored_fullscreen`]).
pub(super) fn sweep_retire_restored_fullscreen(
    state: &mut TileLoop,
    dir: &Path,
    observed: &[ObservedWindow],
    retained: &[RetainedRow],
) {
    let candidates: Vec<(crate::native_guards::WindowKey, String)> = state
        .member_tokens
        .iter()
        .map(|(key, token)| (key.clone(), token.clone()))
        .collect();
    for (key, token) in candidates {
        if state.member_home(&key).is_none() {
            continue;
        }
        let Some(meta) = super::read_fullscreen_meta(key.hwnd) else {
            continue;
        };
        if meta.changed == 0 {
            continue;
        }
        let live_fullscreen = match observed
            .iter()
            .find(|window| window.token == token && window.identity.hwnd == key.hwnd)
        {
            Some(window) => Some(window.facts.captionless_fullscreen),
            None => match retained
                .iter()
                .find(|row| row.token == token && row.key == key)
            {
                Some(row) => Some(row.fullscreen),
                None => continue,
            },
        };
        // Only a positive non-fullscreen read retires: unknown or fullscreen
        // keeps the marker.
        if live_fullscreen != Some(false) {
            continue;
        }
        let Some(tag) = state
            .member_tags
            .get(&key)
            .cloned()
            .filter(|tag| !tag.is_empty())
        else {
            continue;
        };
        if super::fullscreen::retire_restored_fullscreen(dir, &key, &tag, &meta) {
            log_json_at(
                &state.log_path,
                serde_json::json!({
                    "event": "fullscreen-retired",
                    "tick": state.tick,
                    "window": token,
                    "reason": "restored",
                }),
            );
        }
    }
}

/// Run one reconcile tick through the single world owner: enumerate once,
/// run the mechanical admission preamble plus visibility diagnostics, then
/// dispatch one observation report (capture/sequence/deliver/apply/ack).
/// Policy (rings, views, homing, history, trailing, closes) is core-owned;
/// the adapter retains only native caches plus the last applied receipts.
pub(super) fn reconcile_tick(
    state: &mut TileLoop,
    me: &ProcessIdentity,
    store: &LedgerStore,
    dir: &Path,
    fulls: &[Rect],
    areas: &[MonitorArea],
) {
    #[cfg(test)]
    if INJECTED_OBSERVE.with(|slot| slot.borrow().is_some()) {
        state.tick += 1;
        let _ = (me, fulls, areas);
        return;
    }
    let _cost_span = super::trace::cost_span(super::trace::CostBucket::Reconcile);
    state.tick += 1;
    let tick = state.tick;
    let correlation = state.correlation();
    let mut skipped: Vec<(String, String)> = Vec::new();
    let mut retained: Vec<RetainedRow> = Vec::new();
    let log_path = state.log_path.clone();
    let Some(mut observed) = state.observe(me, fulls, &mut skipped, &mut retained) else {
        log_json_at(
            &log_path,
            serde_json::json!({"event":"tick-skip","tick":tick,"cause":"enum-failed"}),
        );
        return;
    };
    // Sample marked hidden claims through the exact product observation
    // before the admission preamble and capture below: pending holds,
    // a landed (confirmed) bound claim only clears its mark so the core
    // show acts once later, and a landed unbound seeded claim recovers
    // once here because no core tuple can ever name it.
    sample_marked_hidden_claims(state, me, store, &mut observed, &mut retained);
    // Retire owned fullscreen markers whose chrome the application already
    // restored before this tick's capture reads ownership metadata: metadata
    // only, exact-lifetime fenced, and never a geometry or style write.
    sweep_retire_restored_fullscreen(state, dir, &observed, &retained);
    publish_managed(state, me, &observed, &retained);
    ensure_workspace_assignments(state, me, &mut observed, &retained, areas);
    workspace_close_cleanup(state);
    // Bounded normal-level visibility/exception snapshots over the observation
    // just taken: managed visibility/cloak transitions and exception-lane
    // changes with reasons, deduplicated and throttled to one batched event
    // per second each. Steady ticks emit nothing; logging never affects
    // behavior. Opaque tokens only. Suspended ticks never sample here (the
    // loop returns before reconcile), so transitions inside suspension are
    // unsampled by design, never interpolated.
    stage_visibility(state, &observed, &retained, &skipped);
    stage_exceptions(state);
    if let Some(event) = flush_visibility(state) {
        log_json_at(&log_path, event);
    }
    if let Some(event) = flush_exceptions(state) {
        log_json_at(&log_path, event);
    }
    // Structured observer tick before Engine dispatch: full EnumWindows
    // success with the raw enumerated count and the managed (eligible,
    // allowlisted) count, including zero. A zero managed set is a completed
    // observation, not a failure: the Engine may answer Rejected for an empty
    // domain and the nonmoving proof must not require a layout plan.
    let enumerated = state.last_enumerated;
    let managed = observed.len();
    if state.trace {
        log_json_at(
            &log_path,
            serde_json::json!({
                "event": "observe",
                "tick": tick,
                "op": "reconcile",
                "enumerated": enumerated,
                "managed": managed,
            }),
        );
    }
    // One shared observation tick through the single world owner: the core
    // converges every monitor from this tick's screens plus window facts,
    // and the host diff applies every accepted reply with fresh proof.
    // Cache committed floats' live frames; intent persistence is core-owned.
    let foreground = crate::ffi::foreground_window();
    if let Some(reply) = super::world_tick::run_observation_tick(
        state,
        me,
        store,
        dir,
        &observed,
        &retained,
        areas,
        foreground,
        fulls,
        super::observation::sample_cursor(),
    ) {
        let correlation_str = correlation.as_str();
        super::capacity_floats::adopt_floats_from_reply(
            state,
            &reply,
            tick,
            correlation_str,
            &observed,
        );
    }
}

/// Sample hidden claims through the exact product observation, in place
/// via `retain`. Marked claims: pending (exact identity still visible)
/// keeps the mark untouched; an ambiguous read error also holds with the
/// mark retained for the next tick and never posts. Exact
/// destroyed/recycled retires the record here with no native writes; an
/// unbound record owns no membership to drop, a bound marked `Retired`
/// shares the verified queue below, and the existing workspace cleanup
/// later this tick owns any remaining membership drop. A landed
/// (confirmed) claim clears in memory - the product
/// observation already staged the ledger overlay clear - and then: a
/// bound claim (`member_tokens` holds the key) stays recovery-free so
/// the core show acts once; an unbound seeded claim has no token and can
/// never wait for a core tuple, so it recovers once through the ordinary
/// identity-safe product reveal. Clearing the in-memory mark before that
/// reveal is what makes it once-only: a failed reveal is never reposted
/// on a later tick. The unmarked failed-recovery residue that stays
/// behind is then polled only for exact lifetime-end retirement (the
/// product observation classifies a live unmarked claim unchanged and
/// never re-reveals it), so a destroyed/recycled HWND cannot stall
/// admission forever. A bound unmarked record is sampled only as a
/// candidate - its HWND left the raw inventory, or its stored member
/// tag no longer reads live (an absent/empty stored tag is unreadable
/// evidence and never opens the gate alone) - and the exact product
/// observation alone decides: only its `Retired` verdict (which has
/// already removed the ledger note) queues the verified close and
/// drops the membership here, before the admission preamble can
/// overwrite the key, so a same-process HWND reuse mints a fresh
/// lifetime instead of inheriting the old one. A bound marked record
/// whose exact observation returns `Retired` queues through the same
/// lane. Either queued verdict drops membership, reissues the token
/// map entry, and patches any matching observed/retained row (stamped
/// by this tick's earlier observation) to the fresh token, so the
/// closed token can never ride capture's live set or a later tick's
/// `token_for`. A bound unmarked claim with a matching live tag stays
/// outside the gate, so its steady tick opens no target process.
/// Anything retained keeps its durable residue for stop/restore.
pub(super) fn sample_marked_hidden_claims(
    state: &mut TileLoop,
    me: &ProcessIdentity,
    store: &LedgerStore,
    observed: &mut [ObservedWindow],
    retained: &mut [RetainedRow],
) {
    use crate::product_hide::sys::observe_uncertain_hide;
    let mut observe = |claim: &crate::model::WindowIdentity| {
        observe_uncertain_hide(store, me, claim).map_err(|e| e.to_string())
    };
    let mut reveal = |claim: &crate::model::WindowIdentity, minimized: bool| {
        crate::product_hide::sys::reveal_product_claim_to(store, me, claim, minimized)
            .map_err(|e| e.to_string())
    };
    sample_marked_hidden_claims_with(state, &mut observe, &mut reveal, observed, retained);
}

pub(super) fn sample_marked_hidden_claims_with<O, R>(
    state: &mut TileLoop,
    observe: &mut O,
    reveal: &mut R,
    observed: &mut [ObservedWindow],
    retained: &mut [RetainedRow],
) where
    O: FnMut(
        &crate::model::WindowIdentity,
    )
        -> std::result::Result<crate::product_hide::sys::UncertainHideObservation, String>,
    R: FnMut(
        &crate::model::WindowIdentity,
        bool,
    ) -> std::result::Result<crate::product_hide::ProductTeardown, String>,
{
    use crate::product_hide::ProductTeardown;
    use crate::product_hide::sys::UncertainHideObservation;
    let member_tokens = &state.member_tokens;
    let last_hwnds = &state.last_hwnds;
    let member_tags = &state.member_tags;
    let log_path = state.log_path.clone();
    let mut retired_bound: Vec<crate::native_guards::WindowKey> = Vec::new();
    state.hidden_claims.retain(|key, record| {
        if !record.claim.hide_uncertain {
            if member_tokens.contains_key(key) {
                // Cheap candidate gate, inside the retain: raw-inventory
                // absence, or a stored member tag that no longer reads
                // live. Both reads are inventory/property checks - no
                // process handle is acquired at the gate; only a
                // candidate reaches the exact observation.
                let absent = !last_hwnds.contains(&key.hwnd);
                let tag_mismatch = !absent
                    && member_tags.get(key).is_some_and(|stored| {
                        !stored.is_empty()
                            && !crate::native_guards::visible_lifetime_ok(
                                stored,
                                live_member_tag(key.hwnd).as_deref(),
                            )
                    });
                if !absent && !tag_mismatch {
                    return true;
                }
                // Candidate bound unmarked: the exact observation
                // decides. Only `Retired` drops the record (the
                // membership close/drop runs after the retain, while
                // homing is still known); pending, confirmed, and
                // ambiguous reads retain everything untouched.
                let retired = matches!(
                    observe(&record.claim),
                    Ok(UncertainHideObservation::Retired)
                );
                if retired {
                    retired_bound.push(key.clone());
                }
                return !retired;
            }
            // Unbound unmarked residue (a failed one-shot recovery kept
            // cleared): exact lifetime-end retirement only. The product
            // observation returns live unmarked claims unchanged, so
            // this never re-cancels, re-stages, or re-reveals.
            return !matches!(
                observe(&record.claim),
                Ok(UncertainHideObservation::Retired)
            );
        }
        match observe(&record.claim) {
            Err(_) | Ok(UncertainHideObservation::Pending) => true,
            Ok(UncertainHideObservation::Retired) => {
                if member_tokens.contains_key(key) {
                    retired_bound.push(key.clone());
                }
                false
            }
            Ok(UncertainHideObservation::Confirmed(confirmed)) => {
                let bound = member_tokens.contains_key(key);
                let iconic = record.iconic;
                record.claim = confirmed.clone();
                if bound {
                    return true;
                }
                let outcome = match reveal(&confirmed, iconic || confirmed.show.minimized) {
                    Ok(ProductTeardown::Revealed) => "revealed",
                    Ok(ProductTeardown::AlreadyVisible) => "already-visible",
                    Ok(ProductTeardown::Retired) => "retired",
                    Ok(ProductTeardown::Uncertain) => "uncertain",
                    Err(message) if message.starts_with("absent:") => "retired",
                    Err(message) if message.starts_with("uncertain:") => "uncertain",
                    Err(_) => "refused",
                };
                log_json_at(
                    &log_path,
                    serde_json::json!({
                        "event": "startup-claim-recovery",
                        "outcome": outcome,
                    }),
                );
                // Retain only a failed recovery (uncertain/refused):
                // every settled teardown drops the record.
                outcome == "uncertain" || outcome == "refused"
            }
        }
    });
    // Retirement here runs after enumeration stamped this tick's tokens:
    // reissue and patch both slices or a recycled handle inherits the identity.
    // Retired bound keys (unmarked candidates and marked `Retired`
    // alike) close and drop here, before the admission preamble below
    // can overwrite the key or re-admit a recycled generation as the
    // old identity. The verified-close queue re-checks the stored tag
    // and reads live-time homing while membership still stands; only
    // its queued verdict drops, reissues the token map, and patches
    // this tick's rows (no pending-map re-read, so a stale entry can
    // never false-positive). A refused queue (tag still live,
    // tagless, or unhomed) keeps membership for the existing
    // assignment/cleanup lanes - no close is inferred from empty or
    // unreadable evidence, for this key or any other. Reissue runs on
    // every queued verdict, including when no row matches, so a later
    // tick's `token_for` can never hand the closed token out again.
    for key in retired_bound {
        if !super::assignments::queue_verified_close(state, &key) {
            continue;
        }
        let old_token = &state.member_tokens[&key];
        let fresh_token = state.tokens.reissue(key.hwnd, &key.creation);
        for window in observed.iter_mut() {
            if window.hwnd == key.hwnd
                && window.identity.pid == key.pid
                && window.identity.process_creation == key.creation
                && window.token == *old_token
            {
                window.token = fresh_token.clone();
            }
        }
        for row in retained.iter_mut() {
            if row.key == key && row.token == *old_token {
                row.token = fresh_token.clone();
            }
        }
        drop_member_state(state, &key);
    }
}

/// Narrow observation lane for an unmanageable fullscreen foreground: one
/// observation through the same world owner, with no other effects.
///
/// The unmanageable foreground window itself is unmanaged (never admitted,
/// never homed), so the core authorizes no frame for it; observation-only
/// reports emit no focus effects. Unknown foreground (`0`) refuses with no
/// planning: fail closed to full suspension upstream.
pub(super) fn reconcile_limited_tick(
    state: &mut TileLoop,
    me: &ProcessIdentity,
    store: &LedgerStore,
    dir: &Path,
    fulls: &[Rect],
    areas: &[MonitorArea],
    foreground_hw: u64,
) {
    if foreground_hw == 0 {
        return;
    }
    let _cost_span = super::trace::cost_span(super::trace::CostBucket::Reconcile);
    state.tick += 1;
    let tick = state.tick;
    let mut skipped: Vec<(String, String)> = Vec::new();
    let mut retained: Vec<RetainedRow> = Vec::new();
    let log_path = state.log_path.clone();
    let Some(observed) = state.observe(me, fulls, &mut skipped, &mut retained) else {
        log_json_at(
            &log_path,
            serde_json::json!({"event":"tick-skip","tick":tick,"cause":"enum-failed"}),
        );
        return;
    };
    let _ = super::world_tick::run_observation_tick(
        state,
        me,
        store,
        dir,
        &observed,
        &retained,
        areas,
        foreground_hw,
        fulls,
        // Focused fullscreen game: geometry for other windows converges,
        // but no cursor work runs here (no sampling, no overlay reads).
        // Core derives suspension from the foreground facts; the adapter
        // no longer blanks presentation.
        None,
    );
}

#[cfg(test)]
mod marked_sampling_tests {
    use super::*;
    use crate::product_hide::ProductTeardown;
    use crate::product_hide::sys::UncertainHideObservation;
    use std::cell::RefCell;

    fn test_state() -> TileLoop {
        super::super::rmax03_adapter_tests::test_state()
    }

    fn key(hwnd: u64) -> crate::native_guards::WindowKey {
        crate::native_guards::WindowKey {
            hwnd,
            pid: 4242,
            creation: "proc-creation".to_owned(),
        }
    }

    fn marked(hwnd: u64, minimized: bool, iconic: bool) -> HiddenRecord {
        HiddenRecord {
            claim: crate::model::WindowIdentity {
                hwnd,
                process: crate::model::ProcessIdentity {
                    pid: 4242,
                    process_creation: "proc-creation".to_owned(),
                    user_sid: "S-1-5-21-1000".to_owned(),
                    session_id: 1,
                    exe_path: "C:\\Apps\\app.exe".to_owned(),
                },
                tag: "abcdef0123456789".to_owned(),
                kind: crate::model::WindowClaimKind::Product,
                show: crate::model::WindowShowState {
                    minimized,
                    maximized: false,
                },
                hide_uncertain: true,
            },
            iconic,
        }
    }

    fn confirmed_claim(claim: &crate::model::WindowIdentity) -> crate::model::WindowIdentity {
        let mut cleared = claim.clone();
        cleared.hide_uncertain = false;
        cleared
    }

    #[test]
    fn pending_holds_the_mark_and_never_reveals() {
        let mut state = test_state();
        state
            .hidden_claims
            .insert(key(8001), marked(8001, false, false));
        let mut unmarked = marked(8002, false, false);
        unmarked.claim.hide_uncertain = false;
        state.hidden_claims.insert(key(8002), unmarked);
        state
            .member_tokens
            .insert(key(8002), "w-bound-unmarked".to_owned());
        // Present in the raw inventory with no stored-tag mismatch
        // proof (synthetic fixture): the candidate gate stays closed.
        state.last_hwnds.insert(8002);
        let observed: RefCell<Vec<u64>> = RefCell::new(Vec::new());
        let reveals: RefCell<Vec<u64>> = RefCell::new(Vec::new());
        let mut observe = |claim: &crate::model::WindowIdentity| {
            observed.borrow_mut().push(claim.hwnd);
            Ok(UncertainHideObservation::Pending)
        };
        let mut reveal = |claim: &crate::model::WindowIdentity, _minimized: bool| {
            reveals.borrow_mut().push(claim.hwnd);
            Ok(ProductTeardown::Revealed)
        };
        sample_marked_hidden_claims_with(&mut state, &mut observe, &mut reveal, &mut [], &mut []);

        assert_eq!(
            *observed.borrow(),
            vec![8001],
            "a bound unmarked record inside the inventory is not sampled"
        );
        assert!(reveals.borrow().is_empty(), "pending never posts a reveal");
        assert!(
            state.hidden_claims[&key(8001)].claim.hide_uncertain,
            "pending keeps the durable mark in memory"
        );
    }

    #[test]
    fn bound_confirmed_clears_without_recovery() {
        let mut state = test_state();
        let bound = key(8003);
        state
            .member_tokens
            .insert(bound.clone(), "w-bound".to_owned());
        state
            .hidden_claims
            .insert(bound.clone(), marked(8003, false, false));
        let reveals: RefCell<Vec<u64>> = RefCell::new(Vec::new());
        let mut observe = |claim: &crate::model::WindowIdentity| {
            Ok(UncertainHideObservation::Confirmed(confirmed_claim(claim)))
        };
        let mut reveal = |claim: &crate::model::WindowIdentity, _minimized: bool| {
            reveals.borrow_mut().push(claim.hwnd);
            Ok(ProductTeardown::Revealed)
        };
        sample_marked_hidden_claims_with(&mut state, &mut observe, &mut reveal, &mut [], &mut []);

        assert!(
            reveals.borrow().is_empty(),
            "a bound claim waits for the core show, which acts once"
        );
        assert!(
            !state.hidden_claims[&bound].claim.hide_uncertain,
            "confirmed clears the in-memory mark"
        );
        assert!(
            state.member_tokens.contains_key(&bound),
            "membership is untouched by sampling"
        );
    }

    #[test]
    fn unbound_confirmed_recovers_once_and_failure_never_reposts() {
        let mut state = test_state();
        // 8004 fails its one reveal; 8005 succeeds. Neither is bound.
        state
            .hidden_claims
            .insert(key(8004), marked(8004, false, false));
        state
            .hidden_claims
            .insert(key(8005), marked(8005, false, true));
        let calls: RefCell<Vec<(u64, bool)>> = RefCell::new(Vec::new());
        let mut observe = |claim: &crate::model::WindowIdentity| {
            if claim.hide_uncertain {
                Ok(UncertainHideObservation::Confirmed(confirmed_claim(claim)))
            } else {
                Ok(UncertainHideObservation::Pending)
            }
        };
        let mut reveal = |claim: &crate::model::WindowIdentity, minimized: bool| {
            calls.borrow_mut().push((claim.hwnd, minimized));
            if claim.hwnd == 8004 {
                Err("uncertain: reveal readback".to_owned())
            } else {
                Ok(ProductTeardown::Revealed)
            }
        };
        sample_marked_hidden_claims_with(&mut state, &mut observe, &mut reveal, &mut [], &mut []);

        assert_eq!(
            *calls.borrow(),
            vec![(8004, false), (8005, true)],
            "each unbound claim posts once, iconic riding the minimized preimage"
        );
        assert!(
            !state.hidden_claims.contains_key(&key(8005)),
            "a revealed seeded claim leaves the table"
        );
        let retained = state
            .hidden_claims
            .get(&key(8004))
            .expect("a failed recovery retains the claim for stop/restore");
        assert!(
            !retained.claim.hide_uncertain,
            "the cleared mark is what prevents any later repost"
        );
        sample_marked_hidden_claims_with(&mut state, &mut observe, &mut reveal, &mut [], &mut []);

        assert_eq!(
            calls.borrow().len(),
            2,
            "a later tick never reposts the failed recovery"
        );
    }

    #[test]
    fn failed_once_residue_retires_when_the_lifetime_ends() {
        let mut state = test_state();
        state
            .hidden_claims
            .insert(key(8007), marked(8007, false, false));
        let mut bound_unmarked = marked(8009, false, false);
        bound_unmarked.claim.hide_uncertain = false;
        state.hidden_claims.insert(key(8009), bound_unmarked);
        state
            .member_tokens
            .insert(key(8009), "w-bound-unmarked".to_owned());
        // Inside the raw inventory: the candidate gate stays closed
        // for the whole test, steady ticks included.
        state.last_hwnds.insert(8009);
        let ended: RefCell<bool> = RefCell::new(false);
        let observed: RefCell<Vec<u64>> = RefCell::new(Vec::new());
        let reveals: RefCell<Vec<u64>> = RefCell::new(Vec::new());
        let mut observe = |claim: &crate::model::WindowIdentity| {
            observed.borrow_mut().push(claim.hwnd);
            if *ended.borrow() {
                Ok(UncertainHideObservation::Retired)
            } else if claim.hide_uncertain {
                Ok(UncertainHideObservation::Confirmed(confirmed_claim(claim)))
            } else {
                Ok(UncertainHideObservation::Pending)
            }
        };
        let mut reveal = |claim: &crate::model::WindowIdentity, _minimized: bool| {
            reveals.borrow_mut().push(claim.hwnd);
            Err("uncertain: reveal readback".to_owned())
        };
        sample_marked_hidden_claims_with(&mut state, &mut observe, &mut reveal, &mut [], &mut []);

        assert_eq!(
            *reveals.borrow(),
            vec![8007],
            "the one recovery attempt posts"
        );
        assert!(
            state.hidden_claims.contains_key(&key(8007)),
            "a failed recovery retains the unmarked residue"
        );
        *ended.borrow_mut() = true;
        sample_marked_hidden_claims_with(&mut state, &mut observe, &mut reveal, &mut [], &mut []);

        assert_eq!(
            *reveals.borrow(),
            vec![8007],
            "lifetime-end retirement never reposts the reveal"
        );
        assert!(
            !state.hidden_claims.contains_key(&key(8007)),
            "destroyed/recycled residue drops so the HWND cannot stall"
        );
        assert!(
            !observed.borrow().contains(&8009),
            "an in-inventory bound unmarked record is never sampled"
        );
        assert!(
            state.hidden_claims.contains_key(&key(8009)),
            "an in-inventory bound unmarked record is untouched"
        );
    }

    #[test]
    fn retired_drops_the_record_without_a_reveal() {
        let mut state = test_state();
        let bound = key(8006);
        state
            .member_tokens
            .insert(bound.clone(), "w-retired".to_owned());
        state
            .hidden_claims
            .insert(bound.clone(), marked(8006, false, false));
        let reveals: RefCell<Vec<u64>> = RefCell::new(Vec::new());
        let mut observe =
            |_claim: &crate::model::WindowIdentity| Ok(UncertainHideObservation::Retired);
        let mut reveal = |claim: &crate::model::WindowIdentity, _minimized: bool| {
            reveals.borrow_mut().push(claim.hwnd);
            Ok(ProductTeardown::Revealed)
        };
        sample_marked_hidden_claims_with(&mut state, &mut observe, &mut reveal, &mut [], &mut []);

        assert!(reveals.borrow().is_empty(), "retirement writes nothing");
        assert!(
            !state.hidden_claims.contains_key(&bound),
            "destroyed/recycled drops the record"
        );
        assert!(
            state.member_tokens.contains_key(&bound),
            "membership drops through the existing workspace cleanup lane"
        );
    }
}
