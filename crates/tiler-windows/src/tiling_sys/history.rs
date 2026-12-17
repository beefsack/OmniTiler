#![forbid(unsafe_code)]
use super::*;
use std::collections::HashMap as SelectViewMap;
use tiler_core::world_report::{TransferKind as SelectTransferKind, WorldReplyV4 as SelectReply};

/// Core-resolved select diagnostics for one applied select reply: the
/// commanded output (native device key) plus the logical view there. The
/// adapter passes no output for numbered/relative/previous/trailing
/// selections, so only the core reply knows the target: prefer the output
/// whose view changed and carries the retained view transfer, else the
/// first changed view in wire order. `None` when no view moved (verified
/// no-op) or the wire has no live device.
pub(super) fn resolved_select_view(
    state: &TileLoop,
    before: &SelectViewMap<String, String>,
    reply: &SelectReply,
) -> Option<(String, String)> {
    let mut changed: Vec<(String, String)> = reply
        .outputs
        .iter()
        .filter_map(|out| {
            let view = out.logical_view.clone()?;
            (before.get(&out.output.0) != Some(&view)).then(|| (out.output.0.clone(), view))
        })
        .collect();
    changed.sort();
    changed
        .iter()
        .find(|(wire, _)| {
            reply.transfers.iter().any(|transfer| {
                matches!(transfer.kind, SelectTransferKind::View)
                    && transfer.target_output.0 == *wire
            })
        })
        .or_else(|| changed.first())
        .cloned()
        .and_then(|(wire, view)| state.device_of(&wire).map(|device| (device, view)))
}

/// Bounded select log line with an explicitly resolved output and view:
/// same vocabulary as [`workspace_log`], but the values come from the
/// applied core reply, never from the adapter output cache. `event` names
/// the originating route (`workspace` or `workspace-history`).
// Eight scalar log parts ride one call so every select site logs the same
// vocabulary without rebuilding the JSON shape per call.
#[allow(clippy::too_many_arguments)]
pub(super) fn select_resolved_log(
    event: &str,
    tick: u64,
    device: &str,
    view: &str,
    op: &str,
    index: u8,
    edge: &str,
    outcome: &'static str,
) -> serde_json::Value {
    serde_json::json!({
        "event": event,
        "tick": tick,
        "output": device,
        "workspace": view,
        "op": op,
        "index": index,
        "edge": edge,
        "outcome": outcome,
    })
}

fn history_position(state: &TileLoop) -> (String, String) {
    let output = if state.active_output.is_empty() {
        "o?".to_owned()
    } else {
        state.active_output.clone()
    };
    let workspace = state
        .output_tokens
        .get(&state.active_output)
        .and_then(|wire| state.world.engine().logical_view(wire))
        .unwrap_or_else(|| "ws?".to_owned());
    (output, workspace)
}

/// Bounded workspace log line: opaque output/workspace plus
/// op/index/edge/outcome only.
pub(super) fn workspace_log(
    state: &TileLoop,
    tick: u64,
    op: &str,
    index: u8,
    edge: &str,
    outcome: &str,
) -> serde_json::Value {
    let (output, workspace) = history_position(state);
    serde_json::json!({
        "event": "workspace",
        "tick": tick,
        "output": output,
        "workspace": workspace,
        "op": op,
        "index": index,
        "edge": edge,
        "outcome": outcome,
    })
}

pub(super) fn log_workspace_action(
    _state: &TileLoop,
    log_path: &crate::owner_log::OwnerLog,
    line: &ActionLine<'_>,
) {
    let queue_wait_ms = line
        .ctx
        .start
        .duration_since(line.ctx.queued_at)
        .as_millis()
        .min(u128::from(u64::MAX)) as u64;
    let action_ms = line
        .ctx
        .start
        .elapsed()
        .as_millis()
        .min(u128::from(u64::MAX)) as u64;
    let phase = |summary: Option<&ApplySummary>| match summary {
        Some(s) => {
            let mut v = serde_json::json!({
                "applied": s.applied,
                "mismatched": s.mismatched,
                "readback_ok": s.readback_ok,
            });
            match s.veto {
                Some(diag) => {
                    v["veto"] = serde_json::json!({
                        "reason": diag.reason,
                        "desktop": diag.desktop,
                        "visible": diag.visible,
                        "captioned": diag.captioned,
                        "dwm_readable": diag.dwm_readable,
                        "cloaked": diag.cloaked,
                    });
                }
                None => {
                    v["veto"] = serde_json::Value::Null;
                }
            }
            v
        }
        None => serde_json::Value::Null,
    };
    log_json_at(
        log_path,
        serde_json::json!({
            "event": "workspace-action",
            "tick": line.ctx.tick,
            "correlation": line.ctx.correlation,
            "op": line.op,
            "index": line.index,
            "edge": line.edge,
            "outcome": line.outcome,
            "focus": line.focus,
            "queue_wait_ms": queue_wait_ms,
            "action_ms": action_ms,
            "transition_ms": line.timings.transition_ms,
            "observation_ms": line.timings.observation_ms,
            "source_plan_ms": line.timings.source_plan_ms,
            "target_plan_ms": line.timings.target_plan_ms,
            "source_geometry_ms": line.timings.source_geometry_ms,
            "target_geometry_ms": line.timings.target_geometry_ms,
            "hide_ms": line.timings.hide_ms,
            "reveal_ms": line.timings.reveal_ms,
            "focus_ms": line.timings.focus_ms,
            "source_workspace": line.source_workspace,
            "target_workspace": line.target_workspace,
            "source": phase(line.source),
            "target": phase(line.target),
        }),
    );
}
