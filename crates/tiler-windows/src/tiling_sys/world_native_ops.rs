#![forbid(unsafe_code)]
//! `NativeOps` surface for [`LiveNative`](super::LiveNative): fresh reads,
//! gated writes, focus, state and intent lanes, and cursor actuation, plus
//! the `above`-preimage and fullscreen helpers those lanes call.

use super::super::MonitorArea;
use super::super::world_diff::{
    BatchVisibilityError, FreshWindow, HideBatchItem, IntentStorage, NativeOps, StateWrite,
};
use super::actuator_batch::{BatchHideInput, BatchRevealInput, BatchRevealSettle};
use super::{LiveNative, settle_commit};
use crate::model::ProcessIdentity;
use crate::native_guards::WindowKey;
use crate::product_hide::sys::{VisibilityMode, VisibilityPostDiag};
use std::path::Path;
use tiler_core::geometry::Rect;
use tiler_core::intent_data::IntentData;
use tiler_core::world_report::StateProperty;

/// Raise or release the persistent `WS_EX_TOPMOST` band under the R12 durable
/// preimage. A raise persists the original band first and never runs native
/// when persistence fails; a release restores only this lifetime's exact
/// stored row and clears it only after a verified successful restore. No
/// retries, no guessed lifetimes.
fn write_above(native: &mut LiveNative<'_>, key: &WindowKey, value: bool) -> StateWrite {
    let Some(tag) = native
        .member_tags
        .get(key)
        .cloned()
        .filter(|tag| !tag.is_empty())
    else {
        return StateWrite::NotAttempted;
    };
    if value {
        let Some(false) = (native.prims.read_topmost)(key.hwnd) else {
            // Unknown or already owned by the application: no durable
            // preimage, ownership claim, or native write.
            return StateWrite::NotAttempted;
        };
        let Some(row) = super::super::above_preimage::AbovePreimage::new(
            key.hwnd,
            key.pid,
            &key.creation,
            &tag,
            false,
            &native.me.process_creation,
        ) else {
            return StateWrite::NotAttempted;
        };
        let persisted = {
            let _cost_span =
                super::super::trace::cost_span(super::super::trace::CostBucket::HideAbove);
            super::super::above_preimage::persist(native.dir, &row)
        };
        if persisted.is_err() {
            return StateWrite::NotAttempted;
        }
        if !(native.prims.set_topmost)(key.hwnd, true) {
            // The durable row stays: a later release still owns the original
            // band.
            return StateWrite::Threw;
        }
        StateWrite::Called(true)
    } else {
        let prims = native.prims;
        release_above(
            native.dir,
            key,
            &tag,
            move |prior| (prims.set_topmost)(key.hwnd, prior),
            || {
                if (prims.window_pid)(key.hwnd) != key.pid || !native.lifetime_ok(key) {
                    return None;
                }
                (prims.read_topmost)(key.hwnd)
            },
        )
    }
}

/// Release one owned `above` row: restore only this lifetime's exact stored
/// band and clear the durable row only after matched live readback. A
/// missing or disagreeing readback leaves the row available for recovery.
pub(super) fn release_above(
    dir: &Path,
    key: &WindowKey,
    tag: &str,
    restore: impl FnOnce(bool) -> bool,
    readback: impl FnOnce() -> Option<bool>,
) -> StateWrite {
    let loaded = {
        let _cost_span = super::super::trace::cost_span(super::super::trace::CostBucket::AboveLoad);
        super::super::above_preimage::load(dir, key.hwnd, key.pid, &key.creation, tag)
    };
    let Some(row) = loaded else {
        // No owned preimage: this lifetime's above was never raised by the
        // project, so there is nothing to restore.
        return StateWrite::NotAttempted;
    };
    if !restore(row.prior_topmost) {
        return StateWrite::Threw;
    }
    if readback() == Some(row.prior_topmost)
        && super::super::above_preimage::clear(dir, key.hwnd, key.pid, &key.creation, tag).is_err()
        && let Some(owner) = crate::owner_log::installed()
    {
        super::super::trace::log_json_at(
            &owner,
            serde_json::json!({
                "event": "durable-preimage-retire",
                "property": "above",
                "outcome": "pending",
            }),
        );
    }
    StateWrite::Called(true)
}

/// Resolve the project-owned fullscreen rectangle for one frame-derived
/// output device. The device must match an observed monitor area exactly: an
/// unknown output refuses (returns `None`) with no native call instead of
/// borrowing another screen's full rectangle.
pub(super) fn enter_fullscreen_at(
    areas: &[MonitorArea],
    device: &str,
    enter: impl FnOnce(Rect) -> StateWrite,
) -> Option<StateWrite> {
    let full = areas
        .iter()
        .find(|area| area.device == device)
        .map(|area| area.full)?;
    Some(enter(full))
}

/// Resolve the live-frame-derived output and enter fullscreen on that exact
/// area. A frame whose output has no matching area returns `None` before any
/// native call; the caller reports `NotAttempted`.
pub(super) fn enter_fullscreen_for_frame(
    areas: &[MonitorArea],
    frame: &Rect,
    enter: impl FnOnce(Rect) -> StateWrite,
) -> Option<StateWrite> {
    if !super::super::directional_resolution::frame_overlaps_output(areas, frame) {
        return None;
    }
    let device = super::super::directional_resolution::output_for_rect(areas, frame);
    enter_fullscreen_at(areas, &device, enter)
}

impl NativeOps for LiveNative<'_> {
    fn read_window(&mut self, token: &str) -> Option<FreshWindow> {
        let key = self.key_of(token)?;
        match (self.prims.observe)(key.hwnd, self.me, self.fulls, &mut self.tokens) {
            Ok(w) => {
                let live_key = WindowKey {
                    hwnd: w.hwnd,
                    pid: w.identity.pid,
                    creation: w.identity.process_creation.clone(),
                };
                // A recycled HWND reports its live identity: the diff stops
                // the pass on the mismatch instead of trusting the frame.
                // Committed homing comes from the core projection; the
                // hidden flag from the hide-claim ledger only.
                let (output, workspace) = self.committed_homing(token).unwrap_or_default();
                let intent = self.window_intent(&live_key);
                Some(FreshWindow {
                    key: live_key.clone(),
                    token: token.to_owned(),
                    frame: Some(w.visible),
                    facts: Some(w.facts),
                    output,
                    workspace,
                    iconic: w.facts.minimized || (self.prims.is_iconic)(key.hwnd),
                    hidden: self.committed_hidden(&live_key),
                    sticky: intent.sticky_prior.is_some(),
                    floating: intent.is_floating(),
                    live_tag: (self.prims.member_tag)(key.hwnd),
                })
            }
            Err(_) => {
                // Not freshly observable: the hidden-claim lane or unknown.
                // Unproven lifetimes hold as unknown, never as empty frames.
                // A stale claim association alone never proves: the live
                // lifetime tag must still match and the window must read
                // back invisible. Only committed-hidden members ride here.
                if !self.committed_hidden(&key) {
                    return self.read_iconic_window(key, token);
                }
                if (self.prims.is_visible)(key.hwnd) {
                    return None;
                }
                if !self.lifetime_ok(&key) {
                    return None;
                }
                let claim_hwnd = {
                    let record = self.hidden_claims.get(&key)?;
                    if !crate::model::valid_claim_tag(&record.claim.tag)
                        || record.claim.hwnd != key.hwnd
                        || record.claim.process.pid != key.pid
                        || record.claim.process.process_creation != key.creation
                    {
                        return None;
                    }
                    record.claim.hwnd
                };
                let stored = self.stored_tag(&key)?;
                if stored.is_empty() {
                    return None;
                }
                // The observed-hidden lane is the only source of the
                // cloak/host-hidden fact (`DWMWA_CLOAKED` inside
                // `observe_window_inner`). A failed or identity-mismatched
                // read leaves facts unknown (fail closed); nothing is
                // synthesized here.
                let hidden_ok =
                    (self.prims.observe_hidden)(claim_hwnd, self.me, self.fulls, &mut self.tokens)
                        .ok()
                        .filter(|w| {
                            w.hwnd == claim_hwnd
                                && w.identity.pid == key.pid
                                && w.identity.process_creation == key.creation
                        });
                let (output, workspace) = self.committed_homing(token).unwrap_or_default();
                let intent = self.window_intent(&key);
                Some(FreshWindow {
                    key,
                    token: token.to_owned(),
                    frame: None,
                    facts: hidden_ok.map(|w| w.facts),
                    output,
                    workspace,
                    iconic: (self.prims.is_iconic)(claim_hwnd),
                    hidden: true,
                    sticky: intent.sticky_prior.is_some(),
                    floating: intent.is_floating(),
                    live_tag: (self.prims.member_tag)(claim_hwnd),
                })
            }
        }
    }

    fn read_frame(&mut self, token: &str) -> Option<Rect> {
        let key = self.key_of(token)?;
        // Fresh observation only: a hidden-claim snapshot is never a frame
        // proof, so hidden windows read unreadable and hold upstream.
        let w = (self.prims.observe)(key.hwnd, self.me, self.fulls, &mut self.tokens).ok()?;
        if w.hwnd != key.hwnd
            || w.identity.pid != key.pid
            || w.identity.process_creation != key.creation
        {
            return None;
        }
        Some(w.visible)
    }

    fn read_output_affinity(&mut self, token: &str) -> Option<String> {
        let frame = self.read_frame(token)?;
        self.affinity_of(&frame)
    }

    fn read_homing(&mut self, token: &str) -> Option<(String, String)> {
        let key = self.key_of(token)?;
        // Full identity plus lifetime proof first: a recycled HWND (same
        // number, new creation) or a stale tag never proves homing.
        let expected = self.member_identity.get(&key).cloned()?;
        if !self.identity_ok(&key, &expected) || !self.lifetime_ok(&key) {
            return None;
        }
        self.proven_homing(&key, token)
    }

    fn read_view(&mut self, output: &str) -> Option<String> {
        let active_ws = self.core_views.get(output)?.clone();
        // Visibility proof over fresh reads, excluding sticky (visible on
        // every view, so never evidence for one). Every non-sticky member
        // must prove its own side: all active members visible, all inactive
        // members invisible, each under full identity plus lifetime proof
        // plus scope/held authority gates. A partial reveal never proves.
        // The desired id returns only when visibility proves it, never echo.
        let members = self.output_members(output);
        for (_, _, key) in members.iter() {
            let expected = self.member_identity.get(key).cloned()?;
            if !self.identity_ok(key, &expected) || !self.lifetime_ok(key) {
                return None;
            }
            if !crate::tiling::scope_allows(self.scope, &expected.exe_path) {
                return None;
            }
            if !super::super::inspection::hosted_gate_allows(
                &expected.exe_path,
                key.hwnd,
                expected.pid,
                self.scope_hosts,
            ) {
                return None;
            }
        }
        let active_live: Vec<WindowKey> = members
            .iter()
            .filter(|(_, ws, _)| ws == &active_ws)
            .map(|(_, _, key)| key.clone())
            .collect();
        if active_live.is_empty() {
            // Memberless active proves only through explicit completed batch
            // proof: a prior proven view exists for this output, every
            // proven-homed member on the output is hidden/invisible under
            // exact identity/tag/claim proof, and zero members read visible.
            // Never inferred from the target id over zero windows.
            if !self.proven_views.contains_key(output) {
                return None;
            }
            let mut visible_total = 0usize;
            for (_, _, key) in members.iter() {
                let expected = self.member_identity.get(key).cloned()?;
                if !self.identity_ok(key, &expected) || !self.lifetime_ok(key) {
                    return None;
                }
                if (self.prims.is_visible)(key.hwnd) && !(self.prims.is_iconic)(key.hwnd) {
                    visible_total += 1;
                }
            }
            // Proven-homed members must also all read hidden/invisible.
            let proven_snapshot: Vec<(String, (String, String))> = self
                .proven_homing
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            for (token, (proven_out, _)) in &proven_snapshot {
                if proven_out != output {
                    continue;
                }
                let key = self.key_of(token)?;
                if self.sticky_of(&key) {
                    continue;
                }
                let expected = self.member_identity.get(&key).cloned()?;
                if !self.identity_ok(&key, &expected) || !self.lifetime_ok(&key) {
                    return None;
                }
                if (self.prims.is_visible)(key.hwnd) && !(self.prims.is_iconic)(key.hwnd) {
                    return None;
                }
                if !self.committed_hidden(&key) && !(self.prims.is_iconic)(key.hwnd) {
                    // Proven member still unhidden but invisible: only counts
                    // when the hide ledger or iconic explains it.
                    return None;
                }
            }
            if visible_total == 0 {
                return Some(active_ws);
            }
            return None;
        }
        for key in &active_live {
            let expected = self.member_identity.get(key).cloned()?;
            if !self.identity_ok(key, &expected) || !self.lifetime_ok(key) {
                return None;
            }
            // A marked claim on a still-visible active member leaves its
            // outstanding hide post free to land underneath this proof, so
            // the view never proves shown; receipts hold instead.
            if self
                .hidden_claims
                .get(key)
                .is_some_and(|record| record.claim.hide_uncertain)
            {
                return None;
            }
            if !(self.prims.is_visible)(key.hwnd) || (self.prims.is_iconic)(key.hwnd) {
                return None;
            }
        }
        for (_, ws, key) in members.iter() {
            if ws == &active_ws {
                continue;
            }
            let expected = self.member_identity.get(key).cloned()?;
            if !self.identity_ok(key, &expected) || !self.lifetime_ok(key) {
                return None;
            }
            if (self.prims.is_visible)(key.hwnd) && !(self.prims.is_iconic)(key.hwnd) {
                return None;
            }
        }
        Some(active_ws)
    }

    fn is_foreground(&mut self, token: &str) -> bool {
        let Some(key) = self.key_of(token) else {
            return false;
        };
        // HWND equality plus full identity and lifetime proof: the effect
        // path already revalidated before dispatching focus, and the receipt
        // never trusts a bare HWND/pid hit across a same-pid creation drift.
        if (self.prims.foreground)() != key.hwnd || (self.prims.window_pid)(key.hwnd) != key.pid {
            return false;
        }
        let Some(expected) = self.member_identity.get(&key).cloned() else {
            return false;
        };
        self.identity_ok(&key, &expected) && self.lifetime_ok(&key)
    }

    fn gesture_barrier(&mut self) -> bool {
        !self.active.is_empty()
    }

    fn read_dpi(&mut self, token: &str) -> Option<u32> {
        let key = self.key_of(token)?;
        (self.prims.dpi)(key.hwnd)
    }

    fn write_frame(&mut self, token: &str, rect: Rect) -> Result<bool, ()> {
        let key = self.key_of(token).ok_or(())?;
        if (self.prims.hook_pending)() {
            return Err(());
        }
        let expected = self.member_identity.get(&key).cloned().ok_or(())?;
        self.frame_write_inner(&key, &expected, rect)
    }

    fn move_membership(
        &mut self,
        token: &str,
        out: &str,
        ws: &str,
        frame: Option<Rect>,
    ) -> Result<bool, ()> {
        let key = self.key_of(token).ok_or(())?;
        if (self.prims.hook_pending)() {
            return Err(());
        }
        let expected = self.member_identity.get(&key).cloned().ok_or(())?;
        let _device = self.device_for_output(out).ok_or(())?;
        if !self
            .core_rings
            .get(out)
            .is_some_and(|ring| ring.iter().any(|id| id == ws))
        {
            return Ok(false);
        }
        // Already arrived only when the target proves under live proof
        // (retained re-proof or fresh desired arrival). Desired core
        // targets never short-circuit by echo: incorporation is not
        // native arrival.
        if self
            .read_homing(token)
            .is_some_and(|(o, w)| o == out && w == ws)
        {
            return Ok(true);
        }
        // Sticky members never hide: physical visibility stays unchanged.
        // Still a validated no-effect transaction: full identity, lifetime,
        // scope/hosted gates, and live visibility must all prove. Never a
        // bare setter boolean.
        if self.sticky_of(&key) {
            if !self.identity_ok(&key, &expected) || !self.lifetime_ok(&key) {
                return Err(());
            }
            if !crate::tiling::scope_allows(self.scope, &expected.exe_path) {
                return Ok(false);
            }
            if !super::super::inspection::hosted_gate_allows(
                &expected.exe_path,
                key.hwnd,
                expected.pid,
                self.scope_hosts,
            ) {
                return Ok(false);
            }
            if !(self.prims.is_visible)(key.hwnd) {
                return Err(());
            }
            return Ok(true);
        }
        let target_active = self.core_views.get(out).is_some_and(|view| view == ws);
        if target_active {
            // Reveal path (or plain reassignment when already visible),
            // then the core-owned frame write when published. Cross-output
            // tiled movers and sessionless migration members carry their
            // actionable placement in `frame` (core-translated and
            // work-area constrained); membership-only lanes (floats,
            // sticky, overlays, frameless holds) carry none and preserve
            // the physical frame. Membership alone never proves a
            // cross-output arrival: the frame must physically land on the
            // target output first.
            // Iconic minimized reads through with no placement.
            if self.committed_hidden(&key) {
                let revealed = settle_commit(self.commit_reveal(&key, &expected))?;
                if !revealed {
                    return Ok(false);
                }
            } else if !self.identity_ok(&key, &expected) || !self.lifetime_ok(&key) {
                return Err(());
            }
            if (self.prims.is_iconic)(key.hwnd) {
                return Ok(true);
            }
            if let Some(target) = frame {
                return self.frame_write_inner(&key, &expected, target);
            }
        } else {
            // Hide path: the window leaves the visible set. Hidden
            // windows take no placement: the reveal writes the frame.
            let iconic = (self.prims.is_iconic)(key.hwnd);
            return settle_commit(self.commit_hide(&key, &expected, iconic));
        }
        Ok(true)
    }

    fn migration_arrival_proven(
        &mut self,
        token: &str,
        out: &str,
        ws: &str,
        frame: Option<Rect>,
        floating: bool,
        baseline_frame: Option<Rect>,
    ) -> bool {
        // View-independent member proof for the migration membership
        // phase: the target view flips only after every member proves,
        // so this proof must never wait for it. Tiled arrivals prove
        // through the core-published actuation frame landing on the target
        // output; floats prove through their preserved frame. Identity,
        // lifetime, scope, hosted-child, and visibility gates match the
        // receipt path; the setter boolean is never proof.
        let Some(key) = self.key_of(token) else {
            return false;
        };
        let Some(expected) = self.member_identity.get(&key).cloned() else {
            return false;
        };
        if !self.identity_ok(&key, &expected) || !self.lifetime_ok(&key) {
            return false;
        }
        if !crate::tiling::scope_allows(self.scope, &expected.exe_path) {
            return false;
        }
        if !super::super::inspection::hosted_gate_allows(
            &expected.exe_path,
            key.hwnd,
            expected.pid,
            self.scope_hosts,
        ) {
            return false;
        }
        if (self.prims.is_iconic)(key.hwnd) {
            return true;
        }
        let hidden = self.committed_hidden(&key);
        let visible = (self.prims.is_visible)(key.hwnd);
        let expected_visible = self.expected_visible(&key, &(out.to_owned(), ws.to_owned()));
        if hidden {
            return !visible && !expected_visible;
        }
        if visible != expected_visible || !visible {
            return false;
        }
        if self.sticky_of(&key) {
            return true;
        }
        if floating {
            // Floats preserve their physical frame by design (the
            // membership move carries no placement): the live frame must
            // still equal the observation baseline exactly. Never affinity
            // and never the deferred view.
            return self
                .read_frame(token)
                .is_some_and(|live| Some(live) == baseline_frame);
        }
        let Some(live) = self.read_frame(token) else {
            return false;
        };
        if let Some(target) = frame {
            return live == target && self.affinity_of(&live).as_deref() == Some(out);
        }
        // Membership-only hold (no published frame): the live frame must
        // already sit on the target output with the visibility proof above.
        // The deferred target view is not required. Core publishes
        // placements for cross-output migration members, so this lane only
        // serves holds and same-output proofs, never a guessed placement.
        self.affinity_of(&live).as_deref() == Some(out)
    }

    fn switch_view(&mut self, output: &str, logical: &str) -> Result<bool, ()> {
        self.switch_view_inner(output, logical, false)
    }

    fn switch_view_nonactivating(&mut self, output: &str, logical: &str) -> Result<bool, ()> {
        self.switch_view_inner(output, logical, true)
    }

    fn reveal_windows_batch(&mut self, tokens: &[&str]) -> Vec<Result<bool, BatchVisibilityError>> {
        // Fail-closed pre-gate: entry-pending interrupts every item.
        // Unknown/no-claim targets settle per item like the serial lane.
        if (self.prims.hook_pending)() {
            return vec![Err(BatchVisibilityError::Interrupted); tokens.len()];
        }
        let mut results: Vec<Option<Result<bool, BatchVisibilityError>>> = vec![None; tokens.len()];
        let mut inputs: Vec<BatchRevealInput> = Vec::new();
        let mut input_indices: Vec<usize> = Vec::new();
        for (index, token) in tokens.iter().enumerate() {
            let Some(key) = self.key_of(token) else {
                results[index] = Some(Err(BatchVisibilityError::Failed));
                continue;
            };
            let Some(expected) = self.member_identity.get(&key).cloned() else {
                results[index] = Some(Err(BatchVisibilityError::Failed));
                continue;
            };
            // No committed claim means there is no native reveal to post;
            // the caller's fresh read decides the row.
            let Some(record) = self.hidden_claims.get(&key).cloned() else {
                results[index] = Some(Ok(false));
                continue;
            };
            inputs.push(BatchRevealInput {
                key,
                expected,
                record,
            });
            input_indices.push(index);
        }
        let settles = self.batch_reveal_settle(inputs, true);
        for (index, settle) in input_indices.into_iter().zip(settles) {
            results[index] = Some(match settle {
                BatchRevealSettle::HookInterrupted => Err(BatchVisibilityError::Interrupted),
                BatchRevealSettle::Shown => Ok(true),
                BatchRevealSettle::Retired | BatchRevealSettle::Refused => Ok(false),
                BatchRevealSettle::IdentityStale | BatchRevealSettle::Uncertain => {
                    Err(BatchVisibilityError::Failed)
                }
            });
        }
        results
            .into_iter()
            .map(|result| result.unwrap_or(Err(BatchVisibilityError::Failed)))
            .collect()
    }

    fn hide_windows_batch(
        &mut self,
        items: &[HideBatchItem],
    ) -> Vec<Result<bool, BatchVisibilityError>> {
        if (self.prims.hook_pending)() {
            return vec![Err(BatchVisibilityError::Interrupted); items.len()];
        }
        // Entry foreground sampled exactly once, only when a release
        // item exists. Bystanders post first (input order); the
        // release item that still owns the entry foreground posts last
        // through the pumped transition, inside the same phase.
        let entry_fg = items
            .iter()
            .any(|item| item.release_foreground)
            .then(|| (self.prims.foreground)());
        let mut results: Vec<Option<Result<bool, BatchVisibilityError>>> = vec![None; items.len()];
        let resolved: Vec<Option<(WindowKey, ProcessIdentity)>> = items
            .iter()
            .map(|item| {
                self.key_of(&item.token).and_then(|key| {
                    self.member_identity
                        .get(&key)
                        .cloned()
                        .map(|expected| (key, expected))
                })
            })
            .collect();
        let is_last = |index: usize| -> bool {
            items[index].release_foreground
                && resolved[index]
                    .as_ref()
                    .is_some_and(|(key, _)| Some(key.hwnd) == entry_fg)
        };
        let mut inputs: Vec<BatchHideInput> = Vec::new();
        let mut input_indices: Vec<usize> = Vec::new();
        for pass_last in [false, true] {
            for index in 0..items.len() {
                if is_last(index) != pass_last {
                    continue;
                }
                let Some((key, expected)) = &resolved[index] else {
                    results[index] = Some(Err(BatchVisibilityError::Failed));
                    continue;
                };
                inputs.push(BatchHideInput {
                    key: key.clone(),
                    expected: expected.clone(),
                    iconic: false,
                    fallback: items[index].fallback,
                    mode: if pass_last {
                        VisibilityMode::PumpedShowAsync
                    } else {
                        VisibilityMode::NonactivatingPos
                    },
                });
                input_indices.push(index);
            }
        }
        let settled = self.batch_hide_settle(inputs);
        for (index, result) in input_indices.into_iter().zip(settled) {
            results[index] = Some(result);
        }
        results
            .into_iter()
            .map(|result| result.unwrap_or(Err(BatchVisibilityError::Failed)))
            .collect()
    }

    fn hide_uncertain(&mut self, token: &str) -> bool {
        let Some(key) = self.key_of(token) else {
            return false;
        };
        self.hidden_claims
            .get(&key)
            .is_some_and(|record| record.claim.hide_uncertain)
    }

    fn fallback_hide_allowed(&mut self, token: &str) -> bool {
        self.key_of(token)
            .is_some_and(|key| !self.write_vetoed(key.hwnd))
    }

    fn foreground_managed(&mut self) -> Option<String> {
        let fg = (self.prims.foreground)();
        if fg == 0 {
            return None;
        }
        let token = self
            .token_key
            .iter()
            .find_map(|(token, key)| (key.hwnd == fg).then(|| token.clone()))?;
        let key = self.token_key.get(&token).cloned()?;
        let expected = self.member_identity.get(&key).cloned()?;
        if !self.identity_ok(&key, &expected) || !self.lifetime_ok(&key) {
            return None;
        }
        Some(token)
    }

    fn focus_window(&mut self, token: &str) -> Result<bool, ()> {
        self.focus_window_traced(token).0
    }

    fn focus_window_traced_selected(
        &mut self,
        token: &str,
        selection_provenance: bool,
    ) -> (Result<bool, ()>, super::super::world_diff::FocusCallDiag) {
        // The desktop exception is armed only for a request the core
        // derived as explicit-command selection with a frozen after_shown
        // scope. The flag clears before return, so no later call rides it.
        self.selection_arrival_armed = selection_provenance;
        let outcome = self.focus_window_traced(token);
        self.selection_arrival_armed = false;
        outcome
    }

    fn take_visibility_posts(&mut self) -> (Vec<VisibilityPostDiag>, usize) {
        self.vis_posts.take()
    }

    fn take_visibility_batch(&mut self) -> (Vec<crate::product_hide::sys::BatchPollNote>, u64) {
        self.vis_posts.take_batch()
    }

    fn take_frame_posts(&mut self) -> (Vec<super::super::world_diff::FramePostDiag>, usize) {
        (
            std::mem::take(&mut self.frame_posts),
            std::mem::take(&mut self.frame_post_total),
        )
    }

    fn set_diagnostics_trace(&mut self, trace: bool) {
        self.trace = trace;
    }

    fn diagnostics_trace(&self) -> bool {
        self.trace
    }

    fn focus_window_traced(
        &mut self,
        token: &str,
    ) -> (Result<bool, ()>, super::super::world_diff::FocusCallDiag) {
        use super::super::world_diff::{FOCUS_SETTER_API, FocusCallDiag, GuiFocusState};
        // Pre-primitive vetos report no primitive detail: the adapter
        // dispatched, the native setter never ran. The diagnostic record
        // distinguishes preflight refusal from execution. The approved
        // exact-desktop arrival lane still requires all later rechecks.
        let vetoed = |outcome: Result<bool, ()>| {
            (
                outcome,
                FocusCallDiag {
                    primitive_called: false,
                    native_return: None,
                    api: None,
                    call_mono_ms: None,
                    ret_mono_ms: None,
                    gui_before: None,
                    refusal_gate: None,
                    refusal_reason: None,
                    target_visible: None,
                    target_cloaked: None,
                    target_hidden: None,
                    fg_identity: None,
                    fg_gate_identity: None,
                    fg_veto_kind: None,
                    fg_readable: None,
                    fg_shell: None,
                    fg_fullscreen: None,
                    fg_visible: None,
                    fg_exe: None,
                    // Early returns run before the veto gate, so no
                    // desktop proof can exist yet.
                    desktop_exception: false,
                },
            )
        };
        // A stale gate-time veto record or desktop proof from a prior call
        // never leaks into this call: the veto below always re-records.
        // (`selection_arrival_armed` is intentionally not reset here: the
        // selected lane arms it immediately before this call and clears it
        // immediately after, with no reentrant focus call between.)
        self.focus_veto_detail = None;
        self.desktop_proof = None;
        let Some(key) = self.key_of(token) else {
            return vetoed(Err(()));
        };
        if (self.prims.hook_pending)() {
            return vetoed(Err(()));
        }
        let Some(expected) = self.member_identity.get(&key).cloned() else {
            return vetoed(Err(()));
        };
        let decoded = (self.prims.observe)(key.hwnd, self.me, self.fulls, &mut self.tokens);
        let Ok(w) = decoded else {
            return vetoed(Err(()));
        };
        if w.hwnd != key.hwnd
            || w.identity.pid != key.pid
            || w.identity.process_creation != key.creation
        {
            return vetoed(Err(()));
        }
        if !crate::tiling::scope_allows(self.scope, &w.identity.exe_path) {
            let diag = self.focus_refusal_diag("scope", None, &key, &w);
            return (Ok(false), diag);
        }
        if !super::super::inspection::hosted_gate_allows(
            &w.identity.exe_path,
            key.hwnd,
            w.identity.pid,
            self.scope_hosts,
        ) {
            let diag = self.focus_refusal_diag("hosted", None, &key, &w);
            return (Ok(false), diag);
        }
        if !self.identity_ok(&key, &expected) || !self.lifetime_ok(&key) {
            return vetoed(Err(()));
        }
        // Focus carries the overlay exemption (maximized/fullscreen members
        // focus, like the legacy actuation); everything else still refuses.
        if let Err(reason) = crate::tiling::classify_focus(&w.facts) {
            let diag = self.focus_refusal_diag("classify-focus", Some(reason.as_str()), &key, &w);
            return (Ok(false), diag);
        }
        if self.focus_write_vetoed(key.hwnd) {
            let diag = self.focus_refusal_diag("focus-write-veto", None, &key, &w);
            return (Ok(false), diag);
        }
        if self.move_size_vetoed(key.hwnd) {
            let diag = self.focus_refusal_diag("move-size-veto", None, &key, &w);
            return (Ok(false), diag);
        }
        // Ordinary focus makes exactly one setter attempt and synthesizes
        // no input: there is no last-input prime, retry, or repair lane on
        // this path. When the OS refuses the foreground grant the caller's
        // exact readback reports it honestly and the request stays spent.
        // The snapkey release mask is the only E8 `SendInput` owner and is
        // never called here. Stamps strictly bracket only the setter.
        //
        // Exception-only pre-actuation rechecks: the slow desktop proof
        // above leaves a window where a hook, a target drift, or a modal
        // loop may have started. Every other path keeps its existing
        // probes exactly (no recheck without a gate proof).
        if self.desktop_proof.is_some() {
            // Racing external invalidation fails closed as ambiguous
            // (at-most-once), exactly like the entry gate.
            if (self.prims.hook_pending)() {
                let (_, mut diag) = vetoed(Err(()));
                diag.desktop_exception = true;
                return (Err(()), diag);
            }
            // Fresh target revalidation against a new observation: HWND
            // plus PID plus creation, scope, hosted child, classification,
            // identity, and lifetime. Any drift fails closed, like entry.
            let fresh_target =
                (self.prims.observe)(key.hwnd, self.me, self.fulls, &mut self.tokens);
            let target_ok = match &fresh_target {
                Ok(tw) => {
                    tw.hwnd == key.hwnd
                        && tw.identity.pid == key.pid
                        && tw.identity.process_creation == key.creation
                        && crate::tiling::scope_allows(self.scope, &tw.identity.exe_path)
                        && super::super::inspection::hosted_gate_allows(
                            &tw.identity.exe_path,
                            key.hwnd,
                            tw.identity.pid,
                            self.scope_hosts,
                        )
                        && crate::tiling::classify_focus(&tw.facts).is_ok()
                        && self.identity_ok(&key, &expected)
                        && self.lifetime_ok(&key)
                }
                Err(_) => false,
            };
            if !target_ok {
                let (_, mut diag) = vetoed(Err(()));
                diag.desktop_exception = true;
                return (Err(()), diag);
            }
            // A modal loop starting on the target or foreground thread
            // refuses under the existing move-size vocabulary.
            if self.move_size_vetoed(key.hwnd) {
                return (
                    Ok(false),
                    self.focus_refusal_diag("move-size-veto", None, &key, &w),
                );
            }
            // Final desktop stability recheck runs after the GUI probe at
            // the native boundary (see below).
        }
        // Trace-gated pre-call GUI read: no native call while trace is off.
        // A dispatch-time observation only, never proof of arrival: it
        // deliberately runs before the final desktop recheck below so the
        // shell/foreground stability bracket sits at the native boundary.
        let gui_before = if self.trace {
            match crate::ffi::gui_thread_focus(key.hwnd) {
                Some(focus) => Some(GuiFocusState::Known {
                    thread: focus.thread,
                    active: focus.active,
                    focus: focus.focus,
                }),
                None => Some(GuiFocusState::Unknown),
            }
        } else {
            None
        };
        // Final desktop stability recheck at the native boundary: a fresh
        // proof must equal the gate proof or the call refuses with no
        // retry, replay, or geometry write. `desktop_exception` still marks
        // the gate pass (it never implies the setter ran); the
        // `arrival-recheck` reason distinguishes this refusal from a
        // gate-time veto.
        if let Some(gate_proof) = self.desktop_proof.clone() {
            let stable = self
                .reprove_exact_desktop()
                .is_some_and(|fresh| fresh == gate_proof);
            if !stable {
                return (
                    Ok(false),
                    self.focus_refusal_diag("focus-write-veto", Some("arrival-recheck"), &key, &w),
                );
            }
        }
        // Stamps strictly around the primitive, never the preflight above.
        let call_mono_ms = super::super::trace::log_mono_ms();
        let ok = {
            let _cost_span =
                super::super::trace::cost_span(super::super::trace::CostBucket::ApplyFocus);
            (self.prims.focus)(key.hwnd)
        };
        let ret_mono_ms = super::super::trace::log_mono_ms();
        // Full post-setter fences, not just the pid: a same-HWND recycle
        // or a swapped membership tag across the call must read ambiguous
        // (`Err`), never accepted on a stale identity. The async
        // activation itself may still land later; only the fresh
        // independent foreground read proves arrival.
        if (self.prims.window_pid)(key.hwnd) != key.pid
            || !self.identity_ok(&key, &expected)
            || !self.lifetime_ok(&key)
        {
            return (
                Err(()),
                FocusCallDiag {
                    primitive_called: true,
                    native_return: Some(ok),
                    api: Some(FOCUS_SETTER_API),
                    call_mono_ms: Some(call_mono_ms),
                    ret_mono_ms: Some(ret_mono_ms),
                    gui_before,
                    refusal_gate: None,
                    refusal_reason: None,
                    target_visible: None,
                    target_cloaked: None,
                    target_hidden: None,
                    fg_identity: None,
                    fg_gate_identity: None,
                    fg_veto_kind: None,
                    fg_readable: None,
                    fg_shell: None,
                    fg_fullscreen: None,
                    fg_visible: None,
                    fg_exe: None,
                    desktop_exception: self.desktop_proof.is_some(),
                },
            );
        }
        (
            Ok(ok),
            FocusCallDiag {
                primitive_called: true,
                native_return: Some(ok),
                api: Some(FOCUS_SETTER_API),
                call_mono_ms: Some(call_mono_ms),
                ret_mono_ms: Some(ret_mono_ms),
                gui_before,
                refusal_gate: None,
                refusal_reason: None,
                target_visible: None,
                target_cloaked: None,
                target_hidden: None,
                fg_identity: None,
                fg_gate_identity: None,
                fg_veto_kind: None,
                fg_readable: None,
                fg_shell: None,
                fg_fullscreen: None,
                fg_visible: None,
                fg_exe: None,
                desktop_exception: self.desktop_proof.is_some(),
            },
        )
    }

    fn poll_external_invalidation(&mut self) -> bool {
        (self.prims.hook_pending)()
    }

    fn read_state(&mut self, token: &str, property: StateProperty) -> Option<bool> {
        let key = self.key_of(token)?;
        match property {
            StateProperty::Maximized => Some(super::super::probes::is_zoomed_now(key.hwnd)),
            StateProperty::Fullscreen => {
                super::super::probes::live_overlay_flags(key.hwnd, self.fulls).1
            }
            StateProperty::Above => super::super::workspace_mode::read_topmost_now(key.hwnd),
            // Windows has no native sticky property: the composition caps
            // keep sticky out of the state lane, so this read is honestly
            // unreadable instead of a fabricated mirror.
            StateProperty::Sticky => None,
        }
    }

    fn write_state(&mut self, token: &str, property: StateProperty, value: bool) -> StateWrite {
        let Some(key) = self.key_of(token) else {
            return StateWrite::NotAttempted;
        };
        let Some(expected) = self.member_identity.get(&key).cloned() else {
            return StateWrite::NotAttempted;
        };
        // Full identity plus lifetime proof immediately before any native
        // write: a recycled handle or a stale tag never takes actuation.
        if !self.identity_ok(&key, &expected) || !self.lifetime_ok(&key) {
            return StateWrite::NotAttempted;
        }
        // Scope plus hosted-child fences on the live-proven expected
        // identity, mirroring `admit_gates`: the executed subject B is
        // gated at contact, before any property write is attempted.
        if !crate::tiling::scope_allows(self.scope, &expected.exe_path) {
            return StateWrite::NotAttempted;
        }
        if !super::super::inspection::hosted_gate_allows(
            &expected.exe_path,
            key.hwnd,
            expected.pid,
            self.scope_hosts,
        ) {
            return StateWrite::NotAttempted;
        }
        match property {
            StateProperty::Maximized => super::super::probes::toggle_zoom_async(key.hwnd, value),
            StateProperty::Fullscreen => {
                if value {
                    // Enter needs a live frame-derived output anchor; an
                    // unreadable frame refuses before any write, and an
                    // output with no matching area refuses too instead of
                    // borrowing another screen's full rectangle.
                    let Some(frame) = self.read_frame(token) else {
                        return StateWrite::NotAttempted;
                    };
                    enter_fullscreen_for_frame(&self.areas, &frame, |full| {
                        super::super::fullscreen::enter_fullscreen(key.hwnd, full, self.dir)
                    })
                    .unwrap_or(StateWrite::NotAttempted)
                } else {
                    // Exit is project-owned only: app-owned fullscreen has
                    // no metadata and is never touched (capture publishes
                    // `fullscreen_exitable=false` there, so the core never
                    // asks).
                    let Some(meta) = super::super::fullscreen::read_fullscreen_meta(key.hwnd)
                    else {
                        return StateWrite::NotAttempted;
                    };
                    super::super::fullscreen::exit_fullscreen_owned(key.hwnd, &meta, self.dir)
                }
            }
            StateProperty::Above => write_above(self, &key, value),
            StateProperty::Sticky => StateWrite::NotAttempted,
        }
    }

    fn read_intent_storage(&mut self, token: &str) -> Option<IntentStorage> {
        let key = self.key_of(token)?;
        self.read_intent_for(&key)
    }

    fn write_intent_storage(&mut self, token: &str, data: Option<IntentData>) -> Result<(), ()> {
        let key = self.key_of(token).ok_or(())?;
        let expected = self.member_identity.get(&key).cloned().ok_or(())?;
        if !self.identity_ok(&key, &expected) || !self.lifetime_ok(&key) {
            return Err(());
        }
        // The intent slot is a window-property mutation on B, so the
        // scope/hosted fences gate it exactly like a state write.
        if !crate::tiling::scope_allows(self.scope, &expected.exe_path) {
            return Err(());
        }
        if !super::super::inspection::hosted_gate_allows(
            &expected.exe_path,
            key.hwnd,
            expected.pid,
            self.scope_hosts,
        ) {
            return Err(());
        }
        let desired = IntentStorage::from_data(data);
        #[cfg(test)]
        if crate::product_hide::sys::fake::marker_active(key.hwnd) {
            return crate::product_hide::sys::write_intent_slot(key.hwnd, desired);
        }
        crate::product_hide::sys::write_intent_slot_for(
            &key,
            self.stored_tag(&key).ok_or(())?,
            desired,
        )
    }

    fn foreground_state(&mut self) -> super::super::world_diff::ForegroundState {
        use super::super::world_diff::{ForegroundIdentity, ForegroundState};
        let hwnd = (self.prims.foreground)();
        if hwnd == 0 {
            return ForegroundState::None;
        }
        let pid = (self.prims.window_pid)(hwnd);
        if pid == 0 {
            return ForegroundState::Unknown;
        }
        let ident = match (self.prims.process_identity)(hwnd) {
            Some(ident) => ident,
            None => return ForegroundState::Unknown,
        };
        if ident.pid != pid {
            return ForegroundState::Unknown;
        }
        ForegroundState::Known(ForegroundIdentity {
            hwnd,
            pid,
            creation: ident.process_creation,
        })
    }

    fn foreground_identity_of(&mut self, hwnd: u64) -> super::super::world_diff::ForegroundState {
        use super::super::world_diff::{ForegroundIdentity, ForegroundState};
        if hwnd == 0 {
            return ForegroundState::None;
        }
        let pid = (self.prims.window_pid)(hwnd);
        if pid == 0 {
            return ForegroundState::Unknown;
        }
        let ident = match (self.prims.process_identity)(hwnd) {
            Some(ident) => ident,
            None => return ForegroundState::Unknown,
        };
        if ident.pid != pid {
            return ForegroundState::Unknown;
        }
        ForegroundState::Known(ForegroundIdentity {
            hwnd,
            pid,
            creation: ident.process_creation,
        })
    }

    fn gui_focus_of(&mut self, hwnd: u64) -> super::super::world_diff::GuiFocusState {
        use super::super::world_diff::GuiFocusState;
        if !self.trace {
            return GuiFocusState::Unknown;
        }
        match crate::ffi::gui_thread_focus(hwnd) {
            Some(focus) => GuiFocusState::Known {
                thread: focus.thread,
                active: focus.active,
                focus: focus.focus,
            },
            None => GuiFocusState::Unknown,
        }
    }

    fn read_cursor(&mut self) -> Option<(i32, i32)> {
        (self.prims.read_cursor)()
    }

    fn warp_capable(&mut self) -> bool {
        super::super::settings::WARP_SUPPORTED
    }

    /// The live Raw Input witness from the dedicated side thread. `None`
    /// while no successful registration backs the current arm (proof runs,
    /// suspend, disable, release failure, or a dead thread); never a
    /// synthesized zero.
    fn pointer_activity(&mut self) -> Option<u64> {
        crate::ffi::raw_input::pointer_activity()
    }

    /// Mechanical warp with mechanical-only vetoes: a racing external
    /// invalidation or an out-of-bound core point fails closed (the core
    /// never emits those, so this is backstop, never policy). Game,
    /// lifetime, and focus vetoes are owned upstream: the core pauses
    /// under a focused fullscreen game, and the owner game lane reports
    /// no cursor, so no warp desire can exist there.
    fn move_cursor(&mut self, x: i32, y: i32) -> Result<bool, ()> {
        if (self.prims.hook_pending)() {
            return Err(());
        }
        if !(-tiler_core::bounds::GEOMETRY_BOUND..=tiler_core::bounds::GEOMETRY_BOUND).contains(&x)
            || !(-tiler_core::bounds::GEOMETRY_BOUND..=tiler_core::bounds::GEOMETRY_BOUND)
                .contains(&y)
        {
            return Ok(false);
        }
        Ok((self.prims.warp_cursor)(x, y))
    }
}
