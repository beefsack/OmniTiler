//! Command routing through the single owner: the shared dispatch
//! core, full/superseded legs, core-only catch-up, and observe-and-
//! command entrypoints.

use super::super::FullscreenMeta;
use super::super::world_capture::capture_world;
use super::super::world_diff::{FreshHost, NativeOps};
use super::super::world_native::{LiveNative, NativePrimitives};
use super::super::{MonitorArea, ObservedWindow, RetainedRow, TileLoop, live_foreground_window};
#[cfg(test)]
use super::COMMAND_APPLY_COUNT;
use super::admission::{admit_observed, admit_retained, refresh_intent_snapshot, snapshot_frames};
use super::apply_diag::world_command_kind;
use super::apply_diag::{
    apply_diag_value, attach_warp_witness, fresh_route_value, log_apply_diag, receipt_proof_changed,
};
use super::receipts::{ack_close_receipts, merge_applied_transfers};
use super::run_observation_tick;
use super::{CommandApplyMode, WorldCommandOutcome, read_tick_fullscreen_meta};
use std::collections::{BTreeMap, HashMap};
use tiler_core::world_report::{RendererInput, WorldCommand};

/// Core-only observation catch-up for the superseded command leg: dispatch
/// one observation, deliver through the staged production path, and
/// acknowledge the exact carried receipts with no native planning or
/// application. The diff applied watermark, trace proof, gesture stash,
/// proven receipt maps, and hidden seeds all stay untouched: those belong to
/// latest full pass. Neither apply oracle counter moves. Returns the
/// dispatched report (the caller ignores it); stale/ignored ack outcomes
/// keep the fence with no loop, no timer, no wait.
/// The admission preamble is identical to the full-leg dispatch preamble
/// (mechanical binding only, fail-closed): it may bind newly proven members
/// exactly as a full-leg tick would, so this leg is native-free only in the
/// plan/apply sense, never in the admission sense.
#[allow(clippy::too_many_arguments)]
pub(super) fn run_observation_core_only(
    state: &mut TileLoop,
    me: &crate::model::ProcessIdentity,
    observed: &[ObservedWindow],
    retained: &[RetainedRow],
    areas: &[MonitorArea],
    foreground_hwnd: u64,
    fulls: &[tiler_core::geometry::Rect],
    cursor: Option<(i32, i32)>,
) -> Option<tiler_core::world_report::WorldReportV4> {
    let trace = state.trace;
    let tick = state.tick;
    let log_path = state.log_path.clone();
    admit_observed(state, me, observed);
    admit_retained(state, me, retained, areas);
    refresh_intent_snapshot(state);
    snapshot_frames(state, observed);
    super::super::rows::refresh_world_hints(state, observed, retained);
    let presentation_native_order = state.last_native_order.clone();
    let gesture = state.gesture_ingress(cursor);
    let hit_hwnd = super::super::observation::cursor_hit_hwnd(cursor);
    let (presentation_foreground, presentation_chord, presentation_move) =
        state.presentation_tick_inputs(me, fulls, foreground_hwnd, observed);
    // Project-suppressed claim rows carry their own lightweight live reads
    // (T4), exactly like the full observation tick: built before the
    // disjoint split so capture stays pure over the seam.
    let hidden_reads =
        super::super::world_capture::hidden_claim_reads(&state.hidden_claims, Some(observed));
    let TileLoop {
        ref mut world,
        ref member_tokens,
        ref member_identity,
        ref member_tags,
        ref mut member_rects,
        ref mut float_rects,
        ref hint_logged,
        ref intent_snapshot,
        ref born_fullscreen,
        ref born_first_exit,
        ref fixed_auto_seen,
        ref mut hidden_claims,
        ref minimized_omitted,
        ref mut pending_closed,
        ref scope,
        ref settings_live,
        ref output_tokens,
        ref monitor_identities,
        ref active_output,
        ref mut applied_homing,
        ref mut applied_views,
        ref active,
        ..
    } = *state;
    // Canonical fullscreen ownership for this tick's bound lifetimes,
    // exactly like the full observation tick: a window that first admits
    // during this core-only catch-up carries its owner metadata and intent
    // record into the report instead of losing restart intent. A failed read
    // leaves its key absent (unknown, never inferred).
    let fullscreen_meta: BTreeMap<crate::native_guards::WindowKey, FullscreenMeta> = member_tokens
        .keys()
        .filter_map(|key| read_tick_fullscreen_meta(key.hwnd).map(|meta| (key.clone(), meta)))
        .collect();
    world.invalidate();
    let tick_ms = super::super::trace::log_mono_ms();
    let mut inputs = TileLoop::owner_inputs(
        member_tokens,
        member_identity,
        member_tags,
        member_rects,
        float_rects,
        hint_logged,
        born_fullscreen,
        born_first_exit,
        fixed_auto_seen,
        hidden_claims,
        minimized_omitted,
        pending_closed,
        scope,
        settings_live,
        output_tokens,
        monitor_identities,
        active_output.as_str(),
        applied_homing,
        applied_views,
        active,
        cursor,
        hit_hwnd,
        gesture.clone(),
        presentation_foreground.clone(),
        presentation_chord,
        presentation_move.clone(),
        presentation_native_order.clone(),
    );
    inputs.hidden_reads = Some(&hidden_reads);
    inputs.fullscreen_meta = Some(&fullscreen_meta);
    inputs.intent_storage = Some(intent_snapshot);
    let report = match world.try_dispatch_observation(
        &inputs,
        Some(observed),
        retained,
        areas,
        foreground_hwnd,
        tick_ms,
    ) {
        Ok(report) => report,
        Err(_) => return None,
    };
    let outcome = world.deliver_production_traced(&report, trace);
    let (delivery, reply) = match outcome {
        tiler_core::world_engine::WorldOutcome::Accepted(reply) => ("accepted", reply),
        tiler_core::world_engine::WorldOutcome::Duplicate(reply) => ("duplicate", reply),
        tiler_core::world_engine::WorldOutcome::CommandConsumed(reply) => {
            ("command-consumed", reply)
        }
        tiler_core::world_engine::WorldOutcome::Rejected { .. } => {
            world.note_rejected_or_lost(&report.request_id);
            return None;
        }
    };
    // Honest row, never a native outcome: this leg planned/applied nothing.
    super::super::trace::log_json_at(
        &log_path,
        serde_json::json!({
            "event": "world-apply",
            "tick": tick,
            "request": report.request_id.clone(),
            "delivery": delivery,
            "command": "observation",
            "native": "catchup-core-only-skipped",
        }),
    );
    let _ = ack_close_receipts(&mut *world, pending_closed, &reply, applied_homing);
    // The report is returned for the offline catch-up regression; production
    // callers ignore it. Ack outcome keeps owning the fence exactly as before.
    Some(report)
}

/// Shared command dispatch core: admission preamble, catch-up fence check
/// (superseded leg only), capture, single dispatch, deliver, then either the
/// full native plan/apply pass (`Apply`) or the superseded order-only tail
/// (`Superseded`). The superseded leg inspects the owed observation-only
/// catch-up before dispatching and services it once through a native-free
/// core-only observation on this turn's tick products, then dispatches the
/// command exactly once: no re-dispatch, no replay, no loop, no timer, no
/// wait. A refused superseded command stays dropped; the next command's own
/// pre-dispatch inspection services any fence still owed. The full leg keeps
/// its existing behavior: a refused command stays dropped while owed
/// catch-up is applied natively through the observation path on this turn's
/// tick products. Either leg services a core rejection's newly armed fence
/// synchronously on this turn's tick products (natively on the full leg,
/// core-only on the superseded leg); the rejected command stays dropped
/// (never queued, never replayed).
// Ten inputs are the disjoint production command products plus the leg
// mode; bundling would hide the borrow split the runtime relies on.
#[allow(clippy::too_many_arguments)]
pub(super) fn run_world_command_impl(
    state: &mut TileLoop,
    me: &crate::model::ProcessIdentity,
    store: &crate::storage::LedgerStore,
    dir: &std::path::Path,
    observed: &[ObservedWindow],
    retained: &[RetainedRow],
    areas: &[MonitorArea],
    foreground_hwnd: u64,
    fulls: &[tiler_core::geometry::Rect],
    command: WorldCommand,
    cursor: Option<(i32, i32)>,
    mode: CommandApplyMode,
    renderer_input: Option<RendererInput>,
) -> Option<WorldCommandOutcome> {
    let trace = state.trace;
    let tick = state.tick;
    let log_path = state.log_path.clone();
    let command_kind = world_command_kind(&command);
    // Command-receipt clock, sampled at command entry before the admission
    // preamble below (binding/claim caches, catch-up fence service). Every
    // `recv_mono_ms` on this leg uses this stamp, never the post-preamble
    // dispatch clock, so receipt-to-phase latency starts at actual receipt.
    let recv_mono_ms = super::super::trace::log_mono_ms();
    admit_observed(state, me, observed);
    admit_retained(state, me, retained, areas);
    refresh_intent_snapshot(state);
    snapshot_frames(state, observed);
    super::super::rows::refresh_world_hints(state, observed, retained);
    // Superseded fence first: when observation-only catch-up is owed, service
    // it once through the native-free core-only observation before the single
    // command dispatch below, so the dispatch itself never meets a fence this
    // turn armed. The full leg never runs this: its post-refusal path below
    // applies owed catch-up natively instead.
    if mode == CommandApplyMode::Superseded && state.world.catchup_required() {
        let _ = run_observation_core_only(
            state,
            me,
            observed,
            retained,
            areas,
            foreground_hwnd,
            fulls,
            cursor,
        );
    }
    // The native stacking snapshot stashed by the latest observation;
    // capture maps it to opaque lifetimes for the pager order.
    let presentation_native_order = state.last_native_order.clone();
    // Normalized presentation ingress rides this tick's capture (stage 4a):
    // computed before the disjoint split borrows the loop.
    let gesture = state.gesture_ingress(cursor);
    // Raw cursor-hit HWND for the same tick as the cursor sample: the
    // exact managed binding resolves in capture over the owner tables.
    // `None` whenever the cursor itself is unsampled (game lane,
    // unreadable), so a hit never travels without its position.
    let hit_hwnd = super::super::observation::cursor_hit_hwnd(cursor);
    // Normalized presentation ingress rides this tick's capture (stage 5),
    // like the observation path. Focused-fullscreen presentation suspension
    // is core-owned; the adapter never blanks the ingress.
    let (presentation_foreground, presentation_chord, presentation_move) =
        state.presentation_tick_inputs(me, fulls, foreground_hwnd, observed);
    // Project-suppressed claim rows carry their own lightweight live reads
    // (T4): built here, before the disjoint split, so capture stays pure
    // over the seam. A failed read leaves its key absent and that claim's
    // scope holds.
    let hidden_reads =
        super::super::world_capture::hidden_claim_reads(&state.hidden_claims, Some(observed));
    // Disjoint borrows: `world` mutably alongside every read-only input
    // field, never the whole loop (see `TileLoop::owner_inputs`).
    let TileLoop {
        ref mut world,
        ref member_tokens,
        ref member_identity,
        ref member_tags,
        ref mut member_rects,
        ref mut float_rects,
        ref intent_snapshot,
        ref hint_logged,
        ref born_fullscreen,
        ref born_first_exit,
        ref fixed_auto_seen,
        ref mut hidden_claims,
        ref minimized_omitted,
        ref mut pending_closed,
        ref scope,
        ref scope_hosts,
        ref settings_live,
        ref output_tokens,
        ref monitor_identities,
        ref active_output,
        ref mut applied_homing,
        ref mut applied_views,
        ref active,
        ..
    } = *state;
    // Canonical fullscreen ownership for this command tick's bound
    // lifetimes, built before both captures below (capture stays pure over
    // the seam). A failed read leaves its key absent: unknown/app-owned
    // fullscreen, never an inferred desire.
    let fullscreen_meta: BTreeMap<crate::native_guards::WindowKey, FullscreenMeta> = member_tokens
        .keys()
        .filter_map(|key| {
            super::super::read_fullscreen_meta(key.hwnd).map(|meta| (key.clone(), meta))
        })
        .collect();
    world.invalidate();
    // One monotonic sample for this command tick (same contract as the
    // observation path above).
    let tick_ms = super::super::trace::log_mono_ms();
    let report = {
        let mut inputs = TileLoop::owner_inputs(
            member_tokens,
            member_identity,
            member_tags,
            member_rects,
            float_rects,
            hint_logged,
            born_fullscreen,
            born_first_exit,
            fixed_auto_seen,
            hidden_claims,
            minimized_omitted,
            pending_closed,
            scope,
            settings_live,
            output_tokens,
            monitor_identities,
            active_output.as_str(),
            applied_homing,
            applied_views,
            active,
            cursor,
            hit_hwnd,
            gesture.clone(),
            presentation_foreground.clone(),
            presentation_chord,
            presentation_move.clone(),
            presentation_native_order.clone(),
        );
        inputs.hidden_reads = Some(&hidden_reads);
        inputs.fullscreen_meta = Some(&fullscreen_meta);
        inputs.intent_storage = Some(intent_snapshot);
        match world.try_dispatch_command(
            &inputs,
            Some(observed),
            retained,
            areas,
            foreground_hwnd,
            tick_ms,
            command,
            renderer_input,
        ) {
            Ok(report) => report,
            // Observation-only catch-up is pending or the owner is busy:
            // the command never dispatched (never queued, never replayed),
            // so no cached reply may stand in as its outcome. The caller
            // resubmits after the next observation tick runs the catch-up.
            // Unconditional bounded refusal row (trace-independent) so a
            // live leg can tell dispatch fences from core refusals: the
            // existing `world-apply` diag only runs on accepted replies
            // under trace, so rejected commands previously left no row.
            Err(dispatch) => {
                let reason = match dispatch {
                    super::super::world_sequencer::DispatchError::Busy => "busy",
                    super::super::world_sequencer::DispatchError::CatchupRequired => {
                        "catchup-required"
                    }
                    super::super::world_sequencer::DispatchError::CountersExhausted => {
                        "counters-exhausted"
                    }
                };
                super::super::trace::log_json_at(
                    &log_path,
                    serde_json::json!({
                        "event": "world-apply",
                        "tick": tick,
                        "recv_mono_ms": recv_mono_ms,
                        "delivery": "dispatch-refused",
                        "command": command_kind,
                        "reason": reason,
                    }),
                );
                let catchup_owed = matches!(
                    dispatch,
                    super::super::world_sequencer::DispatchError::CatchupRequired
                );
                // The superseded leg already serviced the fence before its
                // single dispatch: a refusal here (fence still owed, busy
                // flight, exhausted counters) drops the command honestly with
                // no second service and no re-dispatch. The next command's
                // own pre-dispatch inspection services any fence still owed.
                if mode == CommandApplyMode::Superseded {
                    return None;
                }
                if catchup_owed {
                    // Owed catch-up serviced synchronously on this turn's
                    // tick products: the fence stays (the refused command
                    // never queues or replays) but the next command must
                    // not strand behind an idle wait for an unrelated
                    // wake. Unserviceable fences (busy flight, exhausted
                    // counters) keep today's behavior.
                    run_observation_tick(
                        state,
                        me,
                        store,
                        dir,
                        observed,
                        retained,
                        areas,
                        foreground_hwnd,
                        fulls,
                        cursor,
                    );
                }
                return None;
            }
        }
    };
    let outcome = world.deliver_production_traced(&report, trace);
    let result = world.last_command_result();
    let (delivery, reply) = match outcome {
        tiler_core::world_engine::WorldOutcome::Accepted(reply) => ("accepted", reply),
        tiler_core::world_engine::WorldOutcome::Duplicate(reply) => ("duplicate", reply),
        tiler_core::world_engine::WorldOutcome::CommandConsumed(reply) => {
            ("command-consumed", reply)
        }
        tiler_core::world_engine::WorldOutcome::Rejected { kind, message } => {
            // Unconditional bounded core-refusal row (trace-independent):
            // `kind`/`message` are the core fixed refusal vocabulary, never
            // payload bytes. Without this, a refused command (e.g. the live
            // `migrate-unverified` fence) leaves no `world-apply` row at all.
            super::super::trace::log_json_at(
                &log_path,
                serde_json::json!({
                    "event": "world-apply",
                    "tick": tick,
                    "recv_mono_ms": recv_mono_ms,
                    "request": report.request_id.clone(),
                    "delivery": "rejected",
                    "command": command_kind,
                    "reject_kind": kind,
                    "reject_message": message,
                }),
            );
            world.note_rejected_or_lost(&report.request_id);
            // The rejection just armed observation-only catch-up; service
            // it synchronously on this turn's tick products instead of
            // stranding the next command behind an unrelated wake. The full
            // leg applies it natively; the superseded leg stays native-free
            // (core-only). Either way the rejected command stays dropped
            // (never queued, never replayed).
            if mode == CommandApplyMode::Superseded {
                let _ = run_observation_core_only(
                    state,
                    me,
                    observed,
                    retained,
                    areas,
                    foreground_hwnd,
                    fulls,
                    cursor,
                );
            } else {
                run_observation_tick(
                    state,
                    me,
                    store,
                    dir,
                    observed,
                    retained,
                    areas,
                    foreground_hwnd,
                    fulls,
                    cursor,
                );
            }
            return None;
        }
    };
    if mode == CommandApplyMode::Superseded {
        // Order-only tail: the core incorporated this report under
        // `delivery`, but this leg plans/applies zero native writes itself.
        // Fence service on this leg is likewise native-free (the pre-dispatch
        // core-only observation above, or the core-only service on a core
        // rejection); only the full leg applies catch-up natively. The latest
        // reply's own `world-apply` row carries the actual native outcome;
        // this row must never read as one.
        super::super::trace::log_json_at(
            &log_path,
            serde_json::json!({
                "event": "world-apply",
                "tick": tick,
                "recv_mono_ms": recv_mono_ms,
                "request": report.request_id.clone(),
                "delivery": delivery,
                "command": command_kind,
                "native": "superseded-skipped",
            }),
        );
        let ack_outcome = ack_close_receipts(&mut *world, pending_closed, &reply, applied_homing);
        match ack_outcome {
            // Incorporated and current: obligations acked, desired snapshot
            // advanced core-side, but NO native planning, NO applied
            // watermark, NO trace proof, NO gesture clearing. The latest
            // full pass owns all of those.
            super::super::world_sequencer::AckOutcome::Applied(_) => {
                return Some(WorldCommandOutcome { reply, result });
            }
            // Stale but correlated: incorporation acked where it happened,
            // catch-up scheduled. Return the cached reply like the full
            // path so the caller can still count the command as ordered;
            // the next dispatch services the owed catch-up through the
            // same fence as today.
            super::super::world_sequencer::AckOutcome::Stale(_) => {
                return world
                    .last_reply()
                    .cloned()
                    .map(|reply| WorldCommandOutcome { reply, result });
            }
            super::super::world_sequencer::AckOutcome::Ignored { .. } => return None,
        }
    }
    let mut inputs = TileLoop::owner_inputs(
        member_tokens,
        member_identity,
        member_tags,
        member_rects,
        float_rects,
        hint_logged,
        born_fullscreen,
        born_first_exit,
        fixed_auto_seen,
        hidden_claims,
        minimized_omitted,
        pending_closed,
        scope,
        settings_live,
        output_tokens,
        monitor_identities,
        active_output.as_str(),
        applied_homing,
        applied_views,
        active,
        cursor,
        hit_hwnd,
        gesture.clone(),
        presentation_foreground.clone(),
        presentation_chord,
        presentation_move.clone(),
        presentation_native_order.clone(),
    );
    inputs.hidden_reads = Some(&hidden_reads);
    inputs.fullscreen_meta = Some(&fullscreen_meta);
    inputs.intent_storage = Some(intent_snapshot);
    let captured = capture_world(&inputs, Some(observed), retained, areas, foreground_hwnd);
    let fresh = FreshHost::from_sources(&inputs, observed, retained, &captured);
    let (homing, rings, views) = world.core_projections();
    let proven_homing = applied_homing.clone();
    let proven_views = applied_views.clone();
    let mut desired_frames = HashMap::new();
    for row in &reply.windows {
        if !row.floating
            && let Some(target) = row.effective_frame
        {
            desired_frames.insert(row.lifetime.0.clone(), target);
        }
    }
    let mut native = LiveNative::assemble(
        me,
        fulls,
        output_tokens,
        homing,
        rings,
        views,
        desired_frames,
        areas.to_vec(),
        proven_homing,
        proven_views,
        member_tokens,
        member_tags,
        member_identity,
        hidden_claims,
        intent_snapshot,
        scope,
        scope_hosts,
        store,
        dir,
        active,
        NativePrimitives::default(),
    );
    native.set_diagnostics_trace(trace);
    world.sync_diff_gate();
    let mut frame_attempts = Vec::new();
    let mut member_attempts = Vec::new();
    let mut view_attempts = Vec::new();
    let mut stats = world.apply_accepted(
        &reply,
        &fresh,
        &mut native,
        &mut frame_attempts,
        &mut member_attempts,
        &mut view_attempts,
        tick_ms,
    );
    #[cfg(test)]
    COMMAND_APPLY_COUNT.with(|slot| slot.set(slot.get() + 1));
    let hover_hit = captured.cursor_hit.as_ref().map(|hit| hit.0.clone());
    let hover_changed = world.hover_trace_changed(
        hover_hit.as_deref(),
        &captured.focused_global,
        captured.focus_follows_cursor,
    );
    // Bounded accepted trace-proof snapshot (TRACE-ONLY), same contract
    // as the observation path: command-consumed replies incorporate like
    // accepted ones, so they capture too; duplicates never relabel.
    let fresh_run = delivery != "duplicate";
    // Proven receipt snapshot plus raw-attempt post proofs (see the
    // observation path): re-proof of unchanged homing plus exact proven
    // arrivals with independent fresh revalidation. Never wholesale desire.
    //
    // Same deferred-emission order as the observation path: the existing
    // `receipt_updates` reads yield fresh final full-view state plus the
    // fresh homing arrival proof first, the world-apply JSON builds after,
    // with the owner-clock stamp immediately after `receipt_updates` and
    // both maps captured before merge. Trace-off builds no extra payload.
    let (mut proven_h, mut proven_v) = native.receipt_updates(&reply);
    let receipt_proof_mono_ms = if trace && fresh_run {
        Some(super::super::trace::log_mono_ms())
    } else {
        None
    };
    let mut receipt_views: Vec<(String, String)> = if trace && fresh_run {
        let mut rows: Vec<(String, String)> = proven_v
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        rows.sort();
        rows
    } else {
        Vec::new()
    };
    if trace && fresh_run {
        let mut homing_rows: Vec<(String, String, String)> = proven_h
            .iter()
            .map(|(token, (out, ws))| (token.clone(), out.clone(), ws.clone()))
            .collect();
        homing_rows.sort();
        stats.receipt_homing_total = homing_rows.len();
        homing_rows.truncate(super::super::world_diff::MAX_RECEIPT_HOMING_DIAG);
        stats.receipt_homing = homing_rows;
        // Current-order arrival fallback: the post-apply receipt instant
        // proves arrival only when the staged pre-focus proof did not fire
        // this pass. Never overwrites the staged stamp with this later one.
        if stats.arrivals_visible_mono_ms.is_none() && !stats.receipt_homing.is_empty() {
            stats.arrivals_visible_mono_ms = receipt_proof_mono_ms;
        }
    }
    merge_applied_transfers(
        &reply,
        &member_attempts,
        &view_attempts,
        &fresh,
        &mut native,
        &mut proven_h,
        &mut proven_v,
    );
    let proof_row = if trace && fresh_run {
        let mut row = apply_diag_value(
            tick,
            &reply,
            delivery,
            command_kind,
            &stats,
            &member_attempts,
            &view_attempts,
            result.as_ref(),
            &frame_attempts,
            world.last_state_attempts(),
            fresh_route_value(
                &captured.focused_global,
                captured.cursor,
                captured.fresh_placement.as_wire_str(),
                captured.switch_target.as_wire_str(),
                world.engine().fresh_focus_trace(),
            ),
            hover_hit.clone(),
            captured.focus_follows_cursor,
            &report,
            &receipt_views,
            receipt_proof_mono_ms,
        );
        attach_warp_witness(&mut row, world.report_witness());
        row["recv_mono_ms"] = serde_json::json!(recv_mono_ms);
        Some(row)
    } else {
        receipt_views.clear();
        None
    };
    let receipt_changed = trace
        && fresh_run
        && receipt_proof_changed(
            &receipt_views,
            &stats.receipt_homing,
            stats.receipt_homing_total,
            world.trace_proof(),
        );
    let emitted = log_apply_diag(
        &log_path,
        trace,
        tick,
        &reply,
        delivery,
        command_kind,
        &stats,
        &member_attempts,
        &view_attempts,
        result.as_ref(),
        &frame_attempts,
        world.last_state_attempts(),
        fresh_route_value(
            &captured.focused_global,
            captured.cursor,
            captured.fresh_placement.as_wire_str(),
            captured.switch_target.as_wire_str(),
            world.engine().fresh_focus_trace(),
        ),
        hover_hit,
        captured.focus_follows_cursor,
        &report,
        &receipt_views,
        receipt_proof_mono_ms,
        world.report_witness(),
        hover_changed,
        receipt_changed,
        recv_mono_ms,
    );
    if emitted {
        world.note_hover_traced(
            captured.cursor_hit.as_ref().map(|hit| hit.0.clone()),
            captured.focused_global.clone(),
            captured.focus_follows_cursor,
        );
    }
    // Hide-commit snapshot seeds, routed exactly like the observation path
    // above (see `run_observation_tick`).
    let hidden_seeds = native.take_hidden_seeds();
    let reveals = native.take_reveals();
    drop(native);
    super::super::visibility_diag::emit_reveal_records(
        &log_path,
        tick,
        &format!("tick-{tick}"),
        &reveals,
    );
    super::super::world_native::apply_hidden_seeds(
        hidden_seeds,
        member_tokens,
        member_rects,
        float_rects,
        |key| {
            let storage = intent_snapshot.get(key);
            crate::native_guards::hidden_snapshot_uses_float(
                storage.is_some_and(|s| s.sticky_prior.is_some()),
                fixed_auto_seen.contains(key),
                born_first_exit.contains(key),
                storage.and_then(|s| s.float),
                born_fullscreen.contains(key),
            )
        },
    );
    // Durable marker storage is authoritative over the adapter's former
    // mechanical mirrors (deleted): the next tick re-reads the canonical
    // packed slot, so nothing can lead the native truth.
    for (token, home) in proven_h {
        applied_homing.insert(token, home);
    }
    for (output, view) in proven_v {
        applied_views.insert(output, view);
    }
    // Mechanical raw facts ride the next report exactly once per key
    // (latest wins); the core consumes each idempotently and reconciles
    // retained evidence across acknowledgement gaps.
    for attempt in frame_attempts {
        world.note_frame_attempt(attempt);
    }
    for attempt in member_attempts {
        world.note_member_attempt(attempt);
    }
    let ack_outcome = ack_close_receipts(&mut *world, pending_closed, &reply, applied_homing);
    match ack_outcome {
        super::super::world_sequencer::AckOutcome::Applied(_) => {
            world.note_diff_applied(&reply);
            // Incorporation proof only on a fresh run; a stale cached
            // reply never clears the stashed terminal. The paired
            // trace-proof advances here with the snapshot it proves.
            if fresh_run {
                TileLoop::clear_gesture_override_on_incorporation(
                    &mut state.gesture_override,
                    &reply,
                );
                world.note_trace_proof(proof_row);
            }
            Some(WorldCommandOutcome { reply, result })
        }
        // Stale command deliveries keep the existing cached-reply contract
        // (callers resubmit after the next observation tick runs the
        // owed catch-up); only the observation tick refuses to equate a
        // cached reply with a fresh run. A fresh run still clears a
        // matching stash even when the ack races stale.
        super::super::world_sequencer::AckOutcome::Stale(_) => {
            if delivery != "duplicate" {
                TileLoop::clear_gesture_override_on_incorporation(
                    &mut state.gesture_override,
                    &reply,
                );
            }
            world
                .last_reply()
                .cloned()
                .map(|reply| WorldCommandOutcome { reply, result })
        }
        super::super::world_sequencer::AckOutcome::Ignored { .. } => None,
    }
}

/// Route one explicit [`WorldCommand`] through the single owner: dispatch
/// with the command, deliver, apply, and acknowledge like the observation
/// path. The command is never queued or replayed: while observation-only
/// catch-up is pending the dispatch refuses and the caller resubmits after,
/// and a core rejection drops the command. Either fence services the owed
/// observation-only catch-up synchronously on this turn's tick products
/// before returning, so the next command never strands behind an idle wait
/// for an unrelated wake.
// Ten inputs are the disjoint production command products; bundling would
// hide the borrow split the runtime relies on.
#[allow(clippy::too_many_arguments)]
pub(in super::super) fn run_world_command(
    state: &mut TileLoop,
    me: &crate::model::ProcessIdentity,
    store: &crate::storage::LedgerStore,
    dir: &std::path::Path,
    observed: &[ObservedWindow],
    retained: &[RetainedRow],
    areas: &[MonitorArea],
    foreground_hwnd: u64,
    fulls: &[tiler_core::geometry::Rect],
    command: WorldCommand,
    cursor: Option<(i32, i32)>,
) -> Option<WorldCommandOutcome> {
    run_world_command_impl(
        state,
        me,
        store,
        dir,
        observed,
        retained,
        areas,
        foreground_hwnd,
        fulls,
        command,
        cursor,
        CommandApplyMode::Apply,
        None,
    )
}

/// Route one explicit [`WorldCommand`] that carries renderer input: the
/// revision actually drawn plus the exact core row the native hit selected.
/// Same dispatch/deliver/apply/acknowledge tail as [`run_world_command`]; the
/// optional input rides the report exactly as the adapter observed it, so the
/// core alone decides identity/home or `stale-render-target` refusal. `None`
/// is an ordinary command with no renderer row (tray/CLI/keyboard paths).
#[allow(clippy::too_many_arguments)]
pub(in super::super) fn run_world_command_with_renderer(
    state: &mut TileLoop,
    me: &crate::model::ProcessIdentity,
    store: &crate::storage::LedgerStore,
    dir: &std::path::Path,
    observed: &[ObservedWindow],
    retained: &[RetainedRow],
    areas: &[MonitorArea],
    foreground_hwnd: u64,
    fulls: &[tiler_core::geometry::Rect],
    command: WorldCommand,
    cursor: Option<(i32, i32)>,
    renderer_input: Option<RendererInput>,
) -> Option<WorldCommandOutcome> {
    run_world_command_impl(
        state,
        me,
        store,
        dir,
        observed,
        retained,
        areas,
        foreground_hwnd,
        fulls,
        command,
        cursor,
        CommandApplyMode::Apply,
        renderer_input,
    )
}

/// Route one explicit [`WorldCommand`] through the single owner WITHOUT
/// native application by the dispatch itself: dispatch with the command,
/// deliver, and acknowledge the exact carried receipts, but plan/apply zero
/// native writes on this leg.
///
/// Adapter-only structural latest-only scheduling for superseded pure
/// workspace selections: every queued command still orders through the core
/// exactly once (counters, engine adoption, and flight receipts advance per
/// command), while only the batch's latest reply runs the native planning
/// pass in [`run_world_command`]. No timers, waits, or staged-arrival
/// changes: owed observation-only catch-up is inspected before the single
/// dispatch and serviced once through a native-free core-only observation
/// (never the applying observation path), then the command dispatches
/// exactly once. A refused command stays dropped (never queued, never
/// re-dispatched); a rejected command stays dropped (never queued, never
/// replayed), with its newly armed fence serviced synchronously through the
/// same native-free core-only observation.
///
/// Never sets the selection-arrival grant (only the latest applied reply may
/// arm one; grants are never copied between reports), never touches the diff
/// gate's applied watermark or trace proof, and never clears the stashed
/// gesture override: those belong to the latest applied incorporation only.
/// Close receipts still prune on exact equality even with no apply: an
/// incorporated report acks what it carried, and nothing attempted is
/// reported as successfully applied (the caller logs `superseded`, never
/// `ok`). All native hidden-write/effect/exact-desktop/flight gates stay
/// intact because they run inside the latest reply's own apply pass,
/// unchanged; a stale latest effect still drops honestly under the existing
/// rule there.
///
/// Scope is pure selection bursts (see `workspace_tick`): barrier commands
/// always take the full path and flush any pending select first.
// Ten inputs are the disjoint production command products; bundling would
// hide the borrow split the runtime relies on.
#[allow(clippy::too_many_arguments)]
pub(in super::super) fn run_world_command_core_only(
    state: &mut TileLoop,
    me: &crate::model::ProcessIdentity,
    store: &crate::storage::LedgerStore,
    dir: &std::path::Path,
    observed: &[ObservedWindow],
    retained: &[RetainedRow],
    areas: &[MonitorArea],
    foreground_hwnd: u64,
    fulls: &[tiler_core::geometry::Rect],
    command: WorldCommand,
    cursor: Option<(i32, i32)>,
) -> Option<WorldCommandOutcome> {
    run_world_command_impl(
        state,
        me,
        store,
        dir,
        observed,
        retained,
        areas,
        foreground_hwnd,
        fulls,
        command,
        cursor,
        CommandApplyMode::Superseded,
        None,
    )
}

/// Observe once through the production observation path and route one
/// [`WorldCommand`] core-only (no native planning or application on the
/// command leg). Enumeration failure (`None`) holds with no dispatch.
/// Returns the incorporated reply when the owner ordered it, so the caller
/// can count every queued command while no native planning or application
/// runs until the latest full pass (the shared admission preamble still
/// binds fail-closed like the full path).
pub(in super::super) fn observe_and_command_core_only(
    state: &mut TileLoop,
    me: &crate::model::ProcessIdentity,
    store: &crate::storage::LedgerStore,
    dir: &std::path::Path,
    fulls: &[tiler_core::geometry::Rect],
    areas: &[MonitorArea],
    command: WorldCommand,
) -> Option<WorldCommandOutcome> {
    let cursor = super::super::observation::sample_cursor();
    let mut skipped: Vec<(String, String)> = Vec::new();
    let mut retained: Vec<RetainedRow> = Vec::new();
    let foreground = live_foreground_window();
    let observed = state.observe(me, fulls, &mut skipped, &mut retained)?;
    run_world_command_core_only(
        state, me, store, dir, &observed, &retained, areas, foreground, fulls, command, cursor,
    )
}

/// Observe once through the production observation path and route one
/// [`WorldCommand`]. The caller supplies the current tick products;
/// enumeration failure (`None`) holds with no dispatch. Returns the
/// applied reply when the owner accepted it, so outcomes reflect the
/// actual command result instead of a cached reply.
pub(in super::super) fn observe_and_command(
    state: &mut TileLoop,
    me: &crate::model::ProcessIdentity,
    store: &crate::storage::LedgerStore,
    dir: &std::path::Path,
    fulls: &[tiler_core::geometry::Rect],
    areas: &[MonitorArea],
    command: WorldCommand,
) -> Option<WorldCommandOutcome> {
    // One normalized sample for this command snapshot (existing capture
    // sampling only; the focused-fullscreen-game lane never reaches here,
    // so no cursor work runs under it).
    let cursor = super::super::observation::sample_cursor();
    observe_and_command_at(state, me, store, dir, fulls, areas, command, cursor)
}

/// Observe once and route one [`WorldCommand`] with a caller-supplied
/// cursor sample (one sample per dispatch, matching the retired
/// per-chord sampling). Used by migration dispatch so tests script the
/// pointer leg deterministically; all other routes sample internally.
#[allow(clippy::too_many_arguments)]
pub(in super::super) fn observe_and_command_at(
    state: &mut TileLoop,
    me: &crate::model::ProcessIdentity,
    store: &crate::storage::LedgerStore,
    dir: &std::path::Path,
    fulls: &[tiler_core::geometry::Rect],
    areas: &[MonitorArea],
    command: WorldCommand,
    cursor: Option<(i32, i32)>,
) -> Option<WorldCommandOutcome> {
    let mut skipped: Vec<(String, String)> = Vec::new();
    let mut retained: Vec<RetainedRow> = Vec::new();
    // Seam-aware foreground read (production-identical; scripted in unit
    // tests): the neutral action-foreground fact grounds from this HWND.
    let foreground = live_foreground_window();
    let observed = state.observe(me, fulls, &mut skipped, &mut retained)?;
    run_world_command(
        state, me, store, dir, &observed, &retained, areas, foreground, fulls, command, cursor,
    )
}

/// Test-only world seeding: dispatch one observation through the loop's
/// own [`WorldOwner`](super::super::world_owner::WorldOwner), deliver through the
/// single production path, and acknowledge. Plants genuine core homing,
/// rings, and views for member tables the test seeded (never fabricated
/// adapter state, never native effects): the offline stand-in for the
/// ticks that prove membership in production. Returns the accepted reply
/// when the sequencer applied it.
#[cfg(test)]
pub(in super::super) fn dispatch_test_observation(
    state: &mut TileLoop,
    observed: &[ObservedWindow],
    retained: &[RetainedRow],
    areas: &[MonitorArea],
    foreground_hwnd: u64,
    cursor: Option<(i32, i32)>,
    monotonic_ms: u64,
) -> Option<tiler_core::world_report::WorldReplyV4> {
    super::super::rows::refresh_world_hints(state, observed, retained);
    // Test seeding carries the loop's gesture tables as ingress (same as
    // production): tests needing terminal phases set the override slot
    // before dispatching.
    let gesture = state.gesture_ingress(cursor);
    // Offline seeding carries no native hit read and no presentation
    // facts: tests set `inputs.hit_hwnd` explicitly when they need a hit,
    // and drive presentation through explicit reports.
    let presentation_foreground: Option<super::super::world_capture::PresentationForeground> = None;
    let presentation_chord = false;
    let presentation_move = String::new();
    // The stashed native order from the latest `observe` (empty when the
    // test seeds without one): capture maps it to opaque lifetimes, else
    // falls back to observed-then-retained order.
    let presentation_native_order = state.last_native_order.clone();
    // Production mirror for project-suppressed claim rows: real lightweight
    // reads for claims without a live observed row. Offline fixtures with
    // synthetic HWNDs read nothing, so those rows hold exactly like
    // production's fail-closed lane.
    let hidden_reads =
        super::super::world_capture::hidden_claim_reads(&state.hidden_claims, Some(observed));
    let trace = state.trace;
    let TileLoop {
        ref mut world,
        ref member_tokens,
        ref member_identity,
        ref member_tags,
        ref member_rects,
        ref float_rects,
        ref hint_logged,
        ref born_fullscreen,
        ref born_first_exit,
        ref fixed_auto_seen,
        ref mut hidden_claims,
        ref minimized_omitted,
        ref mut pending_closed,
        ref scope,
        ref settings_live,
        ref output_tokens,
        ref monitor_identities,
        ref active_output,
        ref mut applied_homing,
        ref mut applied_views,
        ref active,
        ref intent_snapshot,
        ..
    } = *state;
    world.invalidate();
    // Offline seeding carries no native hit read: tests set
    // `inputs.hit_hwnd` explicitly when they need a hit.
    let mut inputs = TileLoop::owner_inputs(
        member_tokens,
        member_identity,
        member_tags,
        member_rects,
        float_rects,
        hint_logged,
        born_fullscreen,
        born_first_exit,
        fixed_auto_seen,
        hidden_claims,
        minimized_omitted,
        pending_closed,
        scope,
        settings_live,
        output_tokens,
        monitor_identities,
        active_output.as_str(),
        applied_homing,
        applied_views,
        active,
        cursor,
        None,
        gesture.clone(),
        presentation_foreground.clone(),
        presentation_chord,
        presentation_move.clone(),
        presentation_native_order.clone(),
    );
    inputs.hidden_reads = Some(&hidden_reads);
    inputs.intent_storage = Some(intent_snapshot);
    let report = match world.try_dispatch_observation(
        &inputs,
        Some(observed),
        retained,
        areas,
        foreground_hwnd,
        monotonic_ms,
    ) {
        Ok(report) => report,
        Err(_) => return world.last_reply().cloned(),
    };
    let outcome = world.deliver_production_traced(&report, trace);
    let (delivery, reply) = match outcome {
        tiler_core::world_engine::WorldOutcome::Accepted(reply) => ("accepted", reply),
        tiler_core::world_engine::WorldOutcome::Duplicate(reply) => ("duplicate", reply),
        tiler_core::world_engine::WorldOutcome::CommandConsumed(reply) => {
            ("command-consumed", reply)
        }
        tiler_core::world_engine::WorldOutcome::Rejected { .. } => {
            world.note_rejected_or_lost(&report.request_id);
            return None;
        }
    };
    let (ack_outcome, pruned) = world.ack(&reply, pending_closed);
    for token in pruned {
        applied_homing.remove(&token);
    }
    // Only a freshly accepted reply claims incorporation: stale and
    // duplicate deliveries never stand in. A stashed terminal survives
    // transient busy/gap ticks until an eligible observation runs it. A
    // fresh run clears a matching stash even when the ack races stale:
    // incorporation already happened, only the claim is withheld.
    let fresh_run = delivery != "duplicate";
    if fresh_run {
        TileLoop::clear_gesture_override_on_incorporation(&mut state.gesture_override, &reply);
    }
    match ack_outcome {
        super::super::world_sequencer::AckOutcome::Applied(_) => {
            world.note_diff_applied(&reply);
            Some(reply)
        }
        super::super::world_sequencer::AckOutcome::Stale(_) => None,
        super::super::world_sequencer::AckOutcome::Ignored { .. } => None,
    }
}
