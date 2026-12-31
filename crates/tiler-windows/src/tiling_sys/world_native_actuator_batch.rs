#![forbid(unsafe_code)]
//! Batch visibility orchestration for [`LiveNative`](super::LiveNative):
//! the batch hide and reveal settle lanes with their fresh per-post gate,
//! and the staged view-switch departures and arrivals built on them.
//! Serial hide and reveal admission stays in the actuator sibling.

use super::super::HiddenRecord;
use super::super::visibility_diag::RevealRecord;
use super::super::world_diff::BatchVisibilityError;
use super::actuator::allow_project_topmost_hide;
use super::{AdmitOutcome, LiveNative, NativeOps, NativePrimitives};
use crate::model::ProcessIdentity;
use crate::native_guards::WindowKey;
use crate::product_hide::sys::{
    BatchGateCheck, BatchGateVerdict, BatchHideContext, BatchHideOutcome, BatchHideRequest,
    BatchRevealContext, BatchRevealOutcome, BatchRevealRequest, CandidateStatus, VisibilityMode,
    classify_claimed_for_hide,
};
use tiler_core::geometry::Rect;

impl<'a> LiveNative<'a> {
    /// Batch hide settle: run the serial commit fences per item
    /// ([`Self::commit_hide_with`] prepare half), then ONE durable
    /// product batch phase with a fresh per-post gate, then settle
    /// cache state per outcome exactly like the serial commit. Results
    /// are indexed to `inputs`: `Ok(true)` committed (or the original
    /// unconfirmed post still outstanding), `Ok(false)` proven
    /// refusal/absent, `Err(Failed)` ambiguous. The gate re-verifies, for
    /// every imminent post and in order: hook-pending,
    /// scope/hosted admission, full identity, the stored member-tag
    /// lifetime, and the product nonce-aware claimed classification -
    /// so an admitted claim whose live facts drifted between prepare
    /// and post never posts.
    pub(super) fn batch_hide_settle(
        &mut self,
        inputs: Vec<BatchHideInput>,
    ) -> Vec<Result<bool, BatchVisibilityError>> {
        let _cost_span = super::super::trace::cost_span(super::super::trace::CostBucket::HideBatch);
        let mut results: Vec<Option<Result<bool, BatchVisibilityError>>> = vec![None; inputs.len()];
        struct Prepared {
            index: usize,
            key: WindowKey,
            iconic: bool,
            seed_frame: Option<Rect>,
            request: BatchHideRequest,
        }
        let mut prepared: Vec<Prepared> = Vec::new();
        for (index, input) in inputs.iter().enumerate() {
            let _cost_span =
                super::super::trace::cost_span(super::super::trace::CostBucket::HidePrepare);
            let key = &input.key;
            let expected = &input.expected;
            if let Err(outcome) = self.admit_gates(key, expected) {
                results[index] = Some(match outcome {
                    AdmitOutcome::Refused | AdmitOutcome::OriginVanished => Ok(false),
                    AdmitOutcome::Uncertain | AdmitOutcome::IdentityChanged => {
                        Err(BatchVisibilityError::Failed)
                    }
                });
                continue;
            }
            if !self.identity_ok(key, expected) {
                results[index] = Some(Err(BatchVisibilityError::Failed));
                continue;
            }
            let existing = self.hidden_claims.get(key).cloned();
            if existing
                .as_ref()
                .is_some_and(|record| record.claim.hide_uncertain)
            {
                // Original post still outstanding: no repost, no seed.
                results[index] = Some(Ok(true));
                continue;
            }
            let seed_frame = (self.prims.observe)(key.hwnd, self.me, self.fulls, &mut self.tokens)
                .ok()
                .filter(|w| {
                    w.hwnd == key.hwnd
                        && w.identity.pid == key.pid
                        && w.identity.process_creation == key.creation
                })
                .map(|w| w.visible);
            let claim = match existing {
                Some(record) => record.claim,
                None => {
                    let stored = self.stored_tag(key).unwrap_or_default().to_owned();
                    let Some(topmost) = (self.prims.read_topmost)(key.hwnd) else {
                        results[index] = Some(Ok(false));
                        continue;
                    };
                    let allow_topmost =
                        allow_project_topmost_hide(self.dir, key, self.stored_tag(key), topmost);
                    match (self.prims.admit)(key.hwnd, self.me, expected, &stored, allow_topmost) {
                        Ok(claim) => claim,
                        Err(outcome) => {
                            results[index] = Some(match outcome {
                                AdmitOutcome::Refused | AdmitOutcome::OriginVanished => Ok(false),
                                AdmitOutcome::Uncertain | AdmitOutcome::IdentityChanged => {
                                    Err(BatchVisibilityError::Failed)
                                }
                            });
                            continue;
                        }
                    }
                }
            };
            prepared.push(Prepared {
                index,
                key: key.clone(),
                iconic: input.iconic,
                seed_frame,
                request: BatchHideRequest {
                    claim,
                    mode: input.mode,
                },
            });
        }
        if !prepared.is_empty() {
            let requests: Vec<BatchHideRequest> =
                prepared.iter().map(|prep| prep.request.clone()).collect();
            let prims = self.prims;
            let (store, me, dir) = (self.store, self.me, self.dir);
            let fallback_hwnds: Vec<u64> = inputs
                .iter()
                .filter(|input| input.fallback)
                .map(|input| input.key.hwnd)
                .collect();
            // The fallback veto's fresh observe needs the token map
            // behind interior mutability for the gate's shared Fn;
            // the taken map rides the cell for the phase and is
            // restored untouched afterwards.
            let tokens_cell = std::cell::RefCell::new(std::mem::take(&mut self.tokens));
            let waiter_arc = self.vis_waiter.clone();
            let outcomes = {
                let gate = batch_gate(
                    prims,
                    me,
                    dir,
                    self.scope,
                    self.scope_hosts,
                    self.member_tags,
                    self.member_identity,
                    &fallback_hwnds,
                    self.fulls,
                    Some(&tokens_cell),
                );
                let mut ctx = BatchHideContext::new(dir);
                ctx.gate = Some(&gate);
                ctx.waiter = waiter_arc.as_deref();
                ctx.sink = if self.trace {
                    Some(&mut self.vis_posts)
                } else {
                    None
                };
                (prims.batch_hide_claims)(store, me, &requests, ctx)
            };
            self.tokens = tokens_cell.into_inner();
            for (prep, outcome) in prepared.iter().zip(outcomes) {
                results[prep.index] = Some(match outcome {
                    BatchHideOutcome::HookPending => Err(BatchVisibilityError::Interrupted),
                    BatchHideOutcome::Confirmed(claim) | BatchHideOutcome::Pending(claim) => {
                        self.hidden_claims.insert(
                            prep.key.clone(),
                            HiddenRecord {
                                claim,
                                iconic: prep.iconic,
                            },
                        );
                        if let Some(frame) = prep.seed_frame {
                            self.hidden_seeds.push((prep.key.clone(), frame));
                        }
                        Ok(true)
                    }
                    BatchHideOutcome::AlreadyPending(claim) => {
                        self.hidden_claims.insert(
                            prep.key.clone(),
                            HiddenRecord {
                                claim,
                                iconic: prep.iconic,
                            },
                        );
                        if let Some(frame) = prep.seed_frame {
                            self.hidden_seeds.push((prep.key.clone(), frame));
                        }
                        Ok(true)
                    }
                    BatchHideOutcome::Uncertain(claim) => {
                        if claim.hide_uncertain {
                            self.hidden_claims.insert(
                                prep.key.clone(),
                                HiddenRecord {
                                    claim,
                                    iconic: prep.iconic,
                                },
                            );
                            if let Some(frame) = prep.seed_frame {
                                self.hidden_seeds.push((prep.key.clone(), frame));
                            }
                        }
                        Err(BatchVisibilityError::Failed)
                    }
                    BatchHideOutcome::PostFailed | BatchHideOutcome::Refused(_) => Ok(false),
                    BatchHideOutcome::Absent => {
                        // Proven lifetime end: the durable row was
                        // retired by the batch, so the in-session
                        // claim for the dead window retires with it.
                        self.hidden_claims.remove(&prep.key);
                        Ok(false)
                    }
                });
            }
        }
        results
            .into_iter()
            .map(|result| result.unwrap_or(Err(BatchVisibilityError::Failed)))
            .collect()
    }

    /// Batch reveal settle: identity precheck and the
    /// still-unconfirmed-visible hold run per item exactly like
    /// [`Self::commit_reveal_with`], then ONE durable product batch
    /// phase with a fresh per-post gate (hook-pending, identity, claim
    /// shape - scope/hosted exempt, mirroring the serial reveal).
    /// Every record item pushes its genuine reveal record in input
    /// order; shown/retired items retire the claim_cache entry here.
    pub(super) fn batch_reveal_settle(
        &mut self,
        inputs: Vec<BatchRevealInput>,
        nonactivating: bool,
    ) -> Vec<BatchRevealSettle> {
        let _cost_span = super::super::trace::cost_span(super::super::trace::CostBucket::HideBatch);
        let mut settles: Vec<Option<BatchRevealSettle>> = vec![None; inputs.len()];
        let mut records: Vec<Option<(&'static str, Option<&'static str>)>> =
            vec![None; inputs.len()];
        let mut requests: Vec<BatchRevealRequest> = Vec::new();
        let mut req_indices: Vec<usize> = Vec::new();
        for (index, input) in inputs.iter().enumerate() {
            let key = &input.key;
            let record = &input.record;
            if !self.identity_ok(key, &input.expected) {
                settles[index] = Some(BatchRevealSettle::IdentityStale);
                records[index] = Some(("refused", Some("identity-stale")));
                continue;
            }
            if record.claim.hide_uncertain
                && crate::model::valid_claim_tag(&record.claim.tag)
                && record.claim.hwnd == key.hwnd
                && record.claim.process.pid == key.pid
                && record.claim.process.process_creation == key.creation
                && self.lifetime_ok(key)
                && (self.prims.is_visible)(key.hwnd)
            {
                settles[index] = Some(BatchRevealSettle::Uncertain);
                records[index] = Some(("uncertain", Some("reveal-uncertain")));
                continue;
            }
            let iconic = record.iconic || (self.prims.is_iconic)(key.hwnd);
            requests.push(BatchRevealRequest {
                claim: record.claim.clone(),
                minimized: iconic,
            });
            req_indices.push(index);
        }
        if !requests.is_empty() {
            let prims = self.prims;
            let (store, me, dir) = (self.store, self.me, self.dir);
            let gate = batch_gate(
                prims,
                me,
                dir,
                self.scope,
                self.scope_hosts,
                self.member_tags,
                self.member_identity,
                &[],
                &[],
                None,
            );
            let mode = if nonactivating {
                VisibilityMode::NonactivatingPos
            } else {
                VisibilityMode::PumpedShowAsync
            };
            let waiter_arc = self.vis_waiter.clone();
            let ctx = BatchRevealContext {
                mode,
                gate: Some(&gate),
                waiter: waiter_arc.as_deref(),
                sink: if self.trace {
                    Some(&mut self.vis_posts)
                } else {
                    None
                },
            };
            let outcomes = (prims.batch_reveal_claims)(store, me, &requests, ctx);
            for (index, outcome) in req_indices.iter().zip(outcomes) {
                let (settle, record) = match outcome {
                    BatchRevealOutcome::Revealed(_) | BatchRevealOutcome::AlreadyVisible(_) => {
                        (BatchRevealSettle::Shown, ("revealed", None))
                    }
                    BatchRevealOutcome::Retired(_) => {
                        (BatchRevealSettle::Retired, ("retired", Some("absent")))
                    }
                    BatchRevealOutcome::PostFailed(_) => (
                        BatchRevealSettle::Refused,
                        ("refused", Some("reveal-refused")),
                    ),
                    BatchRevealOutcome::PendingHold(_) | BatchRevealOutcome::Uncertain(_) => (
                        BatchRevealSettle::Uncertain,
                        ("uncertain", Some("reveal-uncertain")),
                    ),
                    BatchRevealOutcome::HookPending(_) => (
                        BatchRevealSettle::HookInterrupted,
                        ("uncertain", Some("reveal-uncertain")),
                    ),
                };
                settles[*index] = Some(settle);
                records[*index] = Some(record);
            }
        }
        for (index, input) in inputs.iter().enumerate() {
            if let Some((outcome, detail)) = records[index] {
                self.reveals.push(RevealRecord {
                    token: self.member_tokens.get(&input.key).cloned(),
                    outcome,
                    detail,
                    phase: None,
                    mono_ms: super::super::trace::log_mono_ms(),
                });
            }
            if matches!(
                settles[index],
                Some(BatchRevealSettle::Shown | BatchRevealSettle::Retired)
            ) {
                self.hidden_claims.remove(&input.key);
            }
        }
        settles
            .into_iter()
            .map(|settle| settle.unwrap_or(BatchRevealSettle::Uncertain))
            .collect()
    }

    /// Staged hide-only half of [`Self::switch_view_inner`]: commits
    /// leaving-window hides through the same lane without revealing
    /// arrivals, recording the same-pass nonactivating departure record
    /// for the focus lane. Returns `(ambiguous, refused)`; the caller maps
    /// it to the `Result` shape and re-reads proof instead of trusting the
    /// setter booleans.
    fn hide_departures(
        &mut self,
        output: &str,
        logical: &str,
        nonactivating: bool,
    ) -> (bool, bool) {
        let mut leaving: Vec<(String, WindowKey, ProcessIdentity)> = self
            .core_homing
            .iter()
            .filter(|(_, (member_out, ws))| member_out == output && ws != logical)
            .filter_map(|(token, _)| {
                let key = self.key_of(token)?;
                if self.sticky_of(&key) || self.committed_hidden(&key) {
                    return None;
                }
                let identity = self.member_identity.get(&key).cloned()?;
                Some((token.clone(), key, identity))
            })
            .collect();
        // Deterministic phase order (was map iteration order): token
        // order, one batch phase, every post same-mode.
        leaving.sort_by(|left, right| left.0.cmp(&right.0));
        // Same-pass departure record for the focus lane: only the entry
        // foreground hidden by this nonactivating switch, only on a
        // successful commit that still reads invisible. Pumped switches
        // never record.
        let entry_fg = nonactivating.then(|| (self.prims.foreground)());
        let mode = if nonactivating {
            VisibilityMode::NonactivatingPos
        } else {
            VisibilityMode::PumpedShowAsync
        };
        let inputs: Vec<BatchHideInput> = leaving
            .iter()
            .map(|(_token, key, expected)| {
                let iconic = (self.prims.is_iconic)(key.hwnd);
                BatchHideInput {
                    key: key.clone(),
                    expected: expected.clone(),
                    iconic,
                    fallback: false,
                    mode,
                }
            })
            .collect();
        let results = self.batch_hide_settle(inputs);
        let mut ambiguous = false;
        let mut refused = false;
        for ((_token, key, expected), result) in leaving.iter().zip(results) {
            match result {
                Err(BatchVisibilityError::Interrupted) => {
                    ambiguous = true;
                }
                Ok(true) => {
                    if nonactivating
                        && Some(key.hwnd) == entry_fg
                        && !(self.prims.is_visible)(key.hwnd)
                    {
                        self.na_hidden_departure = Some((key.clone(), expected.clone()));
                    }
                }
                Ok(false) => {
                    refused = true;
                }
                Err(BatchVisibilityError::Failed) => {
                    ambiguous = true;
                }
            }
        }
        (ambiguous, refused)
    }

    /// Staged reveal-only half of [`Self::switch_view_inner`]: commits
    /// entering-window reveals through the same lane without hiding
    /// departures. Returns the same `(ambiguous, refused)` outcome shape as
    /// [`Self::hide_departures`]; the caller re-reads arrival proof instead
    /// of trusting the setter booleans.
    fn reveal_entering(
        &mut self,
        output: &str,
        logical: &str,
        nonactivating: bool,
    ) -> (bool, bool) {
        let mut entering: Vec<(String, WindowKey, ProcessIdentity, HiddenRecord)> = self
            .core_homing
            .iter()
            .filter(|(_, (member_out, ws))| member_out == output && ws == logical)
            .filter_map(|(token, _)| {
                let key = self.key_of(token)?;
                let record = self.hidden_claims.get(&key).cloned()?;
                let identity = self.member_identity.get(&key).cloned()?;
                Some((token.clone(), key, identity, record))
            })
            .collect();
        // Deterministic phase order (was map iteration order): token
        // order, one batch phase.
        entering.sort_by(|left, right| left.0.cmp(&right.0));
        let inputs: Vec<BatchRevealInput> = entering
            .iter()
            .map(|(_token, key, expected, record)| BatchRevealInput {
                key: key.clone(),
                expected: expected.clone(),
                record: record.clone(),
            })
            .collect();
        let settles = self.batch_reveal_settle(inputs, nonactivating);
        let mut ambiguous = false;
        let mut refused = false;
        for settle in settles {
            match settle {
                BatchRevealSettle::Shown | BatchRevealSettle::Retired => {}
                BatchRevealSettle::Refused => {
                    refused = true;
                }
                BatchRevealSettle::IdentityStale
                | BatchRevealSettle::Uncertain
                | BatchRevealSettle::HookInterrupted => {
                    ambiguous = true;
                }
            }
        }
        (ambiguous, refused)
    }

    /// Shared view-batch core; only the hide/reveal lane differs.
    /// Full native view proof still gates the caller exactly as before.
    pub(super) fn switch_view_inner(
        &mut self,
        output: &str,
        logical: &str,
        nonactivating: bool,
    ) -> Result<bool, ()> {
        if (self.prims.hook_pending)() {
            return Err(());
        }
        if !self
            .core_rings
            .get(output)
            .is_some_and(|ring| ring.iter().any(|id| id == logical))
        {
            return Ok(false);
        }
        if self
            .proven_views
            .get(output)
            .is_some_and(|view| view == logical)
            && self.read_view(output).as_deref() == Some(logical)
        {
            return Ok(true);
        }
        let (hide_ambiguous, hide_refused) = self.hide_departures(output, logical, nonactivating);
        let (reveal_ambiguous, reveal_refused) =
            self.reveal_entering(output, logical, nonactivating);
        if hide_ambiguous || reveal_ambiguous {
            return Err(());
        }
        if hide_refused || reveal_refused {
            return Ok(false);
        }
        Ok(true)
    }
}

/// Fresh per-post gate shared by the batch hide and reveal lanes.
/// Runs immediately before each post with the product's fresh
/// snapshot already in hand, after the bulk ledger commit. Order:
/// pending hook edges (Uncertain, never post into racing input),
/// exact identity, then by lane - hide: scope/hosted admission,
/// stored member-tag lifetime, the product nonce-aware claimed
/// classification and, for fallback-authority items only, the live
/// fullscreen-foreground veto rechecked here (never the caller's
/// decision-time sample); reveal: identity only (scope/hosted
/// exempt, exactly like the serial reveal).
/// Readable mismatches refuse; unreadable facts stay uncertain.
#[allow(clippy::too_many_arguments)]
fn batch_gate<'a>(
    prims: NativePrimitives,
    me: &'a ProcessIdentity,
    dir: &'a std::path::Path,
    scope: &'a [String],
    hosts: &'a [super::super::ScopeHostChild],
    member_tags: &'a std::collections::BTreeMap<WindowKey, String>,
    member_identity: &'a std::collections::BTreeMap<WindowKey, ProcessIdentity>,
    fallback_hwnds: &'a [u64],
    fulls: &'a [Rect],
    tokens: Option<&'a std::cell::RefCell<super::super::TokenMap>>,
) -> impl Fn(&BatchGateCheck) -> BatchGateVerdict + 'a {
    move |check: &BatchGateCheck| -> BatchGateVerdict {
        let _cost_span = super::super::trace::cost_span(super::super::trace::CostBucket::HideGate);
        if (prims.hook_pending)() {
            return BatchGateVerdict::HookPending;
        }
        let key = WindowKey {
            hwnd: check.hwnd,
            pid: check.claim.process.pid,
            creation: check.claim.process.process_creation.clone(),
        };
        let Some(expected) = member_identity.get(&key) else {
            return BatchGateVerdict::Refuse;
        };
        match gate_identity(prims, me, &key, expected) {
            Some(true) => {}
            Some(false) => return BatchGateVerdict::Refuse,
            None => return BatchGateVerdict::Uncertain,
        }
        if !check.hide {
            // Reveal lane: identity (above) is the whole gate, exactly
            // like the serial reveal - the stored claim itself is the
            // proof object and no fresh style/tag fact may veto it.
            return BatchGateVerdict::Allow;
        }
        if !crate::tiling::scope_allows(scope, &check.claim.process.exe_path) {
            return BatchGateVerdict::Refuse;
        }
        if !super::super::inspection::hosted_gate_allows(
            &check.claim.process.exe_path,
            check.hwnd,
            check.claim.process.pid,
            hosts,
        ) {
            return BatchGateVerdict::Refuse;
        }
        let Some(stored) = member_tags.get(&key) else {
            return BatchGateVerdict::Uncertain;
        };
        let live_tag = (prims.member_tag)(check.hwnd);
        if !crate::native_guards::visible_lifetime_ok(stored, live_tag.as_deref()) {
            return BatchGateVerdict::Refuse;
        }
        let Some(topmost) = (prims.read_topmost)(check.hwnd) else {
            return BatchGateVerdict::Uncertain;
        };
        let allow_topmost = allow_project_topmost_hide(dir, &key, Some(stored), topmost);
        match classify_claimed_for_hide(check.hwnd, me, check.claim, allow_topmost) {
            CandidateStatus::Admissible(_) | CandidateStatus::Retained(_) => {
                // Fallback authority (no proven foreground owns this
                // hide): recheck the fullscreen-foreground veto at
                // post time - the same fail-closed veto the serial
                // lane sampled immediately before its hide call,
                // never the decision-time sample alone.
                if fallback_hwnds.contains(&check.hwnd) {
                    let fg = (prims.foreground)();
                    if fg != 0 && fg != check.hwnd {
                        let vetoed = match tokens {
                            Some(cell) => {
                                match (prims.observe)(fg, me, fulls, &mut cell.borrow_mut()) {
                                    Ok(w) => w.facts.captionless_fullscreen,
                                    Err(_) => true,
                                }
                            }
                            None => true,
                        };
                        if vetoed {
                            return BatchGateVerdict::Refuse;
                        }
                    }
                }
                BatchGateVerdict::Allow
            }
            CandidateStatus::Refused(_) | CandidateStatus::Absent => BatchGateVerdict::Refuse,
            CandidateStatus::Uncertain => BatchGateVerdict::Uncertain,
        }
    }
}

/// One batch-hide input after token resolution: the exact lifetime,
/// its expected identity, the iconic preimage, and the per-item post
/// mode (bystander nonactivating vs live-foreground pumped).
pub(super) struct BatchHideInput {
    pub(super) key: WindowKey,
    pub(super) expected: ProcessIdentity,
    pub(super) iconic: bool,
    /// Fallback-authority hide: the fullscreen-foreground veto is
    /// rechecked in the live post gate (after the bulk ledger commit),
    /// not only at the caller's decision time.
    pub(super) fallback: bool,
    pub(super) mode: VisibilityMode,
}

/// One batch-reveal input after token resolution, carrying the exact
/// committed claim record the reveal settles against.
pub(super) struct BatchRevealInput {
    pub(super) key: WindowKey,
    pub(super) expected: ProcessIdentity,
    pub(super) record: HiddenRecord,
}

/// Per-item reveal settle class, mirroring the serial
/// `commit_reveal_with` outcome vocabulary without its error channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum BatchRevealSettle {
    Shown,
    Retired,
    /// Pre-post hook interruption; the claim stays committed.
    HookInterrupted,
    /// Definite product post refusal: the serial lane settled this
    /// `Ok(false)` with a refused record, never as ambiguous.
    Refused,
    IdentityStale,
    Uncertain,
}

/// Gate-time identity proof with the unreadable/mismatch distinction
/// the serial boolean [`LiveNative::identity_ok`] folds away: `Some(true)`
/// proven, `Some(false)` readable mismatch, `None` unreadable.
fn gate_identity(
    prims: NativePrimitives,
    me: &ProcessIdentity,
    key: &WindowKey,
    expected: &ProcessIdentity,
) -> Option<bool> {
    let _cost_span = super::super::trace::cost_span(super::super::trace::CostBucket::HideProcess);
    if key.pid != expected.pid || key.creation != expected.process_creation {
        return Some(false);
    }
    let live = (prims.process_identity)(key.hwnd)?;
    Some(
        live.pid == expected.pid
            && live.process_creation == expected.process_creation
            && live.exe_path == expected.exe_path
            && live.user_sid == expected.user_sid
            && live.session_id == expected.session_id
            && live.user_sid == me.user_sid
            && live.session_id == me.session_id,
    )
}
