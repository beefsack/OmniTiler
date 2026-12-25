//! Authority and proof gates for setters: scope/view authority,
//! freshness polls, the pre-setter safety gate, and homing/migration
//! arrival proof over fresh reads.

use super::super::world_capture::capture_facts_rideable;
use super::fresh::{DiffGate, FreshHost, FreshWindow, lifetime_ok};
use super::native_ops::NativeOps;
use super::state::InFlightFocus;
use std::collections::HashMap;
use tiler_core::directional::OutputId;
use tiler_core::world_report::TransferKind;
use tiler_core::world_report::{
    AuthorityScope, ScopeAuthority, TransferTargetV4, WorkspaceRef, WorldReplyV4,
};

/// Core compresses uniform workspace authority into one output row. A
/// specific workspace row always wins; without either match there is no
/// authority for the domain.
pub(super) fn workspace_authority(
    reply: &WorldReplyV4,
    output: &str,
    workspace: &str,
) -> Option<ScopeAuthority> {
    let mut output_authority = None;
    for status in &reply.scopes {
        match &status.scope {
            AuthorityScope::Workspace {
                output: scope_output,
                workspace: scope_workspace,
            } if scope_output.0 == output && scope_workspace.0 == workspace => {
                return Some(status.authority);
            }
            AuthorityScope::Output(scope_output) if scope_output.0 == output => {
                output_authority = Some(status.authority);
            }
            _ => {}
        }
    }
    output_authority
}

pub(super) fn scope_controlled(reply: &WorldReplyV4, output: &str, workspace: &str) -> bool {
    workspace_authority(reply, output, workspace) == Some(ScopeAuthority::Controlled)
}

/// Focus authority for the positive-close lane: a tiling-off workspace
/// publishes `Untouched`, and the close correction must still land there.
/// `Hold` (and unknown) scopes keep refusing.
pub(super) fn scope_focusable(reply: &WorldReplyV4, output: &str, workspace: &str) -> bool {
    matches!(
        workspace_authority(reply, output, workspace),
        Some(ScopeAuthority::Controlled) | Some(ScopeAuthority::Untouched)
    )
}

/// Whether one view transfer leaves member visibility to the per-window
/// lane instead of running a combined native switch. Two lanes own the real
/// show/hide calls: a frozen selection arrival whose `after_shown` names
/// this exact Controlled operation, and a floating (`Untouched`) target.
/// Both require a shown window desire on the target as proof of a real
/// per-window reveal lane; the lane reveals/hides the members and the
/// post-apply `read_view` proof derives the logical view. A memberless
/// target has no per-window reveal lane, so only the combined switch can
/// move the view at all. A `Migration`-parented refill never reaches this
/// test (it defers to the migration path).
pub(super) fn view_transfer_yields_to_per_window_lane(
    reply: &WorldReplyV4,
    transfer: &TransferTargetV4,
) -> bool {
    let yields =
        match workspace_authority(reply, &transfer.target_output.0, &transfer.target_workspace) {
            Some(ScopeAuthority::Controlled) => reply
                .focus_request
                .as_ref()
                .and_then(|request| request.after_shown.as_ref())
                .is_some_and(|after| after.op == transfer.operation_id),
            Some(ScopeAuthority::Untouched) => true,
            _ => false,
        };
    yields
        && reply.windows.iter().any(|candidate| {
            candidate.output == transfer.target_output
                && candidate.workspace == transfer.target_workspace
                && candidate
                    .visibility
                    .is_some_and(|visibility| visibility.shown)
        })
}

/// Whether the output row proves this workspace is the current view. A
/// missing output row or a `None` logical view is not proof that the
/// workspace is current, so it withholds an otherwise-authorized frame
/// write. A named different view is core-owned hidden state: native hide
/// may still lag the view switch, but the departing window must not be
/// reflowed before it hides.
pub(super) fn row_on_current_view(reply: &WorldReplyV4, output: &str, workspace: &str) -> bool {
    reply
        .outputs
        .iter()
        .find(|row| row.output.0 == output)
        .and_then(|row| row.logical_view.as_deref())
        .is_some_and(|view| view == workspace)
}

/// Mechanical actuation authority for one `(output, workspace)` domain:
/// standalone view switches plus transfer-coupled membership moves and
/// their views. Controlled scopes actuate exactly as before, and floating
/// (Untouched) targets actuate too when their output row is unheld and no
/// gesture barrier is up. A floating selection or migration still needs
/// its native hide/reveal and membership effects with truthful read-back
/// proof; without them the retained core flight could never complete.
/// The switch and membership setters perform no sweep frame writes
/// (hide/reveal effects and core-owned membership-coupled placements
/// only): frame/membership row writes keep the stricter Controlled-only
/// gate above, and the core still owns completion over the reported raw
/// attempts plus the staged observation. Held/unknown scopes, held
/// outputs, and mid-gesture Untouched targets hold with no attempt,
/// exactly as before.
pub(super) fn scope_actuatable(
    reply: &WorldReplyV4,
    ops: &mut dyn NativeOps,
    output: &str,
    workspace: &str,
) -> bool {
    let Some(authority) = workspace_authority(reply, output, workspace) else {
        return false;
    };
    match authority {
        ScopeAuthority::Controlled => true,
        ScopeAuthority::Untouched => {
            let output_held = reply
                .outputs
                .iter()
                .find(|row| row.output.0 == output)
                .is_none_or(|row| row.hold.is_some());
            !output_held && !ops.gesture_barrier()
        }
        ScopeAuthority::Hold(_) => false,
    }
}

/// Whether one retained warp point is within the adapter's settable
/// geometry bound (the same bound the live setter refuses); an overbound
/// carry is never passed to the OS.
pub(super) fn warp_point_settable(x: i32, y: i32) -> bool {
    let bound = tiler_core::bounds::GEOMETRY_BOUND;
    (-bound..=bound).contains(&x) && (-bound..=bound).contains(&y)
}

/// Freshness plus racing-input poll before a setter. Consumes at most one
/// pending external invalidation; on any staleness the caller stops before
/// remaining unsafe writes.
pub(super) fn ensure_fresh(
    reply: &WorldReplyV4,
    gate: &mut DiffGate,
    entry_obs: u64,
    ops: &mut dyn NativeOps,
) -> bool {
    if !gate.fresh_reply(reply) || gate.current_obs != entry_obs {
        return false;
    }
    if ops.poll_external_invalidation() {
        gate.current_obs = gate.current_obs.saturating_add(1);
        return false;
    }
    true
}

/// Setter gate verdict: pass, hold this row narrowly, or stop the pass.
/// Fencing and identity failures stop (global trust); row-local safety
/// drift holds (one raced row never halts the world).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Gate {
    Pass,
    Hold,
    Stop,
}

/// What one setter needs from the live re-read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SetterKind {
    /// Tiled frame write: any gesture suspends, overlays and float lanes
    /// never take automatic writes.
    Frame,
    /// Explicit float placement: no automatic authority, so only the stable
    /// token plus strict eligibility authorizes.
    Float,
    /// Membership and focus: overlays may move or focus, ineligible safety
    /// facts may not.
    Membership,
}

/// In-flight landing proof for one remembered focus target: the live
/// window still names the exact full native identity (HWND plus PID plus
/// process creation, never HWND alone) with the same lifetime tag the
/// accepted setter stored. A recycled HWND, a changed tag, or a same-PID
/// new window never qualifies.
pub(super) fn inflight_arrived(
    ops: &mut dyn NativeOps,
    fresh: &FreshHost,
    flight: &InFlightFocus,
) -> bool {
    if fresh
        .stored_tags
        .get(&flight.token)
        .is_none_or(|tag| tag != &flight.tag)
    {
        return false;
    }
    let Some(live) = ops.read_window(&flight.token) else {
        return false;
    };
    live.key == flight.key && lifetime_ok(&live, &fresh.stored_tags)
}

pub(super) fn overlay_guarded(window: &FreshWindow) -> bool {
    window
        .facts
        .is_some_and(|facts| facts.captionless_fullscreen || facts.maximized)
        || window.sticky
        || window.floating
}

/// Full fresh safety/identity gate immediately before a setter, over the
/// LIVE re-read (never the observation preimage alone):
/// - current watermark; any gesture suspends frame writes;
/// - the live lifetime still names the same key with a matching stored tag
///   (a recycled HWND authorizes nothing): fencing failures stop;
/// - no fresh hidden/iconic/unreadable state and no fresh facts refusal: the
///   full [`classify`](crate::tiling::classify) runs on the live read, so
///   cloaked, elevated, shell, tool, owned, dialog, no-activate, hidden, and
///   minimized facts all fail closed, while fullscreen/maximized overlays
///   ride their reserved lane: row-local safety drift holds;
/// - [`SetterKind::Frame`] additionally requires a non-guarded live window
///   (no overlay, sticky, float, or fit-excluded frame writes);
///   [`SetterKind::Float`] requires strict eligibility (no overlay target,
///   no fit-excluded writes; sticky rides only under an explicit retained
///   `frame_operation` token, which is the only write authority this lane
///   checks); [`SetterKind::Membership`] allows overlays to move and focus.
pub(super) fn pre_setter_ok(
    gate: &DiffGate,
    entry_obs: u64,
    ops: &mut dyn NativeOps,
    base: &FreshWindow,
    stored: &HashMap<String, String>,
    kind: SetterKind,
) -> Gate {
    if gate.current_obs != entry_obs {
        return Gate::Stop;
    }
    if matches!(kind, SetterKind::Frame | SetterKind::Float) && ops.gesture_barrier() {
        return Gate::Stop;
    }
    let Some(live) = ops.read_window(&base.token) else {
        return Gate::Hold;
    };
    if live.key != base.key {
        return Gate::Stop;
    }
    if !lifetime_ok(&live, stored) {
        return Gate::Stop;
    }
    if live.hidden {
        return Gate::Hold;
    }
    match kind {
        SetterKind::Membership => {
            // Membership-only moves never write a frame, so an iconic
            // (minimized, unobservable) subject proves through its lifetime
            // alone: `facts` is unreadable there by definition. A readable
            // row must still be rideable; an unreadable row only passes
            // when the adapter classified it iconic (nothing else proves).
            if let Some(facts) = live.facts {
                if !capture_facts_rideable(&facts) {
                    return Gate::Hold;
                }
            } else if !live.iconic {
                return Gate::Hold;
            }
        }
        SetterKind::Frame | SetterKind::Float => {
            // Frame/float writes require the full readable, non-iconic,
            // framed state and rideable facts.
            if live.iconic || live.frame.is_none() {
                return Gate::Hold;
            }
            let Some(facts) = live.facts else {
                return Gate::Hold;
            };
            if matches!(kind, SetterKind::Frame) {
                if !capture_facts_rideable(&facts) {
                    return Gate::Hold;
                }
                if overlay_guarded(&live) {
                    return Gate::Hold;
                }
            } else {
                // Strict eligibility: the full classify gate (cloaked,
                // elevated, shell, tool, owned, dialog, no-activate, hidden,
                // minimized, plus fullscreen/maximized overlay protection).
                // Ordinary floating intent alone is allowed, and sticky rides
                // too: this lane only ever writes under an explicit retained
                // `frame_operation` token (directional half-snaps), so ordinary
                // unsolicited sticky frame writes stay prohibited by the token
                // gate plus the tiled lane.
                if crate::tiling::classify(&facts).is_err() {
                    return Gate::Hold;
                }
            }
        }
    }
    Gate::Pass
}

/// Membership/view proof over a fresh re-read: the live lifetime still
/// matches (key plus stored tag) AND the live homing names the expected
/// target. The setter boolean is never proof.
pub(super) fn homing_proven(
    ops: &mut dyn NativeOps,
    base: &FreshWindow,
    stored: &HashMap<String, String>,
    output: &str,
    workspace: &str,
) -> bool {
    let Some(live) = ops.read_window(&base.token) else {
        return false;
    };
    if live.key != base.key || !lifetime_ok(&live, stored) {
        return false;
    }
    ops.read_homing(&base.token)
        .is_some_and(|(out, ws)| out == output && ws == workspace)
}

/// Read one homing as the carried logical reference (`None` = unreadable).
pub(super) fn homing_pair(homing: Option<(String, String)>) -> Option<WorkspaceRef> {
    homing.map(|(out, ws)| WorkspaceRef::Logical {
        output: OutputId(out),
        workspace: tiler_core::directional::WorkspaceId(ws),
    })
}

/// Migration-member arrival proof shared by every gate in the migration
/// section: the retained homing proof first (covers post-view arrivals
/// and logical seams), else the view-independent physical proof (covers
/// pre-view redirect arrivals whose target view flips only after every
/// member proves). The setter boolean is never proof in either lane.
pub(super) fn migration_member_proven(
    ops: &mut dyn NativeOps,
    reply: &WorldReplyV4,
    fresh: &FreshHost,
    id: &str,
    out: &str,
    ws: &str,
) -> bool {
    let base = &fresh.baseline[id];
    if homing_proven(ops, base, &fresh.stored_tags, out, ws) {
        return true;
    }
    let (frame, floating, baseline) = reply
        .windows
        .iter()
        .find(|row| row.lifetime.0 == id)
        .map(|row| {
            let floating = row.floating || base.floating;
            let frame = if floating { None } else { row.effective_frame };
            (frame, floating, base.frame)
        })
        .unwrap_or((None, false, base.frame));
    ops.migration_arrival_proven(id, out, ws, frame, floating, baseline)
}

pub(super) fn window_transfer_for<'a>(
    reply: &'a WorldReplyV4,
    window: &str,
) -> Option<&'a TransferTargetV4> {
    reply.transfers.iter().find(|t| {
        matches!(t.kind, TransferKind::Window(_)) && {
            match &t.kind {
                TransferKind::Window(id) => id.0 == window,
                _ => false,
            }
        }
    })
}

/// Pending whole-workspace migration arrival for one row: a retained
/// migration flight targets the row's home while proven homing still
/// names elsewhere. Mirrors the window-transfer deferral so pre-arrival
/// member slots write only through the migration membership phase, never
/// as bare sweep geometry.
pub(super) fn migration_arrival_pending(
    reply: &WorldReplyV4,
    ops: &mut dyn NativeOps,
    token: &str,
    output: &str,
    workspace: &str,
) -> bool {
    reply.transfers.iter().any(|t| {
        matches!(t.kind, TransferKind::Migration)
            && t.target_output.0 == output
            && t.target_workspace == workspace
            && ops
                .read_homing(token)
                .is_some_and(|(out, ws)| out != t.target_output.0 || ws != t.target_workspace)
    })
}
