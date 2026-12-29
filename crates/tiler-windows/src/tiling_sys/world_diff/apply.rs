//! The diff pass itself: orchestration of every lane over one ready
//! reply, from freshness gate to honest partial stats.

mod focus;

use super::super::world_capture::capture_facts_rideable;
use super::focus_diag::{InFlightEventDiag, gui_resolution_label};
use super::fresh::FreshHost;
use super::native_ops::ForegroundState;
use super::native_ops::NativeOps;
use super::proof::{
    Gate, SetterKind, ensure_fresh, homing_pair, homing_proven, inflight_arrived,
    migration_arrival_pending, migration_member_proven, overlay_guarded, pre_setter_ok,
    row_on_current_view, scope_actuatable, scope_controlled,
    view_transfer_yields_to_per_window_lane, warp_point_settable, window_transfer_for,
};
use super::state::{ApplyStats, HostDiff};
use super::state_targets::frame_setter;
use super::state_targets::{reconcile_intent, stage_state_targets};
use super::transfer::{LogicalViewWrite, float_no_effect_proven, settle_transfer_proven};
use super::visibility::{
    stage_visibility_hides, stage_visibility_shows, token_uncertain_hide_unproven_hidden,
};
use std::collections::HashSet;
use tiler_core::world_report::{
    FrameAttempt, FramePurpose, HoldReason, MemberAttempt, MemberDisposition, ScopeAuthority,
    TransferKind, WorldReplyV4,
};

pub(super) fn finalize(stats: &mut ApplyStats) {
    let writes = stats.geometry_writes
        + stats.membership_writes
        + stats.view_writes
        + stats.creations
        + stats.removals
        + stats.effects
        + stats.cursor_warps;
    stats.partial = writes > 0 && (stats.held > 0 || stats.stopped_mid_apply);
}

/// Latest accepted show `ret_mono_ms` in one drained visibility-post
/// batch: the max return stamp over posted shows (`hide == false` with a
/// posted verdict). Hides alone, refused shows, and empty batches yield
/// `None`, so a hides-only pass never stamps the show phase. Clock-only
/// trace data from the existing rows; no new native query.
pub(in super::super) fn show_boundary_ret_max(
    rows: &[crate::product_hide::sys::VisibilityPostDiag],
) -> Option<u64> {
    rows.iter()
        .filter(|row| !row.hide && row.posted)
        .map(|row| row.ret_mono_ms)
        .max()
}

/// Drain executed geometry setter calls (actual `SetWindowPos` per frame
/// write) into the pass stats with an honest omitted count, exactly like
/// [`drain_visibility_posts`]: the source total already counted the
/// returned rows, so only the remainder past storage is added.
pub(super) fn drain_frame_posts(stats: &mut ApplyStats, ops: &mut dyn NativeOps) {
    let (rows, total) = ops.take_frame_posts();
    let returned = rows.len();
    for row in rows {
        stats.note_frame_post(row);
    }
    stats.frame_post_total = stats
        .frame_post_total
        .saturating_add(total.saturating_sub(returned));
}

/// Drain executed visibility posts (actual host API per hide/reveal post)
/// into the pass stats with an honest omitted count. The source
/// accumulator already capped storage with its own unbounded total, so
/// this adds that total once (no per-row double count) and retains only
/// up to the shared cap. Called before every `finalize` so
/// racing-invalidation exits never lose an executed post.
pub(super) fn drain_visibility_posts(stats: &mut ApplyStats, ops: &mut dyn NativeOps) {
    let (rows, total) = ops.take_visibility_posts();
    // Shared batch attribution rides the same drain: poll notes keep
    // batch order and the bulk ledger total counts once per batch,
    // emitted alongside the preserved per-post rows. Ranges are
    // accumulator-local at the source; offset them to pass-stream
    // ordinals (retained rows are a strict prefix, so ordinal ==
    // retained index) before this drain extends the totals.
    let stream_base = stats.visibility_total as u64;
    let (batch_polls, batch_ledger_ms) = ops.take_visibility_batch();
    let batch_polls = batch_polls
        .into_iter()
        .map(|mut note| {
            note.first_ordinal = note.first_ordinal.saturating_add(stream_base);
            note
        })
        .collect::<Vec<_>>();
    stats.visibility_batch_polls.extend(batch_polls);
    stats.visibility_batch_ledger_ms = stats
        .visibility_batch_ledger_ms
        .saturating_add(batch_ledger_ms);
    let returned = rows.len();
    // All-show post boundary: the latest accepted show return stamp in
    // this drain. Monotonic max across drains, so the value is the
    // boundary after every show issued this pass. No posted show means
    // no stamp (empty arrival and hides-only stays N/A, never
    // fabricated). No new native query.
    if let Some(latest) = show_boundary_ret_max(&rows) {
        stats.show_posts_done_mono_ms = Some(
            stats
                .show_posts_done_mono_ms
                .map_or(latest, |prev| prev.max(latest)),
        );
    }
    for row in rows {
        stats.note_visibility_post(row);
    }
    // The source total already counts the returned rows (each one bumped
    // it through `note_visibility_post` above), so add only the remainder
    // past storage: no per-row double count, honest omission preserved.
    stats.visibility_total = stats
        .visibility_total
        .saturating_add(total.saturating_sub(returned));
}

/// Diff one ready reply against fresh proof and actuate through `ops`.
///
/// The caller owns generation/observation advancement: `state.gate.current_obs`
/// is the CURRENT watermark at entry. Racing input is consumed through
/// [`NativeOps::poll_external_invalidation`] before every setter. Frame
/// and membership writes append raw attempts for the next report; logical
/// view writes append adapter-local proof for the receipt and trace.
/// State and visibility attempts are drained separately from [`HostDiff`].
/// The core owns all completion verdicts.
#[allow(clippy::too_many_lines, clippy::too_many_arguments)]
pub(in super::super) fn apply_world_reply(
    state: &mut HostDiff,
    reply: &WorldReplyV4,
    fresh: &FreshHost,
    ops: &mut dyn NativeOps,
    frame_out: &mut Vec<FrameAttempt>,
    member_out: &mut Vec<MemberAttempt>,
    view_out: &mut Vec<LogicalViewWrite>,
    attempt_ms: u64,
) -> ApplyStats {
    // No pass-local stall bracket: whole-turn owner stall is the
    // `owner-work-turn` sample (guard begin after the pump through the
    // tick finish), which also covers capture/dispatch/receipt around
    // this pass. This wrapper stays the single public entry.
    apply_world_reply_inner(
        state, reply, fresh, ops, frame_out, member_out, view_out, attempt_ms,
    )
}

#[allow(clippy::too_many_arguments)]
fn apply_world_reply_inner(
    state: &mut HostDiff,
    reply: &WorldReplyV4,
    fresh: &FreshHost,
    ops: &mut dyn NativeOps,
    frame_out: &mut Vec<FrameAttempt>,
    member_out: &mut Vec<MemberAttempt>,
    view_out: &mut Vec<LogicalViewWrite>,
    attempt_ms: u64,
) -> ApplyStats {
    let mut stats = ApplyStats::default();
    let selection_focus_authority = std::mem::take(&mut state.selection_focus_authority);
    let entry_obs = state.gate.current_obs;

    if !state.gate.fresh_reply(reply) {
        stats.held += 1;
        stats.stopped_mid_apply = true;
        return stats;
    }
    state.prune(reply, fresh);
    // One monotonic sample for this apply entry (same epoch as the log
    // stamp): joins setter returns below to the clearing rows recorded
    // here. A sampling instant only, never a wait or a gate.
    let entry_mono_ms = super::super::trace::log_mono_ms();
    // Stashed reset-generation clearings recorded where no stats were in
    // scope ride this pass's stats with their honest total.
    for row in state.inflight_stash.drain(..) {
        stats.note_inflight(row);
    }
    stats.inflight_total = stats
        .inflight_total
        .saturating_add(std::mem::take(&mut state.inflight_stash_omitted) as usize);
    // Lifetime end for the remembered in-flight target: a departed or
    // recycled lifetime (missing baseline, drifted key, or rotated stored
    // tag) clears before any bracket can excuse it.
    if let Some(flight) = state.in_flight.as_ref() {
        let dead = fresh
            .baseline
            .get(&flight.token)
            .is_none_or(|base| base.key != flight.key)
            || fresh
                .stored_tags
                .get(&flight.token)
                .is_none_or(|tag| tag != &flight.tag);
        if dead && let Some(flight) = state.in_flight.take() {
            let resolve_mono_ms = entry_mono_ms;
            let gui = gui_resolution_label(ops, flight.key.hwnd);
            let (hwnd, pid, creation) =
                (flight.key.hwnd, flight.key.pid, flight.key.creation.clone());
            stats.note_inflight(InFlightEventDiag {
                token: flight.token,
                effect: flight.effect,
                cause: "lifetime-end",
                edge_event_ms: None,
                edge_queued_mono_ms: None,
                edge_drain_mono_ms: None,
                resolve_mono_ms,
                gui,
                hwnd: Some(hwnd),
                pid: Some(pid),
                creation: Some(creation),
            });
        }
    }
    // Event-driven in-flight resolution: every foreground edge drained
    // since the last pass resolves now, in delivery order, against the
    // in-flight remembered by the previous setter. An exact full-identity
    // (HWND plus PID plus creation) plus lifetime match is the product's
    // own landing arriving on its own (cleared, even with no switch
    // running); any other readable foreground is a supersession (cleared,
    // including a transient foreign competitor the target later returns
    // past); an unreadable edge keeps the in-flight for the bracket to
    // fail closed on. Delivery-time snapshots never decide: only these
    // live reads plus the stored lifetime qualify, so a recycled HWND, a
    // changed tag, or a same-PID new window never matches. Edge/drain
    // timestamps ride the clearing rows for the deferred-vs-delayed join
    // but never influence the match.
    let pending_meta = std::mem::take(&mut state.pending_foreground_meta);
    stats.foreground_meta_omitted = std::mem::take(&mut state.pending_foreground_omitted);
    for (index, hwnd) in std::mem::take(&mut state.pending_foreground)
        .into_iter()
        .enumerate()
    {
        // Prefix-aligned sidecar only: a missing entry (gap, cap, or HWND
        // mismatch) reads as unknown timestamps, never a later edge's
        // stamp joined by bare index.
        let meta = pending_meta.get(index).filter(|m| m.hwnd == hwnd);
        let resolved = ops.foreground_identity_of(hwnd);
        match (&resolved, state.in_flight.as_ref()) {
            (ForegroundState::Known(live), Some(flight))
                if live.hwnd == flight.key.hwnd
                    && live.pid == flight.key.pid
                    && live.creation == flight.key.creation
                    && inflight_arrived(ops, fresh, flight) =>
            {
                if let Some(flight) = state.in_flight.take() {
                    let gui = gui_resolution_label(ops, flight.key.hwnd);
                    let (hwnd, pid, creation) =
                        (flight.key.hwnd, flight.key.pid, flight.key.creation.clone());
                    stats.note_inflight(InFlightEventDiag {
                        token: flight.token,
                        effect: flight.effect,
                        cause: "landed-own",
                        edge_event_ms: meta.map(|m| m.event_ms),
                        edge_queued_mono_ms: meta.map(|m| m.queued_mono_ms),
                        edge_drain_mono_ms: meta.map(|m| m.drain_mono_ms),
                        resolve_mono_ms: entry_mono_ms,
                        gui,
                        hwnd: Some(hwnd),
                        pid: Some(pid),
                        creation: Some(creation),
                    });
                }
            }
            (ForegroundState::Known(_), Some(_)) => {
                if let Some(flight) = state.in_flight.take() {
                    let gui = gui_resolution_label(ops, flight.key.hwnd);
                    let (hwnd, pid, creation) =
                        (flight.key.hwnd, flight.key.pid, flight.key.creation.clone());
                    stats.note_inflight(InFlightEventDiag {
                        token: flight.token,
                        effect: flight.effect,
                        cause: "superseded-foreign",
                        edge_event_ms: meta.map(|m| m.event_ms),
                        edge_queued_mono_ms: meta.map(|m| m.queued_mono_ms),
                        edge_drain_mono_ms: meta.map(|m| m.drain_mono_ms),
                        resolve_mono_ms: entry_mono_ms,
                        gui,
                        hwnd: Some(hwnd),
                        pid: Some(pid),
                        creation: Some(creation),
                    });
                }
            }
            _ => {}
        }
    }

    // Logical workspace ids need no native binding: the core owns them
    // outright, so membership, view, and migration targets never wait for
    // a binding that will never arrive.

    let HostDiff {
        gate,
        effects,
        in_flight,
        pending_foreground,
        pending_foreground_meta,
        pending_foreground_omitted: _,
        inflight_stash: _,
        inflight_stash_omitted: _,
        pending_visibility,
        visibility_writes,
        focus_records,
        pending_focus,
        selection_focus_authority: _,
        state_writes,
        auto_clear_spent,
        pending_state,
        intent_persisted,
    } = state;

    // 0a. Intent reconcile precedes every dependent write: markers are the
    // preimage the core's own intent records and sticky/float lanes ride.
    // Any unreadable/failed publish holds the whole reply and retries.
    if reconcile_intent(reply, fresh, ops, gate, entry_obs, intent_persisted).is_none() {
        stats.held += 1;
        stats.stopped_mid_apply = true;
        finalize(&mut stats);
        return stats;
    }

    // Entry foreground for the NA remembered-focus guard.
    let fg_baseline = ops.foreground_state();
    // Outputs whose pure view took the nonactivating lane; only effects
    // homed there take the identity guard.
    let mut na_views: HashSet<(String, String)> = HashSet::new();
    // Shown targets revealed earlier in this pass: the frame row gate is
    // a pre-pass baseline, so these may now proceed while `base.hidden`
    // still names the observation preimage.
    let mut revealed_this_pass: HashSet<String> = HashSet::new();

    // 0. Visibility shows before frames: a hidden target cannot carry a
    // writable frame until it is actually shown, and the focus lane needs
    // the truthful show evidence before it may dispatch.
    stage_visibility_shows(
        reply,
        fresh,
        ops,
        gate,
        entry_obs,
        pending_visibility,
        visibility_writes,
        &mut revealed_this_pass,
        &mut stats,
    );
    if stats.stopped_mid_apply {
        drain_visibility_posts(&mut stats, ops);
        drain_frame_posts(&mut stats, ops);
        finalize(&mut stats);
        return stats;
    }

    // 0b. Independent state targets in ordered property phases (the paired
    // fullscreen clear precedes its dependent maximize). Each property
    // proves its own authority, preimage, and freshness.
    stage_state_targets(
        reply,
        fresh,
        ops,
        gate,
        entry_obs,
        &revealed_this_pass,
        state_writes,
        auto_clear_spent,
        pending_state,
        attempt_ms,
        &mut stats,
    );
    if stats.stopped_mid_apply {
        drain_visibility_posts(&mut stats, ops);
        drain_frame_posts(&mut stats, ops);
        finalize(&mut stats);
        return stats;
    }

    // 1. Window rows: per-property authority against FRESH proof.
    for row in &reply.windows {
        if gate.current_obs != entry_obs {
            stats.stopped_mid_apply = true;
            break;
        }
        if !scope_controlled(reply, &row.output.0, &row.workspace) {
            stats.held += 1;
            continue;
        }
        let Some(base) = fresh.baseline.get(&row.lifetime.0) else {
            stats.held += 1;
            continue;
        };
        // Safety facts with no authority lane hold narrowly: hidden,
        // iconic, unreadable, and game/excluded facts never take automatic
        // frame writes. Overlays keep membership but take no tiled frame
        // writes. A window revealed by the show lane this pass may proceed
        // from its stale observation preimage; the live pre-setter gate
        // below still demands current visibility. The membership lane below
        // still runs under these facts: an iconic subject carries no frame,
        // so its transfer settles through membership alone.
        let revealed = revealed_this_pass.contains(&row.lifetime.0);
        if !revealed
            && base
                .facts
                .is_some_and(|facts| !capture_facts_rideable(&facts))
        {
            stats.held += 1;
            continue;
        }
        let frame_controlled = row.frame_authority == ScopeAuthority::Controlled;
        let member_controlled = row.membership_authority == ScopeAuthority::Controlled;
        let transfer = window_transfer_for(reply, &row.lifetime.0);
        let frame_blocked = (base.hidden && !revealed) || base.iconic || base.frame.is_none();
        if frame_controlled && frame_blocked {
            // Nothing to write: hidden/iconic/unreadable preimages take no
            // automatic frame write (membership still runs below).
            stats.held += 1;
        } else if frame_controlled
            && row.effective_frame.is_some()
            && (transfer.is_some_and(|t| {
                ops.read_homing(&row.lifetime.0)
                    .is_some_and(|(out, ws)| out != t.target_output.0 || ws != t.target_workspace)
            }) || migration_arrival_pending(
                reply,
                ops,
                &row.lifetime.0,
                &row.output.0,
                &row.workspace,
            ))
        {
            // Deferred until membership proof: the target frame belongs to
            // the destination output, so writing it pre-move would place
            // foreign geometry on the source. Never hold-count a correctly
            // deferred frame.
        } else if frame_controlled
            && row.effective_frame.is_some()
            && !row_on_current_view(reply, &row.output.0, &row.workspace)
        {
            // The output row is missing, names no logical view, or names
            // a different view: none of these proves this workspace is
            // current, so the frame write withholds. A named different view
            // is logically hidden even if its native hide has not landed
            // yet; a departing workspace reflow must never write the hidden
            // frame, and the reveal republishes it once the view returns.
            // Never hold-count a correctly withheld frame (same as a
            // deferred move).
        } else if frame_controlled && let Some(target) = row.effective_frame {
            if overlay_guarded(base) {
                // Reserved lanes (overlay, sticky, float, fit-excluded)
                // never take automatic tiled writes.
                stats.held += 1;
            } else {
                let live = ops.read_frame(&row.lifetime.0);
                match live {
                    None => stats.held += 1,
                    Some(live_rect) if live_rect == target => {
                        // Exact: no write needed. The core clears retained
                        // frame memory on the observed match itself.
                    }
                    Some(_) => {
                        if !ensure_fresh(reply, gate, entry_obs, ops) {
                            stats.stopped_mid_apply = true;
                            break;
                        } else {
                            match pre_setter_ok(
                                gate,
                                entry_obs,
                                ops,
                                base,
                                &fresh.stored_tags,
                                SetterKind::Frame,
                            ) {
                                Gate::Hold => {
                                    stats.held += 1;
                                }
                                Gate::Stop => {
                                    stats.stopped_mid_apply = true;
                                    break;
                                }
                                Gate::Pass => {
                                    let dpi_before = ops.read_dpi(&row.lifetime.0);
                                    let wrote = ops.write_frame(&row.lifetime.0, target).ok();
                                    let proof = ops.read_frame(&row.lifetime.0);
                                    let dpi_after = ops.read_dpi(&row.lifetime.0);
                                    // Mechanical facts only: the setter
                                    // boolean is never proof, and the
                                    // readback never carries a verdict. The
                                    // core compares desired and observed.
                                    frame_out.push(FrameAttempt {
                                        window: row.lifetime.clone(),
                                        target,
                                        disposition: frame_setter(wrote),
                                        readback: proof,
                                        dpi_before,
                                        dpi_after,
                                        attempt_id: effects.next_attempt_id(),
                                        attempt_ms: Some(attempt_ms),
                                        purpose: FramePurpose::Layout,
                                    });
                                    match (wrote, proof) {
                                        (Some(true), Some(proven)) if proven == target => {
                                            stats.geometry_writes += 1;
                                        }
                                        (Some(true), _) => {
                                            stats.geometry_writes += 1;
                                            stats.held += 1;
                                        }
                                        _ => {
                                            // Explicit refusal, throw, or
                                            // unreadable proof: bounded
                                            // transient lane upstream. No
                                            // verdict: ordinary geometry
                                            // results are proven by
                                            // read-back, not by invented
                                            // operation ids.
                                            stats.held += 1;
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        // Core-owned frame suppression (stage 3a): the identical pair
        // holds upstream. No write, no re-proof, no verdict; the held
        // count preserves the historical suppressed-tick witness.
        if row.effective_frame.is_some()
            && matches!(
                row.frame_authority,
                ScopeAuthority::Hold(HoldReason::ConstraintClamp)
            )
        {
            stats.held += 1;
        }
        // Membership rides only under a retained core window transfer with
        // its stable operation identity. A Controlled frame authority with
        // no effective frame contradicts the publish contract (the
        // effective frame is the only write target): hold fail-closed. A
        // frame-blocked row already hold-counted above.
        if frame_controlled && !frame_blocked && row.effective_frame.is_none() {
            stats.held += 1;
        }
        if !member_controlled {
            continue;
        }
        let Some(t) = transfer else {
            continue;
        };
        let op = t.operation_id.clone();
        let target_out = t.target_output.0.clone();
        let target_ws = t.target_workspace.clone();
        // Never actuate membership into a held or untouched scope.
        if !scope_controlled(reply, &target_out, &target_ws) {
            stats.held += 1;
            continue;
        }
        if homing_proven(ops, base, &fresh.stored_tags, &target_out, &target_ws) {
            // Pre-proven arrival: no setter runs, so the core still needs a
            // consumed no-call receipt. Windows has no native workspace
            // property, so a same-output send would otherwise hold forever
            // waiting for a raw post that never comes. Held targets skip
            // it: possibly-executed evidence must not be settled by a
            // no-call row. A stale reply or racing invalidation stops the
            // pass before any receipt is emitted.
            if t.held {
                stats.held += 1;
                continue;
            }
            if !ensure_fresh(reply, gate, entry_obs, ops) {
                stats.stopped_mid_apply = true;
                break;
            }
            if !effects.is_member_attempted(&op, &row.lifetime.0) {
                effects.mark_member_attempted(&op, &row.lifetime.0);
                let at_target = homing_pair(Some((target_out.clone(), target_ws.clone())));
                member_out.push(MemberAttempt {
                    operation_id: op.clone(),
                    window: row.lifetime.clone(),
                    target_output: t.target_output.clone(),
                    target_workspace: target_ws.clone(),
                    disposition: MemberDisposition::AlreadyAtTarget,
                    pre: at_target.clone(),
                    post: at_target,
                    attempt_ms,
                });
            }
            // Only the follow phase may still need actuation.
            settle_transfer_proven(
                reply, gate, entry_obs, ops, &mut stats, t, effects, fresh, view_out, attempt_ms,
                false,
            );
            continue;
        }
        if t.held || effects.is_member_attempted(&op, &row.lifetime.0) {
            // Held or already attempted: a possibly-executed write never
            // repeats. Source homing after a throw cannot prove
            // non-execution, so the core holds from its retained evidence
            // until completion, proven refusal, or third-location proof
            // settles. No verdict is emitted here.
            stats.held += 1;
            continue;
        }
        let Some(home) = ops.read_homing(&row.lifetime.0) else {
            stats.held += 1;
            continue;
        };
        let base_home = (base.output.clone(), base.workspace.clone());
        if base.workspace.is_empty() {
            // Unknown preimage (missing receipts): never positive
            // third-location evidence. Hold for the next proven observation
            // instead of misclassifying unknown as external; the transfer
            // stays retained and retries. No raw attempt is reported: an
            // unknown preimage never proves anything.
            stats.held += 1;
            continue;
        }
        let at_source = home == base_home;
        let partial = (home.0 == target_out && home.1 == base_home.1)
            || (home.0 == base_home.0 && home.1 == target_ws);
        if !at_source && !partial {
            // Live homing off both the source and the target: hold without
            // dispatch and report nothing. The core derives external
            // supersession from staged observation (unknown preimages
            // never count, contradictory receipts hold there too).
            stats.held += 1;
            continue;
        }
        if !ensure_fresh(reply, gate, entry_obs, ops) {
            stats.stopped_mid_apply = true;
            break;
        }
        match pre_setter_ok(
            gate,
            entry_obs,
            ops,
            base,
            &fresh.stored_tags,
            SetterKind::Membership,
        ) {
            Gate::Hold => {
                stats.held += 1;
                continue;
            }
            Gate::Stop => {
                stats.stopped_mid_apply = true;
                break;
            }
            Gate::Pass => {}
        }
        // Arm the membership phase immediately before dispatch so a
        // possibly-executed write never repeats.
        effects.mark_member_attempted(&op, &row.lifetime.0);
        let before = ops.read_homing(&row.lifetime.0);
        // Tiled rows carry their core-owned desired frame as the actuation
        // target (the production seam writes it as part of the move);
        // membership-only lanes (floats/sticky/overlays, frameless holds)
        // pass `None` and preserve the physical frame. An iconic/hidden/
        // unreadable preimage (`frame_blocked`) has no writable frame, so a
        // membership move never writes geometry for it. Same-output movers
        // need no translation (the view batch proves on the shared
        // screen); cross-output movers ride the published slot or the
        // sessionless migration placement.
        let frame_target = if row.floating || base.floating || frame_blocked {
            None
        } else {
            row.effective_frame
        };
        let moved = ops.move_membership(&row.lifetime.0, &target_out, &target_ws, frame_target);
        // Floating membership-only moves preserve the physical frame, so the
        // native homing read still names the source even though the logical
        // membership write landed. Prove that no-effect crossing from the
        // untouched fresh frame and report the applied target as the raw
        // post; otherwise the core holds the transfer forever (there is no
        // physical move to observe).
        let float_ok = (row.floating || base.floating)
            && float_no_effect_proven(ops, base, &fresh.stored_tags);
        // Re-read for the mechanical post proof BEFORE any early
        // invalidation break: the setter boolean is never proof, and the
        // raw attempt must survive even when racing input stopped the pass.
        // The core derives confirmation, proven refusal, and ambiguity from
        // this raw attempt plus the staged observation.
        let post = if float_ok {
            homing_pair(Some((target_out.clone(), target_ws.clone())))
        } else {
            homing_pair(ops.read_homing(&row.lifetime.0))
        };
        member_out.push(MemberAttempt {
            operation_id: op.clone(),
            window: row.lifetime.clone(),
            target_output: t.target_output.clone(),
            target_workspace: target_ws.clone(),
            disposition: MemberDisposition::Called(frame_setter(moved.as_ref().ok().copied())),
            pre: homing_pair(before),
            post,
            attempt_ms,
        });
        if gate.current_obs != entry_obs {
            stats.held += 1;
            stats.stopped_mid_apply = true;
            break;
        }
        // A throw that still landed (ambiguous call, proven target)
        // reports like any other attempt; the setter boolean alone never
        // counts a confirmed write.
        let proven = homing_proven(ops, base, &fresh.stored_tags, &target_out, &target_ws);
        if moved.is_ok() && (proven || (moved == Ok(true) && float_ok)) {
            settle_transfer_proven(
                reply, gate, entry_obs, ops, &mut stats, t, effects, fresh, view_out, attempt_ms,
                true,
            );
        } else {
            // Explicit refusal, throw, partial write, or unreadable proof:
            // the reported raw attempt holds the core ambiguous without
            // re-actuation. No verdict is emitted here.
            stats.held += 1;
        }
        if gate.current_obs != entry_obs {
            stats.stopped_mid_apply = true;
            break;
        }
    }
    if stats.stopped_mid_apply {
        drain_visibility_posts(&mut stats, ops);
        drain_frame_posts(&mut stats, ops);
        finalize(&mut stats);
        return stats;
    }

    // 1b. Explicit float placements: the stable `frame_operation` token is
    // necessary but never sufficient. The row carries no frame authority
    // (core publishes `Untouched`), so the token plus the full fresh gates
    // below are the only write authority. Ordinary floats never ride here.
    // This lane reports mechanical write facts only (setter disposition,
    // immediate pre-write and post-write frames, DPI pair) with exact
    // operation-id plus window plus target correlation; the core derives
    // confirmation, proven refusal, and ambiguity. No outcome verdict is
    // emitted here: a setter boolean or a readback alone never settles a
    // placement, and completion comes from native observation.
    for row in &reply.windows {
        let op = row.frame_operation.as_deref().unwrap_or("");
        if op.is_empty() {
            continue;
        }
        if gate.current_obs != entry_obs {
            stats.stopped_mid_apply = true;
            break;
        }
        if !scope_controlled(reply, &row.output.0, &row.workspace) {
            stats.held += 1;
            continue;
        }
        let Some(target) = row.effective_frame else {
            // No placement target: hold without consuming the placement.
            stats.held += 1;
            continue;
        };
        let Some(base) = fresh.baseline.get(&row.lifetime.0) else {
            // No provable lifetime: hold without consuming the placement.
            stats.held += 1;
            continue;
        };
        if base.hidden || base.iconic || base.frame.is_none() {
            stats.held += 1;
            continue;
        }
        if base
            .facts
            .is_some_and(|facts| !capture_facts_rideable(&facts))
        {
            stats.held += 1;
            continue;
        }
        if ops.gesture_barrier() {
            stats.held += 1;
            continue;
        }
        // Strictly at-most-once dispatch, never a policy verdict: the
        // spent mark alone blocks repeats, and the core owns the verdict
        // over the reported raw attempt. Holds below never consume the
        // placement; only a dispatch arms the phase.
        let live = ops.read_frame(&row.lifetime.0);
        match live {
            Some(rect) if rect == target => {
                // Already at the target: no write, no attempt, no verdict.
                // The core confirms from the staged observation itself.
                continue;
            }
            None => {
                stats.held += 1;
                continue;
            }
            _ => {}
        }
        // Manual-change race: the live frame left the observation baseline.
        // Never fight the user; hold for the next stable observation.
        let live_rect = live.expect("matched above");
        if base.frame.is_some_and(|baseline| baseline != live_rect) {
            stats.held += 1;
            continue;
        }
        if !ensure_fresh(reply, gate, entry_obs, ops) {
            stats.stopped_mid_apply = true;
            break;
        }
        match pre_setter_ok(
            gate,
            entry_obs,
            ops,
            base,
            &fresh.stored_tags,
            SetterKind::Float,
        ) {
            Gate::Hold => {
                stats.held += 1;
                continue;
            }
            Gate::Stop => {
                stats.stopped_mid_apply = true;
                break;
            }
            Gate::Pass => {}
        }
        // Arm the float phase immediately pre-dispatch, after every
        // safety/authority gate passed, so holds never consume placement.
        // Strictly at-most-once dispatch, never a policy verdict.
        if !effects.mark_float_spent(op) {
            stats.held += 1;
            continue;
        }
        let dpi_before = ops.read_dpi(&row.lifetime.0);
        let prewrite = ops.read_frame(&row.lifetime.0);
        let wrote = ops.write_frame(&row.lifetime.0, target).ok();
        let proof = ops.read_frame(&row.lifetime.0);
        let dpi_after = ops.read_dpi(&row.lifetime.0);
        // Report mechanical evidence, not a verdict: the operation id,
        // window and target correlate these frames with the retained desire.
        frame_out.push(FrameAttempt {
            window: row.lifetime.clone(),
            target,
            disposition: frame_setter(wrote),
            readback: proof,
            dpi_before,
            dpi_after,
            attempt_id: effects.next_attempt_id(),
            attempt_ms: Some(attempt_ms),
            purpose: FramePurpose::FloatPlacement {
                operation_id: op.to_owned(),
                prewrite,
            },
        });
        if wrote == Some(true) {
            stats.geometry_writes += 1;
        }
        if proof != Some(target) {
            stats.held += 1;
        }
        if gate.current_obs != entry_obs {
            stats.stopped_mid_apply = true;
            break;
        }
    }
    if stats.stopped_mid_apply {
        drain_visibility_posts(&mut stats, ops);
        drain_frame_posts(&mut stats, ops);
        finalize(&mut stats);
        return stats;
    }

    // 1c. (removed) Native state targets ride the v4 desire rows; this
    // facade has no state-attempt sink, so no clear is dispatched here.

    // Paired migration source-refill views defer to the migration path
    // below: a refill is the View whose `parent` names this migration, and
    // switching the source view before member arrival proof would hide
    // unmoved members. A View whose parent names no Migration transfer is
    // not deferred and dispatches in the normal view pass.
    let migration_ops: HashSet<&str> = reply
        .transfers
        .iter()
        .filter(|t| matches!(t.kind, TransferKind::Migration))
        .map(|t| t.operation_id.as_str())
        .collect();
    let mut deferred_refills: HashSet<&str> = HashSet::new();
    for t in &reply.transfers {
        if !matches!(t.kind, TransferKind::View) {
            continue;
        }
        if t.parent
            .as_deref()
            .is_some_and(|parent| migration_ops.contains(parent))
        {
            deferred_refills.insert(t.operation_id.as_str());
        }
    }

    // 3. Output views: retained transfer targets only, proven on the exact
    // target output. Unresolvable targets hold with no attempt recorded, so
    // the retained core target retries on a later report. Floating
    // (Untouched) targets actuate their hide/reveal under the
    // view-actuatable gate below; every other authority rule is unchanged.
    // Every dispatch reports its raw attempt; the core derives
    // confirmation, proven refusal, ambiguity, and external supersession
    // from the raw facts plus staged echoes. No verdict is emitted here.
    for t in &reply.transfers {
        if !matches!(t.kind, TransferKind::View) {
            continue;
        }
        if deferred_refills.contains(t.operation_id.as_str()) {
            continue;
        }
        if gate.current_obs != entry_obs {
            stats.stopped_mid_apply = true;
            break;
        }
        let out = t.target_output.0.clone();
        let ws = t.target_workspace.clone();
        let op = t.operation_id.clone();
        // Selection-owned arrival views and floating (Untouched) targets
        // carrying a shown window desire are not combined switches: the
        // per-window visibility lane makes the real show/hide calls and
        // `read_view` derives the logical view proof. Running a combined
        // switch here would duplicate the lane's setters (or, for a frozen
        // selection, hide departures before the frozen focus has any chance
        // to prove).
        if view_transfer_yields_to_per_window_lane(reply, t) {
            continue;
        }
        if !scope_actuatable(reply, ops, &out, &ws) {
            stats.held += 1;
            continue;
        }
        if ops.read_view(&out).as_deref() == Some(ws.as_str()) {
            // Already shown: no write, no attempt. The core settles from
            // the staged echo itself; a redundant no-op switch would only
            // fabricate a setter row.
            continue;
        }
        if t.held || effects.is_view_spent(&op) {
            // Held or already attempted: a failed switch cannot prove
            // non-execution, so retrying could fight a user who switched
            // away after an executed attempt. Late target proof above
            // reports nothing; this fence is never rearmed by other
            // proofs. The core derives any third-location supersession
            // from staged echoes plus retained raw evidence.
            stats.held += 1;
            continue;
        }
        // Narrow hung-hide guard: this combined switch is the authority
        // that reveals entering members, but an entering shown target
        // whose committed hide is still unconfirmed may yet read visible
        // and land hidden after the switch. Switch only once an exact
        // fresh read proves every such target hidden; until then hold
        // before the view op is spent, so the retained transfer retries
        // and no per-window duplicate reveal is needed. Unmarked targets
        // keep the existing path unchanged.
        let marked_unproven = reply
            .windows
            .iter()
            .filter(|row| {
                row.output == t.target_output
                    && row.workspace == ws
                    && row.visibility.is_none_or(|visibility| visibility.shown)
            })
            .any(|row| {
                token_uncertain_hide_unproven_hidden(ops, fresh, &row.lifetime.0, gate.current_obs)
            });
        if marked_unproven {
            stats.held += 1;
            continue;
        }
        if !ensure_fresh(reply, gate, entry_obs, ops) {
            stats.stopped_mid_apply = true;
            break;
        }
        // The nonactivating lane only for a pure view matching the retained
        // focus request's proven live homing. Everything else stays pumped.
        let na = reply.focus_request.as_ref().is_some_and(|request| {
            request.target.window_id().is_some_and(|window| {
                ops.read_homing(&window.0)
                    .is_some_and(|(o, w)| o == out && w == ws)
            })
        });
        // Arm the view phase immediately before dispatch; late proofs
        // cannot rearm it, so a possibly-executed switch never repeats.
        if !effects.mark_view_spent(&op) {
            stats.held += 1;
            continue;
        }
        let pre = ops.read_view(&out);
        let baseline = fresh.views.get(&out).cloned();
        let result = if na {
            ops.switch_view_nonactivating(&out, &ws)
        } else {
            ops.switch_view(&out, &ws)
        };
        let proof = ops.read_view(&out);
        // Mechanical facts only: the raw attempt carries the observed
        // pre/baseline/post views; the setter boolean is never proof.
        view_out.push(LogicalViewWrite {
            operation_id: op.clone(),
            target_output: t.target_output.clone(),
            target_workspace: ws.clone(),
            disposition: frame_setter(result.as_ref().ok().copied()),
            pre,
            post: proof.clone(),
            baseline,
            attempt_ms,
        });
        if result.is_ok() && proof.as_deref() == Some(ws.as_str()) {
            stats.view_writes += 1;
            stats.departures_hidden_mono_ms = Some(super::super::trace::log_mono_ms());
            if na {
                na_views.insert((out.clone(), ws.clone()));
            }
        } else {
            // Setter refusal, throw, or unreadable proof: the core holds
            // from its retained desire without re-actuation.
            stats.held += 1;
        }
        if gate.current_obs != entry_obs {
            stats.stopped_mid_apply = true;
            break;
        }
    }
    if stats.stopped_mid_apply {
        drain_visibility_posts(&mut stats, ops);
        drain_frame_posts(&mut stats, ops);
        finalize(&mut stats);
        return stats;
    }

    // 3b. Whole-workspace migration: membership-only moves under one stable
    // operation, then views. Floating (Untouched) targets actuate their
    // membership-coupled moves and views under the same mechanical gate
    // as standalone views: member frames ride only the core-owned
    // placement (floats carry none and preserve their frame), every
    // dispatch reports its raw attempt, and the core owns every verdict.
    // No view switches until ALL fresh member arrival proof is in: a
    // partial failure holds truthfully under the same id, and the paired
    // source refill actuates only after the target view proves. No verdict
    // is emitted here.
    for t in &reply.transfers {
        if !matches!(t.kind, TransferKind::Migration) {
            continue;
        }
        if gate.current_obs != entry_obs {
            stats.stopped_mid_apply = true;
            break;
        }
        let op = t.operation_id.clone();
        let out = t.target_output.0.clone();
        let ws = t.target_workspace.clone();
        if !scope_actuatable(reply, ops, &out, &ws) {
            stats.held += 1;
            continue;
        }
        let members: Vec<String> = reply
            .windows
            .iter()
            .filter(|w| w.output.0 == out && w.workspace == ws)
            .map(|w| w.lifetime.0.clone())
            .collect();
        // A memberless migration carries no membership phase: the target and
        // refill views below still actuate. Only unknown (unbaselined)
        // members hold; an empty set proceeds to the view gates.
        if members.iter().any(|id| !fresh.baseline.contains_key(id)) {
            stats.held += 1;
            continue;
        }
        for id in &members {
            let base = &fresh.baseline[id];
            if migration_member_proven(ops, reply, fresh, id, &out, &ws) {
                stats.migration_total += 1;
                stats.migration_proven += 1;
                continue;
            }
            stats.migration_total += 1;
            if t.held || effects.is_member_attempted(&op, id) {
                // Held or already attempted: a possibly-executed write
                // never repeats. The core holds from its retained raw
                // evidence until arrival proves.
                stats.held += 1;
                continue;
            }
            let Some(home) = ops.read_homing(id) else {
                stats.held += 1;
                continue;
            };
            if base.workspace.is_empty() {
                // Unknown preimage (missing receipts): never positive
                // third-location evidence and never a dispatch. Hold
                // without reporting so the migration retries on the next
                // proven observation.
                stats.held += 1;
                continue;
            }
            let at_source = home.0 == base.output && home.1 == base.workspace;
            let partial_progress = (home.0 == out && home.1 == base.workspace)
                || (home.0 == base.output && home.1 == ws);
            if !at_source && !partial_progress {
                // Live homing off both the source and the target: hold
                // without dispatch and report nothing. The core derives
                // external supersession from staged observation.
                stats.held += 1;
                continue;
            }
            if !ensure_fresh(reply, gate, entry_obs, ops) {
                stats.stopped_mid_apply = true;
                break;
            }
            match pre_setter_ok(
                gate,
                entry_obs,
                ops,
                base,
                &fresh.stored_tags,
                SetterKind::Membership,
            ) {
                Gate::Hold => {
                    // Row-local safety drift: skip this member but keep
                    // converging the rest; the all-homed check below holds
                    // the operation truthfully until every arrival proves.
                    stats.held += 1;
                    continue;
                }
                Gate::Stop => {
                    stats.stopped_mid_apply = true;
                    break;
                }
                Gate::Pass => {}
            }
            // Arm the member phase immediately before dispatch so a
            // possibly-executed write never repeats.
            effects.mark_member_attempted(&op, id);
            // Migration members ride their core-owned desired frames as
            // actuation targets exactly like window transfers (tiled
            // slots and sessionless cross-output placements); floats and
            // frameless holds carry none and preserve their frame.
            let member_frame = reply
                .windows
                .iter()
                .find(|row| row.lifetime.0 == *id)
                .map(|row| {
                    if row.floating || base.floating {
                        None
                    } else {
                        row.effective_frame
                    }
                })
                .unwrap_or(None);
            let before = ops.read_homing(id);
            let moved = ops.move_membership(id, &out, &ws, member_frame);
            // Mechanical facts only, staged before any early-invalidation
            // break so the raw attempt survives racing input: the setter
            // boolean is never proof. The core derives arrival, refusal, and
            // ambiguity from this raw attempt plus the staged observation.
            let post = ops.read_homing(id);
            member_out.push(MemberAttempt {
                operation_id: op.clone(),
                window: tiler_core::directional::WindowId(id.clone()),
                target_output: t.target_output.clone(),
                target_workspace: ws.clone(),
                disposition: MemberDisposition::Called(frame_setter(moved.as_ref().ok().copied())),
                pre: homing_pair(before),
                post: homing_pair(post),
                attempt_ms,
            });
            if gate.current_obs != entry_obs {
                stats.held += 1;
                stats.stopped_mid_apply = true;
                break;
            }
            if moved.is_ok() && migration_member_proven(ops, reply, fresh, id, &out, &ws) {
                stats.membership_writes += 1;
                stats.migration_proven += 1;
            } else {
                // Explicit refusal, throw, or unreadable proof: the
                // reported raw attempt holds the core without re-actuation.
                stats.held += 1;
            }
        }
        if stats.stopped_mid_apply {
            break;
        }
        let all_homed = members
            .iter()
            .all(|id| migration_member_proven(ops, reply, fresh, id, &out, &ws));
        if !all_homed {
            // Partial arrival or partial failure holds truthfully under
            // the same id; the core owns the verdict over the raw
            // attempts, never a replay.
            stats.held += 1;
            continue;
        }
        // Target view only after every member arrival proof. The phase is
        // owned by the migration parent: late member proof never rearms an
        // attempted target view, and exact target proof reports nothing.
        // Successful members/views are never replayed.
        if ops.read_view(&out).as_deref() != Some(ws.as_str()) {
            if effects.is_view_spent(&op) {
                // Late member proof never rearms an attempted target view:
                // silent hold without another switch.
                stats.held += 1;
                continue;
            }
            // Same hung-hide guard as pass 3, over this migration's exact
            // entering members: the target switch reveals them, so hold
            // before spending the migration view op while any member's
            // committed hide is unconfirmed and not proven hidden.
            // Ordering is unchanged: the refill below still runs only
            // after the target view proves.
            if members
                .iter()
                .any(|id| token_uncertain_hide_unproven_hidden(ops, fresh, id, gate.current_obs))
            {
                stats.held += 1;
                continue;
            }
            if !ensure_fresh(reply, gate, entry_obs, ops) {
                stats.stopped_mid_apply = true;
                break;
            }
            if !effects.mark_view_spent(&op) {
                // Raced arming: another phase spent it first; silent hold.
                stats.held += 1;
                continue;
            }
            let pre = ops.read_view(&out);
            let baseline = fresh.views.get(&out).cloned();
            let result = ops.switch_view(&out, &ws);
            let proof = ops.read_view(&out);
            // The proof decides locally, never the setter boolean: a
            // throw that still landed proceeds to refill.
            view_out.push(LogicalViewWrite {
                operation_id: op.clone(),
                target_output: t.target_output.clone(),
                target_workspace: ws.clone(),
                disposition: frame_setter(result.as_ref().ok().copied()),
                pre,
                post: proof.clone(),
                baseline,
                attempt_ms,
            });
            if proof.as_deref() == Some(ws.as_str()) {
                if result.is_ok() {
                    stats.view_writes += 1;
                    stats.departures_hidden_mono_ms = Some(super::super::trace::log_mono_ms());
                }
            } else {
                stats.held += 1;
                continue;
            }
        }
        // Paired source refill only after the target view proves: never
        // ahead of arrival. The refill is the View whose `parent` names
        // this migration. It owns its own view phase under the actual
        // refill id, with its own held/actuation/spent gates: a floating
        // (Untouched) refill actuates exactly like a standalone floating
        // view once the target proof is in.
        if let Some(refill) = reply.transfers.iter().find(|v| {
            matches!(v.kind, TransferKind::View) && v.parent.as_deref() == Some(op.as_str())
        }) {
            let refill_out = refill.target_output.0.clone();
            let refill_ws = refill.target_workspace.clone();
            if ops.read_view(&refill_out).as_deref() == Some(refill_ws.as_str()) {
                // Already shown: nothing to report; the core settles from
                // the staged echo itself.
            } else if refill.held
                || !scope_actuatable(reply, ops, &refill_out, &refill_ws)
                || effects.is_view_spent(&refill.operation_id)
            {
                // Held, scope-held, or already attempted refill:
                // never switch a view that must remain untouched. The
                // core derives any third-location supersession from
                // staged echoes plus retained raw evidence.
                stats.held += 1;
                continue;
            } else {
                // Same hung-hide guard over the refill's entering rows
                // (homed on the refill target): hold before spending the
                // refill op while any of them carries an unconfirmed hide
                // not yet proven hidden by an exact fresh read.
                let refill_marked_unproven = reply
                    .windows
                    .iter()
                    .filter(|row| row.output == refill.target_output && row.workspace == refill_ws)
                    .any(|row| {
                        token_uncertain_hide_unproven_hidden(
                            ops,
                            fresh,
                            &row.lifetime.0,
                            gate.current_obs,
                        )
                    });
                if refill_marked_unproven {
                    stats.held += 1;
                    continue;
                }
                if !ensure_fresh(reply, gate, entry_obs, ops) {
                    stats.stopped_mid_apply = true;
                    break;
                }
                let pre = ops.read_view(&refill_out);
                let baseline_refill = fresh.views.get(&refill_out).cloned();
                if !effects.mark_view_spent(&refill.operation_id) {
                    // Raced arming: silent hold without another switch.
                    stats.held += 1;
                    continue;
                }
                let result = ops.switch_view(&refill_out, &refill_ws);
                let proof = ops.read_view(&refill_out);
                view_out.push(LogicalViewWrite {
                    operation_id: refill.operation_id.clone(),
                    target_output: refill.target_output.clone(),
                    target_workspace: refill_ws.clone(),
                    disposition: frame_setter(result.as_ref().ok().copied()),
                    pre,
                    post: proof.clone(),
                    baseline: baseline_refill,
                    attempt_ms,
                });
                if proof.as_deref() == Some(refill_ws.as_str()) {
                    if result.is_ok() {
                        stats.view_writes += 1;
                        stats.departures_hidden_mono_ms = Some(super::super::trace::log_mono_ms());
                    }
                } else {
                    stats.held += 1;
                    continue;
                }
            }
        }
        if gate.current_obs != entry_obs {
            stats.stopped_mid_apply = true;
            break;
        }
    }
    if stats.stopped_mid_apply {
        drain_visibility_posts(&mut stats, ops);
        drain_frame_posts(&mut stats, ops);
        finalize(&mut stats);
        return stats;
    }

    focus::apply_focus_requests(
        reply,
        fresh,
        ops,
        gate,
        entry_obs,
        effects,
        &mut stats,
        focus_records,
        pending_focus,
        pending_visibility,
        in_flight,
        pending_foreground,
        pending_foreground_meta,
        &na_views,
        fg_baseline,
        entry_mono_ms,
        selection_focus_authority,
        attempt_ms,
    );

    // 4b. Departure hides after the focus decision. The per-window lane
    // re-reads the live foreground: without positive proof it records a
    // truthful not-called row (or takes the target's explicit fallback
    // path) and never hides; a non-Controlled or unreadable target emits no
    // row at all, so a transient hold never latches. The durable record
    // makes a possibly-executed hide at-most-once.
    stage_visibility_hides(
        reply,
        fresh,
        ops,
        gate,
        entry_obs,
        pending_visibility,
        visibility_writes,
        focus_records,
        &mut stats,
    );
    if stats.stopped_mid_apply {
        drain_visibility_posts(&mut stats, ops);
        drain_frame_posts(&mut stats, ops);
        finalize(&mut stats);
        return stats;
    }

    // 5. Cursor warp (C3): exact-once application of the one retained
    // request. Only `reply.warp_request` is acted on; there is no
    // point-only lane. The adapter requires the declared host capability,
    // the exact request target holding the live managed foreground, fresh
    // scope/frame/lifetime proof, a known and unchanged pointer generation
    // re-read immediately before the move, and a settable point. A failed
    // gate holds without spending so the core may re-publish the retained
    // request; a spent id never re-attempts, even after refusal or throw.
    // An already-there cursor satisfies the request with no setter call but
    // still spends the exact id (core retires only on `warpSpent`).
    if let Some(warp) = reply.warp_request.as_ref() {
        let id = warp.id.as_str();
        let (x, y) = warp.point;
        if effects.spent_warps.contains(id) {
            // Duplicate delivery/pass of an already-spent request id.
        } else if !ops.warp_capable() {
            // Capability refused: no call, no spend, request retained.
            stats.held += 1;
        } else if gate.current_obs != entry_obs
            || !gate.fresh_reply(reply)
            || !ensure_fresh(reply, gate, entry_obs, ops)
        {
            stats.stopped_mid_apply = true;
        } else {
            let settable = warp_point_settable(x, y);
            let foreground_exact =
                ops.foreground_managed().as_deref() == Some(warp.target.0.as_str());
            if !settable || !foreground_exact {
                stats.held += 1;
            } else {
                match fresh.baseline.get(&warp.target.0) {
                    None => {
                        stats.held += 1;
                    }
                    Some(base) => {
                        match pre_setter_ok(
                            gate,
                            entry_obs,
                            ops,
                            base,
                            &fresh.stored_tags,
                            SetterKind::Membership,
                        ) {
                            Gate::Hold => {
                                stats.held += 1;
                            }
                            Gate::Stop => {
                                stats.stopped_mid_apply = true;
                            }
                            Gate::Pass => {
                                // Switch-before-focus liveness on the live
                                // homing, which must still name the exact
                                // retained destination, plus the actual
                                // observed foreground: the focus must have
                                // landed, not merely been dispatched.
                                let shown =
                                    ops.read_homing(&warp.target.0).is_some_and(|(out, ws)| {
                                        out == warp.output.0
                                            && ws == warp.workspace.0
                                            && scope_controlled(reply, &out, &ws)
                                            && ops.read_view(&out).as_deref() == Some(ws.as_str())
                                    });
                                if !shown || !ops.is_foreground(&warp.target.0) {
                                    stats.held += 1;
                                } else if ops.read_cursor() == Some((x, y)) {
                                    // Already there: no setter call, but the
                                    // exact id is spent so core retires it.
                                    effects.mark_warp_spent(id);
                                } else if warp.pointer_baseline.is_none()
                                    || ops.pointer_activity() != warp.pointer_baseline
                                {
                                    // Unknown or newer raw-input pointer
                                    // activity: user motion wins, no call and
                                    // no spend so a later reply may still act.
                                    stats.held += 1;
                                } else {
                                    // Mark BEFORE the one setter attempt: a
                                    // refusal or throw still spends the id,
                                    // and a duplicate never retries.
                                    effects.mark_warp_spent(id);
                                    match ops.move_cursor(x, y) {
                                        Err(()) => {
                                            stats.stopped_mid_apply = true;
                                        }
                                        Ok(false) => {
                                            stats.held += 1;
                                        }
                                        Ok(true) => {
                                            stats.cursor_warps += 1;
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        if gate.current_obs != entry_obs {
            stats.stopped_mid_apply = true;
        }
    }

    drain_visibility_posts(&mut stats, ops);
    drain_frame_posts(&mut stats, ops);
    finalize(&mut stats);
    stats
}
