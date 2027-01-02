//! Single active world tick.
//!
//! The sole production owner path: mechanical admission preamble (native
//! binding/claim/identity/lifetime caches only, never policy), capture
//! source-first, sequence one typed report, deliver through the staged
//! production path, apply the accepted reply through [`HostDiff`] +
//! [`LiveNative`], acknowledge, and retain proven applied homes/views.
//!
//! Policy authority is the core reply alone. The adapter keeps only native
//! caches: stable tokens, identities, lifetime tags, rect snapshots,
//! hide-claims, and the mechanical device-to-wire-output map. No
//! ring/history/trailing/tiling mutation lives here: the core owns
//! lifecycle outright and this module only routes its commands and applies
//! its desires with fresh proof.

use super::world_capture::capture_world;
use super::world_diff::{FreshHost, NativeOps};
use super::world_native::{LiveNative, NativePrimitives};
use super::{FullscreenMeta, MonitorArea, ObservedWindow, RetainedRow, TileLoop};
use std::collections::{BTreeMap, HashMap};
use tiler_core::world_report::{CommandResult, WorldReplyV4};

mod admission;
mod apply_diag;
mod command;
mod receipts;

pub(super) use self::admission::{refresh_intent_snapshot, snapshot_frames};
#[cfg(test)]
pub(super) use self::command::dispatch_test_observation;
pub(super) use self::command::{
    observe_and_command_at, run_world_command, run_world_command_batched,
    run_world_command_with_renderer,
};
pub(super) use self::receipts::merge_applied_transfers;

use self::admission::{admit_observed, admit_retained};
#[cfg(test)]
use self::apply_diag::{
    MAX_APPLY_DIAG_ATTEMPTS, MAX_APPLY_DIAG_FOCUS, MAX_APPLY_DIAG_OUTPUTS,
    MAX_APPLY_DIAG_RECEIPT_VIEWS, MAX_APPLY_DIAG_SCREENS, MAX_APPLY_DIAG_WINDOWS,
    MAX_APPLY_DIAG_WORKSPACES, should_log_apply, world_command_kind,
};
use self::apply_diag::{
    apply_diag_value, attach_warp_witness, fresh_route_value, log_apply_diag, receipt_proof_changed,
};
#[cfg(test)]
use super::world_diff::LogicalViewWrite;
#[cfg(test)]
use tiler_core::world_report::{TransferKind, WorldCommand};

#[cfg(test)]
mod apply_diag_tests;

/// One ordered world command's outcome: the incorporated v4 reply plus the
/// correlated command result normalized from its typed disposition
/// (`None` when the command did not execute: duplicate,
/// already-consumed, or rejected). Thin local carrier over the core's
/// `(WorldOutcome, dispositions)`; the reply carries no `command_result`
/// and no effects in v4. `executed` is true only when the command's own
/// disposition was `Executed(_)` under an accepted delivery, so a
/// `NotRun` (pre-ready bootstrap) or a cached duplicate replay never
/// reads as executed through the result-less `None` projection alone.
pub(super) struct WorldCommandOutcome {
    pub(super) reply: WorldReplyV4,
    pub(super) result: Option<CommandResult>,
    pub(super) executed: bool,
}

// Test-only native-planning proof for latest-only scheduling (offline,
// native-free): counts `apply_accepted` passes. The command counter covers
// the full command path (`run_world_command`); the observation counter
// covers `run_observation_tick`, including the synchronous catch-up the
// command paths service on dispatch refusal/rejection. Production behavior
// is unchanged: the counters are never read outside tests.
#[cfg(test)]
thread_local! {
    static COMMAND_APPLY_COUNT: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    static OBSERVATION_APPLY_COUNT: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Reset the command-path apply counter (test-only).
#[cfg(test)]
pub(super) fn reset_command_apply_count() {
    COMMAND_APPLY_COUNT.with(|slot| slot.set(0));
}

/// Read the command-path apply counter (test-only).
#[cfg(test)]
#[must_use]
pub(super) fn command_apply_count() -> u64 {
    COMMAND_APPLY_COUNT.with(|slot| slot.get())
}

/// Reset the observation-path apply counter (test-only).
#[cfg(test)]
pub(super) fn reset_observation_apply_count() {
    OBSERVATION_APPLY_COUNT.with(|slot| slot.set(0));
}

/// Read the observation-path apply counter (test-only).
#[cfg(test)]
#[must_use]
pub(super) fn observation_apply_count() -> u64 {
    OBSERVATION_APPLY_COUNT.with(|slot| slot.get())
}

/// Reset both apply counters (test-only).
#[cfg(test)]
pub(super) fn reset_all_apply_counts() {
    reset_command_apply_count();
    reset_observation_apply_count();
}

/// Read the combined apply-pass total (test-only).
#[cfg(test)]
#[must_use]
pub(super) fn total_apply_count() -> u64 {
    command_apply_count() + observation_apply_count()
}

// Test-only scripted owned-fullscreen metadata by HWND. Synthetic HWNDs
// cannot carry real Win32 window properties, so offline fixtures inject
// the exact metadata the production marker read would return for the
// lifetime; production always reads the live marker.
#[cfg(test)]
thread_local! {
    static INJECTED_FULLSCREEN_META: std::cell::RefCell<
        std::collections::BTreeMap<u64, FullscreenMeta>,
    > = const { std::cell::RefCell::new(std::collections::BTreeMap::new()) };
}

/// Inject scripted owned-fullscreen metadata for one synthetic HWND
/// (test-only). Pair with [`clear_injected_fullscreen_meta`].
#[cfg(test)]
pub(super) fn inject_fullscreen_meta(hwnd: u64, meta: FullscreenMeta) {
    INJECTED_FULLSCREEN_META.with(|map| {
        map.borrow_mut().insert(hwnd, meta);
    });
}

/// Drop scripted owned-fullscreen metadata for one HWND (test-only).
#[cfg(test)]
pub(super) fn clear_injected_fullscreen_meta(hwnd: u64) {
    INJECTED_FULLSCREEN_META.with(|map| {
        map.borrow_mut().remove(&hwnd);
    });
}

/// Canonical owned-fullscreen marker read for one tick input. Tests may
/// inject scripted metadata (synthetic HWNDs cannot carry real Win32
/// properties); production always reads the live marker.
pub(super) fn read_tick_fullscreen_meta(hwnd: u64) -> Option<FullscreenMeta> {
    #[cfg(test)]
    if let Some(meta) = INJECTED_FULLSCREEN_META.with(|map| map.borrow().get(&hwnd).copied()) {
        return Some(meta);
    }
    super::read_fullscreen_meta(hwnd)
}

// Test-only copy of the facts and intent records `run_observation_tick`
// last dispatched to the core. The reply carries desires only, so the
// request-side lanes (fullscreen ownership, restart intent) are
// observable offline only here; production never reads it.
#[cfg(test)]
thread_local! {
    static LAST_DISPATCHED_CAPTURE: std::cell::RefCell<
        Option<(
            Vec<tiler_core::world_report::WindowFact>,
            Vec<tiler_core::world_report::IntentRecord>,
        )>,
    > = const { std::cell::RefCell::new(None) };
}

/// Stash one dispatched observation's request-side facts (test-only).
#[cfg(test)]
fn note_dispatched_capture(report: &tiler_core::world_report::WorldReportV4) {
    LAST_DISPATCHED_CAPTURE.with(|slot| {
        *slot.borrow_mut() = Some((report.windows.clone(), report.intent_records.clone()));
    });
}

/// Read the last dispatched observation capture (test-only).
#[cfg(test)]
#[must_use]
pub(super) fn last_dispatched_capture() -> Option<(
    Vec<tiler_core::world_report::WindowFact>,
    Vec<tiler_core::world_report::IntentRecord>,
)> {
    LAST_DISPATCHED_CAPTURE.with(|slot| slot.borrow().clone())
}

/// Clear the last dispatched observation capture (test-only).
#[cfg(test)]
pub(super) fn clear_last_dispatched_capture() {
    LAST_DISPATCHED_CAPTURE.with(|slot| {
        *slot.borrow_mut() = None;
    });
}

impl TileLoop {
    /// Clear the stashed terminal override on genuine incorporation proof:
    /// a freshly accepted reply carrying a gesture terminal whose id
    /// matches the stashed override proves that terminal ran in core, so
    /// the override clears and no later tick replays it. Any other reply
    /// (none, no terminal, mismatched id) leaves the stash for the next
    /// eligible observation. Call only with a freshly incorporated reply,
    /// never a stale/duplicate cache. Takes the override slot directly so
    /// the tick's disjoint borrow of the world owner stays intact.
    pub(super) fn clear_gesture_override_on_incorporation(
        override_slot: &mut Option<tiler_core::gesture::GestureIngress>,
        reply: &WorldReplyV4,
    ) {
        if let Some(terminal) = reply.gesture_settled
            && override_slot
                .as_ref()
                .is_some_and(|stashed| stashed.id == terminal.id)
        {
            *override_slot = None;
        }
    }
}

/// Run one observation tick through the single world owner. Returns the
/// applied reply when the sequencer accepted and the diff applied it.
// Nine inputs are the disjoint production tick products (state, identity,
// store, paths, observations, areas, foreground, frames); bundling would
// hide the borrow split the runtime relies on.
#[allow(clippy::too_many_arguments)]
pub(super) fn run_observation_tick(
    state: &mut TileLoop,
    me: &crate::model::ProcessIdentity,
    store: &crate::storage::LedgerStore,
    dir: &std::path::Path,
    observed: &[ObservedWindow],
    retained: &[RetainedRow],
    areas: &[MonitorArea],
    foreground_hwnd: u64,
    fulls: &[tiler_core::geometry::Rect],
    cursor: Option<(i32, i32)>,
) -> Option<tiler_core::world_report::WorldReplyV4> {
    let trace = state.trace;
    let tick = state.tick;
    let log_path = state.log_path.clone();
    let _cost_span = super::trace::cost_span(super::trace::CostBucket::WorldObs);
    admit_observed(state, me, observed);
    admit_retained(state, me, retained, areas);
    refresh_intent_snapshot(state);
    snapshot_frames(state, observed);
    super::rows::refresh_world_hints(state, observed, retained, areas);
    // Trace-only snapshot segment (presentation ingress plus hidden
    // reads): same statements in the same order under one span.
    let ingress_span = super::trace::cost_span(super::trace::CostBucket::Snapshot);
    // The native stacking snapshot stashed by the latest observation;
    // capture maps it to opaque lifetimes for the pager order.
    let presentation_native_order = state.last_native_order.clone();
    // Normalized presentation ingress rides this tick's capture:
    // computed before the disjoint split borrows the loop.
    let gesture = state.gesture_ingress(cursor);
    // Raw cursor-hit HWND for the same tick as the cursor sample: the
    // exact managed binding resolves in capture over the owner tables.
    // `None` whenever the cursor itself is unsampled (game lane,
    // unreadable), so a hit never travels without its position.
    let hit_hwnd = super::observation::cursor_hit_hwnd(cursor);
    // Normalized presentation ingress rides this tick's capture:
    // the foreground observation, chord/move facts, and host-scaled style,
    // computed before the disjoint split borrows the loop. Focused-fullscreen
    // presentation suspension is core-owned from the foreground facts; the
    // adapter never blanks the ingress.
    let (presentation_foreground, presentation_chord, presentation_move) =
        state.presentation_tick_inputs(me, fulls, foreground_hwnd, observed);
    // Project-suppressed claim rows carry their own lightweight live reads
    // (T4): built here, before the disjoint split, so capture stays pure
    // over the seam. A failed read leaves its key absent and that claim's
    // scope holds.
    let hidden_reads =
        super::world_capture::hidden_claim_reads(&state.hidden_claims, Some(observed));
    drop(ingress_span);
    // Disjoint borrows: `world` mutably alongside every read-only input
    // field, never the whole loop (see `TileLoop::owner_inputs`).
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
    // Canonical fullscreen ownership for this tick's bound lifetimes, built
    // from the disjoint table borrows before every capture below (capture
    // stays pure over the seam). A failed read leaves its key absent:
    // unknown/app-owned fullscreen, never an inferred desire.
    let fullscreen_meta: BTreeMap<crate::native_guards::WindowKey, FullscreenMeta> = {
        let _cost_span = super::trace::cost_span(super::trace::CostBucket::FullscreenMeta);
        member_tokens
            .keys()
            .filter_map(|key| read_tick_fullscreen_meta(key.hwnd).map(|meta| (key.clone(), meta)))
            .collect()
    };
    // Invalidate synchronously on every tick input (dirty-until-ack).
    world.invalidate();
    // One monotonic sample for this tick (same epoch as the log stamp):
    // the report observation time and the stamp for any frame attempt the
    // apply pass below produces. Never wall-clock, never polled.
    let tick_ms = super::trace::log_mono_ms();
    let inputs = {
        let _cost_span = super::trace::cost_span(super::trace::CostBucket::Snapshot);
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
        inputs
    };
    let dispatched = {
        let _cost_span = super::trace::cost_span(super::trace::CostBucket::Dispatch);
        world.try_dispatch_observation(
            &inputs,
            Some(observed),
            retained,
            areas,
            foreground_hwnd,
            tick_ms,
        )
    };
    let report = match dispatched {
        Ok(report) => {
            #[cfg(test)]
            note_dispatched_capture(&report);
            report
        }
        // The observation never dispatched (busy flight, catch-up owed to
        // a command, or exhausted counters): nothing ran, so no cached
        // reply may stand in as this tick's outcome.
        Err(_) => return None,
    };
    let outcome = {
        let _cost_span = super::trace::cost_span(super::trace::CostBucket::Core);
        world.deliver_production_traced(&report, &log_path)
    };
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
    if reply.command_consumed {
        // Observation reconciled without re-execution; still acknowledge.
    }
    // Trace-only snapshot segment: the second inputs assembly, fresh
    // capture, and native assembly under one span (explicit drop
    // before the apply span opens inside `apply_accepted`).
    let snapshot_span = super::trace::cost_span(super::trace::CostBucket::Snapshot);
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
    // Tiled effective frames ride as actuation TARGETS only (never
    // proof): the production seam writes them inside `move_membership`
    // under the same gates as `write_frame`. Membership-only rows
    // (floats/sticky/overlays) carry no entry and preserve the frame.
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
    native.vis_waiter = world.vis_waiter();
    world.sync_diff_gate();
    drop(snapshot_span);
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
    OBSERVATION_APPLY_COUNT.with(|slot| slot.set(slot.get() + 1));
    let (hover_hit, hover_changed) = {
        let _cost_span = super::trace::cost_span(super::trace::CostBucket::Diag);
        let hover_hit = captured.cursor_hit.as_ref().map(|hit| hit.0.clone());
        let hover_changed = world.hover_trace_changed(
            hover_hit.as_deref(),
            &captured.focused_global,
            captured.focus_follows_cursor,
        );
        (hover_hit, hover_changed)
    };
    let fresh_run = delivery != "duplicate";
    // Proven receipt snapshot: desired values only where live native
    // evidence proves arrival (identity/tag/claim/visibility/scope
    // gates, exact frame on the target for tiled rows). Changed homing
    // additionally merges from staged raw attempt post proofs with
    // independent fresh revalidation. Never wholesale desire.
    //
    // TRACE-ONLY measurement order: the existing `receipt_updates` reads
    // yield the fresh final full-view proven state plus the fresh homing
    // arrival proof. The existing world-apply JSON construction/log
    // emission below defers until after these existing native calls,
    // preserving exact native-probe order with no new native queries. The
    // owner-clock stamp fires immediately after the existing
    // `receipt_updates`, and both maps are captured before the merge so
    // the trace source stays fresh-only (never stale/ambiguous merged
    // state). Trace-off builds no extra payload: the snapshot, stamp, and
    // arrival map are gated on `trace && fresh_run`.
    let (mut proven_h, mut proven_v) = {
        let _cost_span = super::trace::cost_span(super::trace::CostBucket::Receipt);
        native.receipt_updates(&reply)
    };
    let receipt_proof_mono_ms = if trace && fresh_run {
        Some(super::trace::log_mono_ms())
    } else {
        None
    };
    let mut receipt_views: Vec<(String, String)> = {
        let _cost_span = super::trace::cost_span(super::trace::CostBucket::Receipt);
        if trace && fresh_run {
            let mut rows: Vec<(String, String)> = proven_v
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            rows.sort();
            rows
        } else {
            Vec::new()
        }
    };
    if trace && fresh_run {
        let _cost_span = super::trace::cost_span(super::trace::CostBucket::Receipt);
        let mut homing_rows: Vec<(String, String, String)> = proven_h
            .iter()
            .map(|(token, (out, ws))| (token.clone(), out.clone(), ws.clone()))
            .collect();
        homing_rows.sort();
        stats.receipt_homing_total = homing_rows.len();
        homing_rows.truncate(super::world_diff::MAX_RECEIPT_HOMING_DIAG);
        stats.receipt_homing = homing_rows;
        // Current-order arrival fallback: the post-apply receipt instant
        // proves arrival only when the staged pre-focus proof did not fire
        // this pass. Never overwrites the staged stamp with this later one.
        if stats.arrivals_visible_mono_ms.is_none() && !stats.receipt_homing.is_empty() {
            stats.arrivals_visible_mono_ms = receipt_proof_mono_ms;
        }
    }
    {
        let _cost_span = super::trace::cost_span(super::trace::CostBucket::Receipt);
        merge_applied_transfers(
            &reply,
            &member_attempts,
            &view_attempts,
            &fresh,
            &mut native,
            &mut proven_h,
            &mut proven_v,
        );
    }
    // Bounded accepted trace-proof snapshot (TRACE-ONLY): the exact
    // `world-apply` projection for this reply, captured on every fresh
    // (non-duplicate) accept even when the ordinary world log stays
    // silent, so a later `pager-cells` emission can pair it. Duplicates
    // reuse the cached snapshot and must never relabel it; stale or
    // ignored acks retain the fallback snapshot below. The paired copy
    // retains the original timestamp/row: this snapshot is built once here
    // and never rebuilt with a fresh clock on pairing.
    let proof_row = {
        let _cost_span = super::trace::cost_span(super::trace::CostBucket::Diag);
        if trace && fresh_run {
            let mut row = apply_diag_value(
                tick,
                &reply,
                delivery,
                "observation",
                &stats,
                &member_attempts,
                &view_attempts,
                None,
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
            row["recv_mono_ms"] = serde_json::json!(tick_ms);
            Some(row)
        } else {
            receipt_views.clear();
            None
        }
    };
    let diag_span = super::trace::cost_span(super::trace::CostBucket::Diag);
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
        "observation",
        &stats,
        &member_attempts,
        &view_attempts,
        None,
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
        tick_ms,
    );
    // Record the hover triple only for an emitted row, never on quiet
    // ticks, so a changed hover keeps triggering until it is on the trace.
    if emitted {
        world.note_hover_traced(
            captured.cursor_hit.as_ref().map(|hit| hit.0.clone()),
            captured.focused_global.clone(),
            captured.focus_follows_cursor,
        );
    }
    drop(diag_span);
    // Hide-commit snapshot seeds: exact-lifetime freshly proven frames read
    // before the hide posts. Routed into the tile/float caches under the
    // same lane row assembly uses, so the next hidden report stages the
    // proven frame instead of the pre-write slot.
    let (hidden_seeds, reveals) = {
        let _cost_span = super::trace::cost_span(super::trace::CostBucket::Receipt);
        let hidden_seeds = native.take_hidden_seeds();
        let reveals = native.take_reveals();
        (hidden_seeds, reveals)
    };
    drop(native);
    {
        let _cost_span = super::trace::cost_span(super::trace::CostBucket::Diag);
        super::visibility_diag::emit_reveal_records(
            &log_path,
            tick,
            &format!("tick-{tick}"),
            &reveals,
        );
    }
    let _ack_span = super::trace::cost_span(super::trace::CostBucket::Ack);
    super::world_native::apply_hidden_seeds(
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
    // Durable marker storage is authoritative: the next tick re-reads
    // the canonical packed slot, so nothing can lead the native truth.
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
    let mut pending = std::mem::take(pending_closed);
    let (ack_outcome, pruned) = world.ack(&reply, &mut pending);
    *pending_closed = pending;
    for token in pruned {
        applied_homing.remove(&token);
    }
    // Only a freshly accepted reply claims incorporation: stale and
    // duplicate deliveries never stand in. A stashed terminal survives
    // transient busy/gap ticks until an eligible observation runs it. A
    // fresh run clears a matching stash even when the ack races stale:
    // incorporation already happened, only the claim is withheld.
    if fresh_run {
        TileLoop::clear_gesture_override_on_incorporation(&mut state.gesture_override, &reply);
    }
    match ack_outcome {
        super::world_sequencer::AckOutcome::Applied(_) => {
            world.note_diff_applied(&reply);
            // Advance the paired trace-proof with the snapshot it proves:
            // only a fresh run claims incorporation, so duplicates, stale
            // and ignored outcomes never reach here with a replacement.
            if fresh_run {
                world.note_trace_proof(proof_row);
            }
            Some(reply)
        }
        super::world_sequencer::AckOutcome::Stale(_) => None,
        super::world_sequencer::AckOutcome::Ignored { .. } => None,
    }
}
