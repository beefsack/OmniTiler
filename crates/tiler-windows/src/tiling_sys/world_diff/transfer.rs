//! Window-transfer settlement: follow-view actuation, proven-arrival
//! recording, logical view writes, and the floating no-effect proof.

use super::fresh::DiffGate;
use super::fresh::{FreshHost, FreshWindow, lifetime_ok};
use super::native_ops::NativeOps;
use super::proof::ensure_fresh;
use super::state::{ApplyStats, DispatchFences};
use super::state_targets::frame_setter;
use super::visibility::token_uncertain_hide_unproven_hidden;
use std::collections::HashMap;
use tiler_core::directional::OutputId;
use tiler_core::world_report::{FrameSetter, TransferKind, TransferTargetV4, WorldReplyV4};

/// Adapter-local proof and trace for a logical view transition. Windows
/// has no host-owned workspace domain; this never goes on the v4 wire.
#[derive(Debug)]
pub(in super::super) struct LogicalViewWrite {
    pub(in super::super) operation_id: String,
    pub(in super::super) target_output: OutputId,
    pub(in super::super) target_workspace: String,
    pub(in super::super) disposition: FrameSetter,
    pub(in super::super) pre: Option<String>,
    pub(in super::super) post: Option<String>,
    pub(in super::super) baseline: Option<String>,
    pub(in super::super) attempt_ms: u64,
}

/// Follow-view outcome for one window transfer whose membership proof
/// already arrived. The core consumes the raw follow-view attempt and
/// holds the parent ambiguous on a miss: no view outcome is ever claimed
/// on a window id here, and no verdict is emitted.
pub(super) enum FollowOutcome {
    Shown,
    Dispatched,
    /// Already spent or freshness lost: silent hold, no dispatch.
    Held,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn actuate_follow_view(
    reply: &WorldReplyV4,
    gate: &mut DiffGate,
    entry_obs: u64,
    ops: &mut dyn NativeOps,
    stats: &mut ApplyStats,
    transfer: &TransferTargetV4,
    effects: &mut DispatchFences,
    fresh: &FreshHost,
    view_out: &mut Vec<LogicalViewWrite>,
    attempt_ms: u64,
) -> FollowOutcome {
    let out = transfer.target_output.0.clone();
    let ws = transfer.target_workspace.clone();
    let parent = transfer.operation_id.clone();
    if ops.read_view(&out).as_deref() == Some(ws.as_str()) {
        return FollowOutcome::Shown;
    }
    // Late membership arrival never rearms a spent follow-view phase:
    // exact target proof above reports nothing, otherwise an attempted
    // phase holds silently without another switch.
    if effects.is_view_spent(&parent) {
        stats.held += 1;
        return FollowOutcome::Held;
    }
    // Same hung-hide guard as the combined view passes, over every
    // window this follow switch would reveal: the transferred window
    // itself (its reply row may still stage it under its old home, so
    // the transfer id is the exact probe) plus any other desired shown
    // row entering this same target scope - the native switch reveals
    // all of them, not only the transferred id. Hold unspent while any
    // carries an unconfirmed committed hide not proven hidden by an
    // exact fresh read, so a late landing hide cannot strand it under
    // the switched view; the transferred token is never probed twice.
    // A non-window transfer names no entering window and keeps the
    // existing path.
    let entered_unproven = match &transfer.kind {
        TransferKind::Window(id) => {
            token_uncertain_hide_unproven_hidden(ops, fresh, &id.0, gate.current_obs)
                || reply
                    .windows
                    .iter()
                    .filter(|row| {
                        row.output == transfer.target_output
                            && row.workspace == ws
                            && row.lifetime.0 != id.0
                            && row.visibility.is_none_or(|visibility| visibility.shown)
                    })
                    .any(|row| {
                        token_uncertain_hide_unproven_hidden(
                            ops,
                            fresh,
                            &row.lifetime.0,
                            gate.current_obs,
                        )
                    })
        }
        _ => false,
    };
    if entered_unproven {
        stats.held += 1;
        return FollowOutcome::Held;
    }
    if !ensure_fresh(reply, gate, entry_obs, ops) {
        stats.stopped_mid_apply = true;
        return FollowOutcome::Held;
    }
    // Arm the follow-view phase immediately before dispatch so a
    // possibly-executed switch never repeats.
    if !effects.mark_view_spent(&parent) {
        stats.held += 1;
        return FollowOutcome::Held;
    }
    let pre = ops.read_view(&out);
    let baseline = fresh.views.get(&out).cloned();
    let result = ops.switch_view(&out, &ws);
    let proof = ops.read_view(&out);
    // Trace the mechanical pre/post/baseline. The readback, not the
    // setter boolean, proves the new view to the local receipt lane.
    view_out.push(LogicalViewWrite {
        operation_id: parent,
        target_output: transfer.target_output.clone(),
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
        FollowOutcome::Dispatched
    } else {
        // Membership is proven but the follow view is not: hold without
        // claiming a view outcome on the window id.
        stats.held += 1;
        FollowOutcome::Dispatched
    }
}

/// Record one proven window-transfer arrival plus its follow view.
/// Pre-proven arrivals (no setter ran) record no write; post-setter proof
/// records one membership write. Follow actuation reports its raw attempt
/// for the core to hold the parent ambiguous on a miss. `count_write`
/// marks a confirmed native write (post-setter proof).
#[allow(clippy::too_many_arguments)]
pub(super) fn settle_transfer_proven(
    reply: &WorldReplyV4,
    gate: &mut DiffGate,
    entry_obs: u64,
    ops: &mut dyn NativeOps,
    stats: &mut ApplyStats,
    transfer: &TransferTargetV4,
    effects: &mut DispatchFences,
    fresh: &FreshHost,
    view_out: &mut Vec<LogicalViewWrite>,
    attempt_ms: u64,
    count_write: bool,
) {
    if count_write {
        stats.membership_writes += 1;
    }
    if transfer.follow {
        let _ = actuate_follow_view(
            reply, gate, entry_obs, ops, stats, transfer, effects, fresh, view_out, attempt_ms,
        );
    }
}

/// Logical no-effect receipt for a floating membership-only move, shared
/// with the receipt merge below: the live window still names the key with
/// a matching stored tag and the physical frame is preserved exactly.
/// Never reinterprets the physical output (no affinity check): the
/// logical arrival is proven by the explicit commanded application
/// (identity plus preserved frame plus visibility), not by screen
/// position.
pub(in super::super) fn float_no_effect_proven(
    ops: &mut dyn NativeOps,
    base: &FreshWindow,
    stored: &HashMap<String, String>,
) -> bool {
    if base.frame.is_none() {
        return false;
    }
    let Some(live) = ops.read_window(&base.token) else {
        return false;
    };
    live.key == base.key
        && lifetime_ok(&live, stored)
        && live.frame == base.frame
        && live.frame.is_some()
}
