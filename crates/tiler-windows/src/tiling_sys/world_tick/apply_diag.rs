//! Trace-only `world-apply` diagnostic rows: redacted vocabularies,
//! receipt-change detection, and the bounded JSON row builder.

use super::super::world_diff::LogicalViewWrite;
use tiler_core::world_report::TransferKind;
use tiler_core::world_report::{CommandResult, WorldCommand, WorldReplyV4};

/// Trace-only apply diagnostic caps: rows stay bounded by the reply vec
/// lengths (already under `WORLD_MAX_REPLY_BYTES`) plus these fixed
/// per-event caps with honest `omitted` counts. Never a per-window dump:
/// only raw attempt rows, held scopes, retained transfer desires, the
/// accepted desired windows/outputs/workspaces projection, and the
/// dispatched-report screen geometry basis ride.
pub(super) const MAX_APPLY_DIAG_ATTEMPTS: usize = 16;
pub(super) const MAX_APPLY_DIAG_SCOPES: usize = 16;
pub(super) const MAX_APPLY_DIAG_TRANSFERS: usize = 16;
pub(super) const MAX_APPLY_DIAG_WINDOWS: usize = 16;
pub(super) const MAX_APPLY_DIAG_OUTPUTS: usize = 16;
pub(super) const MAX_APPLY_DIAG_WORKSPACES: usize = 16;
pub(super) const MAX_APPLY_DIAG_SCREENS: usize = 16;
/// Trace-only focus oracle cap: minted effects plus per-effect dispatch
/// rows stay bounded with honest `omitted` counts. Effects are already
/// bounded by the reply budget; this caps only the retained trace rows.
pub(super) const MAX_APPLY_DIAG_FOCUS: usize = 8;
/// Trace-only fresh receipt proof cap: the fresh full-view proof map from
/// the post-apply `receipt_updates` read (never merged applied transfers,
/// never homing). Bounded with an honest omitted count; empty means zero
/// fresh proof, never an echo of prior applied maps.
pub(super) const MAX_APPLY_DIAG_RECEIPT_VIEWS: usize = 16;

/// Redacted fixed command vocabulary for the apply diagnostic: the kind
/// alone, never window tokens, output/workspace strings, exe paths,
/// directions, or any other raw command payload.
pub(super) fn world_command_kind(command: &WorldCommand) -> &'static str {
    match command {
        WorldCommand::Focus { .. } => "focus",
        WorldCommand::Send { .. } => "send",
        WorldCommand::SelectWorkspace { .. } => "select-workspace",
        WorldCommand::SelectNumbered { .. } => "select-numbered",
        WorldCommand::SelectRelative { .. } => "select-relative",
        WorldCommand::SelectPrevious { .. } => "select-previous",
        WorldCommand::SelectTrailing { .. } => "select-trailing",
        WorldCommand::SelectDetached { .. } => "select-detached",
        WorldCommand::SendRelative { .. } => "send-relative",
        WorldCommand::SendNumbered { .. } => "send-numbered",
        WorldCommand::SetWorkspaceTiling { .. } => "set-workspace-tiling",
        WorldCommand::ToggleWorkspaceTiling { .. } | WorldCommand::ToggleActiveWorkspaceTiling => {
            "toggle-workspace-tiling"
        }
        WorldCommand::MigrateWorkspace { .. } => "migrate-workspace",
        WorldCommand::FocusDirectional { .. } => "focus-directional",
        WorldCommand::MoveDirectional { .. } => "move-directional",
        WorldCommand::SendDirectional { .. } => "send-directional",
        WorldCommand::MigrateDirectional { .. } => "migrate-directional",
        WorldCommand::ToggleMaximize { .. } => "toggle-maximize",
        WorldCommand::SetSticky { .. } => "set-sticky",
        WorldCommand::ToggleSticky { .. } => "toggle-sticky",
        WorldCommand::SetFullscreen { .. } => "set-fullscreen",
        WorldCommand::ToggleFullscreen { .. } => "toggle-fullscreen",
        WorldCommand::Operation(_) => "operation",
    }
}

/// Redacted fixed result vocabulary: the variant alone, never rects,
/// members, or bounds.
pub(super) fn command_result_kind(result: Option<&CommandResult>) -> &'static str {
    match result {
        None => "none",
        Some(CommandResult::Float { .. }) => "float",
        Some(CommandResult::Directional { .. }) => "directional",
        Some(CommandResult::Migration { .. }) => "migration",
        Some(CommandResult::Maximize { .. }) => "maximize",
        Some(CommandResult::Rejected { .. }) => "rejected",
    }
}

/// True when the fresh receipt proof differs from the last accepted trace
/// snapshot (bounded prefix plus honest omission, stamps excluded). The
/// full-view map and the homing map change together: either map changing
/// (or a changed omission) means the proof moved and must log. `None` or
/// a snapshot without `receipt_views` means first status and must log, so
/// a new arrival proof never stays quiet on a views-only match. Homing is
/// a bounded comparison only: the caller passes the truncated `receipt_homing`
/// prefix plus the true `receipt_homing_total`; omission derives from the
/// total, never the prefix length. A tail-only change past the cap with the
/// same prefix and same total is unavailable and stays quiet by design: this
/// is never whole-map proof, and no tail census, hash, or history is kept.
pub(super) fn receipt_proof_changed(
    receipt_views: &[(String, String)],
    receipt_homing: &[(String, String, String)],
    receipt_homing_total: usize,
    prior: Option<&serde_json::Value>,
) -> bool {
    let Some(prior) = prior else {
        return true;
    };
    let Some(rows) = prior
        .get("receipt_views")
        .and_then(|value| value.as_array())
    else {
        return true;
    };
    let prior_omitted = prior
        .get("receipt_views_omitted")
        .and_then(|value| value.as_u64())
        .unwrap_or(0);
    let taken = receipt_views.len().min(MAX_APPLY_DIAG_RECEIPT_VIEWS);
    let current_omitted = (receipt_views.len().saturating_sub(taken)) as u64;
    if rows.len() != taken || prior_omitted != current_omitted {
        return true;
    }
    for (index, row) in receipt_views.iter().take(taken).enumerate() {
        let prior_row = &rows[index];
        if prior_row.get("output").and_then(|v| v.as_str()) != Some(row.0.as_str())
            || prior_row.get("view").and_then(|v| v.as_str()) != Some(row.1.as_str())
        {
            return true;
        }
    }
    let homing_rows = prior
        .get("receipt_homing")
        .and_then(|value| value.as_array());
    let Some(homing_rows) = homing_rows else {
        return true;
    };
    let prior_homing_omitted = prior
        .get("receipt_homing_omitted")
        .and_then(|value| value.as_u64())
        .unwrap_or(0);
    let homing_taken = receipt_homing
        .len()
        .min(super::super::world_diff::MAX_RECEIPT_HOMING_DIAG)
        .min(receipt_homing_total);
    let homing_omitted = (receipt_homing_total.saturating_sub(homing_taken)) as u64;
    if homing_rows.len() != homing_taken || prior_homing_omitted != homing_omitted {
        return true;
    }
    for (index, row) in receipt_homing.iter().take(homing_taken).enumerate() {
        let prior_row = &homing_rows[index];
        if prior_row.get("window").and_then(|v| v.as_str()) != Some(row.0.as_str())
            || prior_row.get("output").and_then(|v| v.as_str()) != Some(row.1.as_str())
            || prior_row.get("view").and_then(|v| v.as_str()) != Some(row.2.as_str())
        {
            return true;
        }
    }
    false
}

/// Event-driven throttle: commands always log (the owner trace only runs on
/// dispatch), while observation ticks log only on change: staged raw
/// attempts (membership/view/clear/frame), any minted focus effect
/// (dispatched or held), a terminal retained-operation settlement event
/// (completion/refusal/abandonment/continuation, observation-only or not),
/// a changed hover triple (see `hover_changed`), or a stopped/partial pass.
/// Pure-idle observation ticks (no attempt, no minted effect, no settlement
/// event, unchanged hover) stay quiet; minting is transition/motion driven
/// so idle rows never re-log. A command that holds with no attempt still logs
/// on its own command row with `held > 0` and empty attempt rows, which is
/// exactly the no-attempt Hold signature. A held minted effect logs with its
/// individual hold reason, so dispatched-but-unproven and held-without-setter
/// are both distinguishable from idle quiet.
pub(super) fn should_log_apply(
    command_kind: &str,
    stats: &super::super::world_diff::ApplyStats,
    member_attempts: &[tiler_core::world_report::MemberAttempt],
    view_attempts: &[LogicalViewWrite],
    frame_attempts: &[tiler_core::world_report::FrameAttempt],
    state_attempts: &[tiler_core::world_report::StateAttempt],
    reply: &WorldReplyV4,
) -> bool {
    if command_kind != "observation" {
        return true;
    }
    if !member_attempts.is_empty()
        || !view_attempts.is_empty()
        || !frame_attempts.is_empty()
        || !state_attempts.is_empty()
    {
        return true;
    }
    if !reply.operation_settled.is_empty() {
        return true;
    }
    if !stats.focus_dispatch.is_empty() {
        return true;
    }
    // In-flight clearing/landing rows are first-class evidence: a pass
    // that only cleared a remembered flight (landing, supersession,
    // lifetime end) must emit its clearing row, not stay quiet.
    if !stats.inflight_events.is_empty()
        || stats.inflight_total > 0
        || stats.foreground_meta_omitted > 0
    {
        return true;
    }
    // Executed visibility posts are first-class evidence too: a pass
    // whose only trace is an executed hide/reveal post (or its omission
    // past the row cap) must emit its rows, not stay quiet.
    if !stats.visibility_posts.is_empty() || stats.visibility_total > 0 {
        return true;
    }
    // Executed geometry setters are first-class evidence too: a pass
    // whose only trace is a synchronous frame write (or its omission
    // past the row cap) must emit its rows, not stay quiet.
    if !stats.frame_posts.is_empty() || stats.frame_post_total > 0 {
        return true;
    }
    if stats.stopped_mid_apply || stats.partial {
        return true;
    }
    stats.geometry_writes
        + stats.membership_writes
        + stats.view_writes
        + stats.creations
        + stats.removals
        + stats.effects
        + stats.cursor_warps
        > 0
}

/// Bounded fresh-focus trace row for the `world-apply` diag (TRACE-ONLY).
/// The token/cursor/settings describe the CURRENT report; the nested
/// `last_focused_leg` is the core's cached historical leg decision (last
/// fresh admission), never the current focus fact. Never mixed: the stale
/// misread this split prevents is treating the cached leg's reported flag
/// as the current token's presence. Fixed shape, no payload bytes, no
/// input; the token is a stable lifetime id, never a title.
pub(super) fn fresh_route_value(
    focused_token: &str,
    cursor: Option<(i32, i32)>,
    fresh_placement: &str,
    switch_target: &str,
    trace: (Option<String>, Option<String>, Option<String>, &'static str),
) -> serde_json::Value {
    serde_json::json!({
        "focused_token": focused_token,
        "focused_reported": !focused_token.is_empty(),
        "cursor": cursor,
        "fresh_placement": fresh_placement,
        "switch_target": switch_target,
        "last_focused_leg": {
            "current": trace.0,
            "retained": trace.1,
            "chosen": trace.2,
            "basis": trace.3,
        },
    })
}

/// Trace-only rect rendering for the `world-apply` diag: `Rect` carries no
/// `Serialize` impl, so rows render the fixed `{x,y,w,h}` shape by hand.
pub(super) fn rect_value(rect: tiler_core::geometry::Rect) -> serde_json::Value {
    serde_json::json!({
        "x": rect.x,
        "y": rect.y,
        "w": rect.w,
        "h": rect.h,
    })
}

pub(super) fn workspace_ref_value(
    reference: &tiler_core::world_report::WorkspaceRef,
) -> serde_json::Value {
    match reference {
        tiler_core::world_report::WorkspaceRef::Logical { output, workspace } => {
            serde_json::json!({
                "kind": "logical",
                "out": output.0.clone(),
                "ws": workspace.0.clone(),
            })
        }
        tiler_core::world_report::WorkspaceRef::Native { output, workspace } => {
            serde_json::json!({
                "kind": "native",
                "out": output.0.clone(),
                "ws": workspace.as_str(),
            })
        }
    }
}

/// Mechanical membership disposition token (called setter or the consumed
/// already-at-target readback).
pub(super) fn member_disposition_str(
    disposition: tiler_core::world_report::MemberDisposition,
) -> &'static str {
    match disposition {
        tiler_core::world_report::MemberDisposition::Called(setter) => setter.as_str(),
        tiler_core::world_report::MemberDisposition::AlreadyAtTarget => "already-at-target",
        tiler_core::world_report::MemberDisposition::RefusedBeforeCall => "refused-before-call",
    }
}

/// Project one authority scope into trace JSON (`Output` or explicit
/// `Workspace`), never the Rust struct (which is not `Serialize`).
pub(super) fn authority_scope_value(
    scope: &tiler_core::world_report::AuthorityScope,
) -> serde_json::Value {
    match scope {
        tiler_core::world_report::AuthorityScope::Output(output) => {
            serde_json::json!({
                "kind": "output",
                "out": output.0.clone(),
            })
        }
        tiler_core::world_report::AuthorityScope::Workspace { output, workspace } => {
            serde_json::json!({
                "kind": "workspace",
                "out": output.0.clone(),
                "ws": workspace.0.clone(),
            })
        }
    }
}

/// Pure trace-row builder for one apply pass (TRACE-ONLY: no actuation
/// input, no retry, no interpretation). Raw attempt rows appear only when
/// the diff dispatched a setter this pass: setter-side write counts never
/// fabricate a proof row. Desired homing/views ride labeled `desired_*`,
/// never as observed proof. Pending window-operation desire (published
/// `frame_operation` tokens) rides labeled
/// `desired_operations`, one row per actual token; actual raw frame writes
/// ride `frames`; terminal core verdicts ride `operation_settled`. The three
/// stay distinct: desire is pending intent, attempts are mechanical facts,
/// events are terminal verdicts. An empty `desired_operations` on a fresh
/// accepted reply is truthfully no PUBLISHED operation desire; it never
/// claims an ambiguous internally-retained binding retired. Only terminal
/// events prove a retained clear/float binding retired (refusal,
/// abandonment, supersession, continuation, or frame-proven float
/// completion). The accepted desired projection (`desired_windows` with
/// SEPARATE `allocation` vs `effective_frame` plus per-property authority,
/// floating, lifetime/homing, and operation tokens; `desired_outputs` with
/// the logical views; `desired_workspaces`) rides from the exact accepted
/// `reply`, never synthesized from native observations or expectations.
/// The geometry basis (`desired_geometry` screen rows with wire `output`,
/// `full`/`work` rects, `complete`, `primary`, the target `scale`, and
/// presence-only `identity` booleans for manufacturer/model/serial/
/// connector — never the identity text) rides from the actual dispatched
/// `report` screens, never a separate
/// native area copy: the row is published only when the report/report-reply
/// binding proves the screens are the reply's own accepted input
/// (`request_id`, `observation_seq` vs `based_on_observation_seq`,
/// `adapter_incarnation`, `core_generation`, `contract_version`). A paired
/// row carries `geometry_status: "paired"` with an honest numeric omission;
/// an unpaired report carries empty geometry, a null omission (never a valid
/// zero-completeness signal), and `geometry_status: "mismatch"` with the
/// presented report provenance, so unpaired geometry can never be mistaken
/// for the reply's accepted input. `duplicate` rows repeat the cached accepted
/// reply (identical report digest, no new revision); `command-consumed` rows
/// carry a freshly accepted observation reply whose already-consumed command
/// never re-executed. Both keep a truthful `delivery` label, never a
/// fresh-acceptance claim; `request`/`revision`/`observation` provenance joins
/// attempt rows (`window`/`op`/`attempt_ms`) and native lifetimes. Every new
/// array carries an honest `*_omitted` count and empty means zero desire,
/// never an absent field. The only refusal detail available from existing values is
/// the raw setter vocabulary: the [`NativeOps`] contract surfaces explicit
/// refusal as `Ok(false)` and torn state as `Err` without a native errno,
/// so deeper refusal detail would need a broader seam change (reported as a
/// limitation, not papered over here).
// Sixteen inputs are the disjoint trace context plus the pass products
// (reply, delivery, command kind, stats, raw attempts, fresh receipt proof,
// cursor-hit/FFC, dispatched-report geometry basis); bundling would hide
// the call-site borrow split the tick relies on.
#[allow(clippy::too_many_arguments)]
pub(super) fn apply_diag_value(
    tick: u64,
    reply: &WorldReplyV4,
    delivery: &'static str,
    command_kind: &str,
    stats: &super::super::world_diff::ApplyStats,
    member_attempts: &[tiler_core::world_report::MemberAttempt],
    view_attempts: &[LogicalViewWrite],
    command_result: Option<&CommandResult>,
    frame_attempts: &[tiler_core::world_report::FrameAttempt],
    state_attempts: &[tiler_core::world_report::StateAttempt],
    fresh_route: serde_json::Value,
    cursor_hit: Option<String>,
    ffc_enabled: bool,
    report: &tiler_core::world_report::WorldReportV4,
    receipt_views: &[(String, String)],
    receipt_proof_mono_ms: Option<u64>,
) -> serde_json::Value {
    let member_rows: Vec<serde_json::Value> = member_attempts
        .iter()
        .take(MAX_APPLY_DIAG_ATTEMPTS)
        .map(|item| {
            serde_json::json!({
                "op": item.operation_id.clone(),
                "window": item.window.0.clone(),
                "out": item.target_output.0.clone(),
                "ws": item.target_workspace.clone(),
                "setter": member_disposition_str(item.disposition),
                "pre": item.pre.as_ref().map(workspace_ref_value),
                "post": item.post.as_ref().map(workspace_ref_value),
                "attempt_ms": item.attempt_ms,
            })
        })
        .collect();
    let view_rows: Vec<serde_json::Value> = view_attempts
        .iter()
        .take(MAX_APPLY_DIAG_ATTEMPTS)
        .map(|item| {
            let logical_view = |ws: &String| {
                serde_json::json!({
                    "kind": "logical",
                    "out": item.target_output.0,
                    "ws": ws,
                })
            };
            serde_json::json!({
                "op": item.operation_id.clone(),
                "out": item.target_output.0.clone(),
                "ws": item.target_workspace.clone(),
                "setter": item.disposition.as_str(),
                "pre": item.pre.as_ref().map(logical_view),
                "post": item.post.as_ref().map(logical_view),
                "base": item.baseline.as_ref().map(logical_view),
                "attempt_ms": item.attempt_ms,
            })
        })
        .collect();
    // Terminal retained-operation lifecycle events for this reply (one per
    // retired binding, with original op/window/outcome): pending desire
    // rides `desired_operations` below, actual raw attempts ride `frames`
    // (float placements) and `clears` (maximize clears) above, holds emit
    // nothing, and frame-proven float completion rides the float settlement
    // outcome. Covers both clear and float bindings (continuation,
    // refusal, abandonment, supersession, float completion). Never a
    // success claim: `continued-tiled`/`continued-float` mean the intent
    // resumed, never that the final frame arrived.
    let operation_settled_rows: Vec<serde_json::Value> = reply
        .operation_settled
        .iter()
        .take(MAX_APPLY_DIAG_ATTEMPTS)
        .map(|event| {
            serde_json::json!({
                "op": event.operation_id.clone(),
                "window": event.window.0.clone(),
                "outcome": event.outcome.as_str(),
                "cause": event.cause,
            })
        })
        .collect();
    // Actual raw frame writes this pass produced, bounded with an honest
    // omitted count: operation id (null for ordinary writes with no
    // placement authority) plus window/target/setter/prewrite/readback/DPI
    // pair so a live leg can join the attempt to its published desire.
    let frame_rows: Vec<serde_json::Value> = frame_attempts
        .iter()
        .take(MAX_APPLY_DIAG_ATTEMPTS)
        .map(|item| {
            let (purpose, operation_id, prewrite) = match &item.purpose {
                tiler_core::world_report::FramePurpose::Layout => ("layout", None, None),
                tiler_core::world_report::FramePurpose::FloatPlacement {
                    operation_id,
                    prewrite,
                } => ("float-placement", Some(operation_id.clone()), *prewrite),
            };
            serde_json::json!({
                "op": operation_id,
                "window": item.window.0.clone(),
                "target": rect_value(item.target),
                "setter": item.disposition.as_str(),
                "purpose": purpose,
                "prewrite": prewrite.map(rect_value),
                "readback": item.readback.map(rect_value),
                "dpi_before": item.dpi_before,
                "dpi_after": item.dpi_after,
                "attempt_id": item.attempt_id,
                "attempt_ms": item.attempt_ms,
            })
        })
        .collect();
    // Raw native-state writes this pass produced (fullscreen/maximize/sticky/
    // above), bounded with an honest omitted count: window/property/target
    // correlation plus the original acted-on revision and stamp, the setter
    // disposition vocabulary shared with frame setters, and the live
    // pre/post property reads. `null` pre/post means unreadable, never a
    // fabricated false. Never a verdict: the core owns completion.
    let state_rows: Vec<serde_json::Value> = state_attempts
        .iter()
        .take(MAX_APPLY_DIAG_ATTEMPTS)
        .map(|item| {
            serde_json::json!({
                "window": item.window.0.clone(),
                "property": item.property.as_str(),
                "target": item.target,
                "rev": item.revision,
                "setter": item.disposition.as_str(),
                "pre": item.pre,
                "post": item.post,
                "attempt_ms": item.attempt_ms,
            })
        })
        .collect();
    // Published pending frame-operation desire: one row per actual
    // `frame_operation` token in window order, with the frame target when
    // already available. Bounded with an honest omitted count. Empty on a
    // fresh accepted reply is truthfully no published operation; it never
    // claims an ambiguous internally-retained binding retired (only
    // terminal events prove that).
    let desired_operation_total: usize = reply
        .windows
        .iter()
        .filter(|row| {
            row.frame_operation
                .as_deref()
                .is_some_and(|op| !op.is_empty())
        })
        .count();
    let desired_operation_rows: Vec<serde_json::Value> = reply
        .windows
        .iter()
        .filter_map(|row| {
            let op = row.frame_operation.as_deref()?;
            (!op.is_empty()).then(|| {
                serde_json::json!({
                    "op": op,
                    "window": row.lifetime.0.clone(),
                    "kind": "frame",
                    "target": row.effective_frame.map(rect_value),
                })
            })
        })
        .take(MAX_APPLY_DIAG_ATTEMPTS)
        .collect();
    // Accepted desired projection from the exact reply: separate allocation
    // (canonical slot, never a write target) from effective_frame (the only
    // writable target), with per-property authority, floating, homing, and
    // operation tokens. Same lifetime/op vocabulary as the attempt rows so
    // a live leg can join desire to mechanical facts. Bounded with honest
    // omission; empty means zero desire, never an absent field.
    let desired_windows: Vec<serde_json::Value> = reply
        .windows
        .iter()
        .take(MAX_APPLY_DIAG_WINDOWS)
        .map(|row| {
            serde_json::json!({
                "window": row.lifetime.0.clone(),
                "out": row.output.0.clone(),
                "ws": row.workspace.clone(),
                "allocation": row.allocation.map(rect_value),
                "effective_frame": row.effective_frame.map(rect_value),
                "frame_authority": row.frame_authority.as_str(),
                "frame_hold": row.frame_authority.hold_reason().map(|reason| reason.as_str()),
                "membership_authority": row.membership_authority.as_str(),
                "membership_hold": row.membership_authority.hold_reason().map(|reason| reason.as_str()),
                "floating": row.floating,
                "float_origin": row.float_origin.map(|origin| origin.as_str()),
                "frame_op": row.frame_operation.clone(),
                "automatic_clear_pending": row.state.iter().any(|state| {
                    state.property == tiler_core::world_report::StateProperty::Maximized
                        && !state.value
                        && state.automatic_clear
                        && state.authority == tiler_core::world_report::ScopeAuthority::Controlled
                }),
            })
        })
        .collect();
    // Accepted logical views: the core-owned desired output targets, labeled
    // `desired_outputs` so they never mix with raw view-attempt pre/post/base
    // proof in `views`.
    let desired_outputs: Vec<serde_json::Value> = reply
        .outputs
        .iter()
        .take(MAX_APPLY_DIAG_OUTPUTS)
        .map(|row| {
            serde_json::json!({
                "output": row.output.0.clone(),
                "logical_view": row.logical_view.clone(),
                "tiling_mode": row.tiling_mode.as_str(),
                "hold": row.hold.map(|reason| reason.as_str()),
            })
        })
        .collect();
    let desired_workspaces: Vec<serde_json::Value> = reply
        .workspaces
        .iter()
        .take(MAX_APPLY_DIAG_WORKSPACES)
        .map(|row| {
            serde_json::json!({
                "id": row.id.clone(),
                "output": row.output.0.clone(),
                "scope": authority_scope_value(&row.scope),
                "order": row.order,
                "tiling_mode": row.tiling_mode.as_str(),
                "existence": row.existence,
                "hold": row.hold.map(|reason| reason.as_str()),
            })
        })
        .collect();
    // Geometry basis from the actual dispatched report: the report screens
    // that produced this accepted reply, published with wire output ids so
    // a live leg can join them to `desired_outputs` and attempt `out`
    // fields. Published only on a proven report/reply binding (request,
    // observation, incarnation, generation, contract all match); otherwise
    // empty with a null omission and an explicit mismatch status, so
    // unpaired screens can never be mistaken for the reply's accepted
    // input. Bounded with honest omission on the paired path.
    let geometry_paired = report.request_id == reply.request_id
        && report.observation_seq == reply.based_on_observation_seq
        && report.adapter_incarnation == reply.adapter_incarnation
        && report.core_generation == reply.core_generation
        && report.contract_version == reply.contract_version;
    let geometry_rows: Vec<serde_json::Value> = if geometry_paired {
        report
            .screens
            .iter()
            .take(MAX_APPLY_DIAG_SCREENS)
            .map(|screen| {
                serde_json::json!({
                    "output": screen.output.0.clone(),
                    "primary": report.primary_output.as_ref() == Some(&screen.output),
                    "full": screen.full_rect.map(rect_value),
                    "work": screen.work_area.map(rect_value),
                    "complete": screen.complete,
                    "scale": screen.scale,
                    "identity": {
                        "manufacturer": screen.identity.manufacturer.is_some(),
                        "model": screen.identity.model.is_some(),
                        "serial": screen.identity.serial.is_some(),
                        "connector": screen.identity.connector.is_some(),
                    },
                })
            })
            .collect()
    } else {
        Vec::new()
    };
    // Preserve the actual W2 evidence that rode the matching report, not a
    // reconstruction from desired homing or eventual foreground. Cap the
    // flattened rows across all grants, with the same provenance as geometry.
    let (arrival_brackets, arrival_brackets_omitted) = if geometry_paired {
        use tiler_core::world_report::{ArrivalLocation, VisibilitySample};
        let sample = |read: &VisibilitySample| {
            serde_json::json!({
                "obs": read.obs,
                "lifetime_matched": read.lifetime_matched,
                "visible": read.visibility.visible,
                "suppression_owned": read.visibility.suppression_owned,
                "minimized": read.minimized,
                "host_hidden": read.host_hidden,
            })
        };
        let rows: Vec<_> = report
            .focus_feedback
            .iter()
            .flat_map(|feedback| feedback.arrival.iter().map(move |row| (feedback, row)))
            .take(MAX_APPLY_DIAG_ATTEMPTS)
            .map(|(feedback, row)| {
                let out = match &row.location {
                    ArrivalLocation::Output { out } => out.as_ref().map(|id| id.0.as_str()),
                    ArrivalLocation::Native { .. } => None,
                };
                serde_json::json!({
                    "id": feedback.id,
                    "target": feedback.target.as_ref().map(|w| w.0.as_str()),
                    "rev": feedback.revision,
                    "foreground_proven": feedback.foreground_proven,
                    "window": row.window.0,
                    "obs": row.obs,
                    "kind": row.location.kind_str(),
                    "out": out,
                    "frame": row.frame.map(rect_value),
                    "before": sample(&row.before),
                    "after": sample(&row.after),
                })
            })
            .collect();
        let total: usize = report.focus_feedback.iter().map(|f| f.arrival.len()).sum();
        let omitted = total.saturating_sub(rows.len());
        (rows, Some(omitted))
    } else {
        (Vec::new(), None)
    };
    let held_scopes: Vec<serde_json::Value> = reply
        .scopes
        .iter()
        .filter(|status| status.authority != tiler_core::world_report::ScopeAuthority::Controlled)
        .take(MAX_APPLY_DIAG_SCOPES)
        .map(|status| {
            serde_json::json!({
                "scope": authority_scope_value(&status.scope),
                "authority": status.authority.as_str(),
                "reason": status.authority.hold_reason().map(|reason| reason.as_str()),
            })
        })
        .collect();
    let desired_transfers: Vec<serde_json::Value> = reply
        .transfers
        .iter()
        .take(MAX_APPLY_DIAG_TRANSFERS)
        .map(|transfer| {
            let (kind, window) = match &transfer.kind {
                TransferKind::Window(id) => ("window", Some(id.0.clone())),
                TransferKind::View => ("view", None),
                TransferKind::Migration => ("migration", None),
            };
            serde_json::json!({
                "op": transfer.operation_id.clone(),
                "kind": kind,
                "window": window,
                "target_output": transfer.target_output.0.clone(),
                "target_workspace": transfer.target_workspace.clone(),
                "follow": transfer.follow,
                "held": transfer.held,
            })
        })
        .collect();
    let focus_effects: Vec<serde_json::Value> = reply
        .focus_request
        .iter()
        .map(|request| {
            serde_json::json!({
                "id": request.id.clone(),
                "kind": request.cause.as_str(),
                "target": request.target.feedback_target().map(|w| w.0).unwrap_or_default(),
                "out": request.output.0.clone(),
                "ws": request.workspace.clone(),
            })
        })
        .collect();
    let focus_dispatch: Vec<serde_json::Value> = stats
        .focus_dispatch
        .iter()
        .take(MAX_APPLY_DIAG_FOCUS)
        .map(|row| {
            let mut value = serde_json::json!({
                "id": row.id.clone(),
                "target": row.target.clone(),
                "kind": row.kind,
                "dispatched": row.dispatched,
                "setter": row.setter,
                "foreground": row.foreground,
                "hold": row.hold,
                "fg_baseline": row.fg_baseline.clone(),
                "fg_live": row.fg_live.clone(),
                "api": row.api,
                "call_mono_ms": row.call_mono_ms,
                "ret_mono_ms": row.ret_mono_ms,
                "fg_proof_mono_ms": row.fg_proof_mono_ms,
                "gui_dispatch": row.gui_dispatch.clone(),
                "gui_landing": row.gui_landing.clone(),
                "primitive_called": row.primitive_called,
                "native_return": row.native_return,
                "hwnd": row.hwnd,
                "pid": row.pid,
                "creation": row.creation.clone(),
            });
            // Exception-only volume: the exact-desktop marker exists solely
            // on dispatches that passed the foreground-fullscreen veto
            // through the explicit-selection exception. Every other row
            // omits the key entirely, never as false.
            if row.desktop_exception {
                value["desktop_exception"] = serde_json::json!(true);
            }
            // Refusal-only volume: the refusal detail keys exist solely on
            // traced `Ok(false)` veto rows (`refusal_gate` is `Some` only
            // there). Every other row omits them entirely, never as nulls.
            // The `fg_gate_*` gate-time keys ride only the
            // `focus-write-veto` refusal rows; other gates omit them.
            if let Some(gate) = row.refusal_gate {
                value["refusal_gate"] = serde_json::json!(gate);
                value["refusal_reason"] = serde_json::json!(row.refusal_reason);
                value["target_visible"] = serde_json::json!(row.target_visible);
                value["target_cloaked"] = serde_json::json!(row.target_cloaked);
                value["target_hidden"] = serde_json::json!(row.target_hidden);
                value["fg_identity"] = serde_json::json!(row.fg_identity);
                if let Some(gate_identity) = row.fg_gate_identity {
                    value["fg_gate_identity"] = serde_json::json!(gate_identity);
                }
                if let Some(kind) = row.fg_veto_kind {
                    value["fg_veto_kind"] = serde_json::json!(kind);
                }
                if let Some(readable) = row.fg_readable {
                    value["fg_readable"] = serde_json::json!(readable);
                }
                if let Some(shell) = row.fg_shell {
                    value["fg_shell"] = serde_json::json!(shell);
                }
                if let Some(fullscreen) = row.fg_fullscreen {
                    value["fg_fullscreen"] = serde_json::json!(fullscreen);
                }
                if let Some(visible) = row.fg_visible {
                    value["fg_visible"] = serde_json::json!(visible);
                }
                if let Some(exe) = row.fg_exe.as_deref() {
                    value["fg_exe"] = serde_json::json!(exe);
                }
            }
            value
        })
        .collect();
    // Trace-only in-flight clearing/landing rows for this pass: why each
    // remembered flight ended, with the clearing edge's delivery/owner
    // stamps when an edge cleared it. Bounded with an honest omitted
    // count derived from the unbounded `inflight_total`, never the
    // truncated stored rows.
    let inflight_rows: Vec<serde_json::Value> = stats
        .inflight_events
        .iter()
        .take(MAX_APPLY_DIAG_FOCUS)
        .map(|row| {
            serde_json::json!({
                "token": row.token.clone(),
                "effect": row.effect.clone(),
                "cause": row.cause,
                "edge_event_ms": row.edge_event_ms,
                "edge_queued_mono_ms": row.edge_queued_mono_ms,
                "edge_drain_mono_ms": row.edge_drain_mono_ms,
                "resolve_mono_ms": row.resolve_mono_ms,
                "gui": row.gui.clone(),
                "hwnd": row.hwnd,
                "pid": row.pid,
                "creation": row.creation.clone(),
            })
        })
        .collect();
    // Trace-only executed visibility posts for this pass: the actual host
    // API that ran per hide/reveal post, with the activation-affecting
    // parameter (async `SetWindowPos` flag word or `ShowWindowAsync`
    // command) and the post verdict. Call-to-return alone never proves
    // arrival; the visibility proof rides the views/members rows.
    // Bounded with an honest omitted count derived from the unbounded
    // `visibility_total`, never the truncated stored rows.
    let visibility_rows: Vec<serde_json::Value> = stats
        .visibility_posts
        .iter()
        .take(crate::product_hide::sys::MAX_VISIBILITY_POSTS)
        .map(|row| {
            serde_json::json!({
                "hwnd": row.hwnd,
                "hide": row.hide,
                "api": row.api,
                "flags": row.flags,
                "cmd": row.cmd,
                "posted": row.posted,
                "call_mono_ms": row.call_mono_ms,
                "ret_mono_ms": row.ret_mono_ms,
                "poll_wait_ms": row.poll_wait_ms,
                "poll_sleeps": row.poll_sleeps,
                "poll_outcome": row.poll_outcome,
                "ledger_ms": row.ledger_ms,
            })
        })
        .collect();
    // Trace-only executed geometry setters for this pass: the actual
    // synchronous `SetWindowPos` per frame write, with stamps strictly
    // around the call and its microsecond duration. Call-to-return alone
    // never proves arrival; the immediate readback rides `frames`.
    // Bounded with an honest omitted count derived from the unbounded
    // `frame_post_total`, never the truncated stored rows.
    let frame_post_rows: Vec<serde_json::Value> = stats
        .frame_posts
        .iter()
        .take(super::super::world_diff::MAX_FRAME_POST_DIAG)
        .map(|row| {
            serde_json::json!({
                "hwnd": row.hwnd,
                "call_mono_ms": row.call_mono_ms,
                "ret_mono_ms": row.ret_mono_ms,
                "duration_us": row.duration_us,
            })
        })
        .collect();
    // Trace-only fresh receipt proof: the fresh full-view map from the
    // post-apply `receipt_updates` read, captured before merged applied
    // transfers so the source stays fresh-only (never stale/ambiguous
    // merged state). Only the `read_view` map rides, never homing fields or
    // source flags. Empty means zero fresh proof, never an echo of prior
    // applied maps. Bounded with an honest omitted count.
    let receipt_rows: Vec<serde_json::Value> = receipt_views
        .iter()
        .take(MAX_APPLY_DIAG_RECEIPT_VIEWS)
        .map(|(output, view)| {
            serde_json::json!({
                "output": output,
                "view": view,
            })
        })
        .collect();
    let mut out = serde_json::json!({
        "event": "world-apply",
        "tick": tick,
        "request": reply.request_id.clone(),
        "revision": reply.state_revision,
        "observation": reply.based_on_observation_seq,
        "delivery": delivery,
        "command": command_kind,
        "command_consumed": reply.command_consumed,
        "command_result": command_result_kind(command_result),
        "invalidation_pending": super::super::observe::hook_cause_summary()
            .into_iter()
            .map(|(cause, pending)| serde_json::json!({
                "cause": cause,
                "pending": pending,
            }))
            .collect::<Vec<serde_json::Value>>(),
        "stats": {
            "geometry_writes": stats.geometry_writes,
            "membership_writes": stats.membership_writes,
            "view_writes": stats.view_writes,
            "creations": stats.creations,
            "removals": stats.removals,
            "effects": stats.effects,
            "cursor_warps": stats.cursor_warps,
            "held": stats.held,
            "migration_total": stats.migration_total,
            "migration_proven": stats.migration_proven,
            "staged_reveals": stats.staged_reveals,
            "staged_focus": stats.staged_focus,
            "staged_hides": stats.staged_hides,
            "show_posts_done_mono_ms": stats.show_posts_done_mono_ms,
            "arrivals_visible_mono_ms": stats.arrivals_visible_mono_ms,
            "departures_hidden_mono_ms": stats.departures_hidden_mono_ms,
            "stopped_mid_apply": stats.stopped_mid_apply,
            "partial": stats.partial,
        },
        "cursor_hit": cursor_hit,
        "ffc_enabled": ffc_enabled,
        "warp_capability": super::super::settings::WARP_SUPPORTED,
        "warp_request": reply.warp_request.as_ref().map_or(
            serde_json::Value::Null,
            |request| serde_json::json!({
                "id": request.id.clone(),
                "target": request.target.0.clone(),
                "rev": request.revision,
                "out": request.output.0.clone(),
                "ws": request.workspace.0.clone(),
                "point": [request.point.0, request.point.1],
                "pointer_baseline": request.pointer_baseline,
            }),
        ),
        // Witness defaults: the production sites attach the staged values
        // from `WorldOwner::report_witness`; absent staging is null.
        "pointer_activity": serde_json::Value::Null,
        "warp_spent": serde_json::Value::Null,
        "members": member_rows,
        "members_omitted": member_attempts
            .len()
            .saturating_sub(MAX_APPLY_DIAG_ATTEMPTS.min(member_attempts.len())),
        "views": view_rows,
        "views_omitted": view_attempts
            .len()
            .saturating_sub(MAX_APPLY_DIAG_ATTEMPTS.min(view_attempts.len())),
        "frames": frame_rows,
        "frames_omitted": frame_attempts
            .len()
            .saturating_sub(frame_rows.len()),
        "desired_operations": desired_operation_rows,
        "desired_operations_omitted": desired_operation_total
            .saturating_sub(desired_operation_rows.len()),
        "operation_settled": operation_settled_rows,
        "operation_settled_omitted": reply
            .operation_settled
            .len()
            .saturating_sub(operation_settled_rows.len()),
        "held_scopes": held_scopes,
        "held_scopes_omitted": reply
            .scopes
            .iter()
            .filter(|status| {
                status.authority != tiler_core::world_report::ScopeAuthority::Controlled
            })
            .count()
            .saturating_sub(held_scopes.len()),
        "desired_transfers": desired_transfers,
        "desired_transfers_omitted": reply
            .transfers
            .len()
            .saturating_sub(desired_transfers.len()),
        "focus_effects": focus_effects,
        "focus_effects_omitted": usize::from(reply.focus_request.is_some())
            .saturating_sub(focus_effects.len()),
        "focus_dispatch": focus_dispatch,
        "focus_dispatch_omitted": usize::from(reply.focus_request.is_some())
            .saturating_sub(focus_dispatch.len()),
        "inflight_events": inflight_rows,
        "inflight_events_omitted": stats
            .inflight_total
            .saturating_sub(stats.inflight_events.len().min(MAX_APPLY_DIAG_FOCUS)),
        "foreground_meta_omitted": stats.foreground_meta_omitted,
        "visibility_posts": visibility_rows,
        "visibility_posts_omitted": stats
            .visibility_total
            .saturating_sub(
                stats
                    .visibility_posts
                    .len()
                    .min(crate::product_hide::sys::MAX_VISIBILITY_POSTS),
            ),
        "fresh_route": fresh_route,
    });
    // Inserted after construction (the literal above is at the macro
    // recursion limit): executed geometry setters plus their honest
    // omitted count.
    out["frame_posts"] = serde_json::Value::Array(frame_post_rows);
    out["frame_posts_omitted"] = serde_json::json!(
        stats.frame_post_total.saturating_sub(
            stats
                .frame_posts
                .len()
                .min(super::super::world_diff::MAX_FRAME_POST_DIAG)
        )
    );
    // Shared batch attribution for this pass's batch posts: one poll
    // note per batch phase plus the summed bulk ledger time, counted
    // once at batch level alongside the preserved post rows above.
    out["visibility_batch_polls"] = serde_json::Value::Array(
        stats
            .visibility_batch_polls
            .iter()
            .map(|note| {
                serde_json::json!({
                    "wait_ms": note.poll.wait_ms,
                    "sleeps": note.poll.sleeps,
                    "outcome": note.poll.outcome,
                })
            })
            .collect(),
    );
    // Join details: the range/count/direction/ledger association
    // between those poll notes and the preserved post rows.
    out["visibility_batches"] = serde_json::Value::Array(
        stats
            .visibility_batch_polls
            .iter()
            .map(|note| {
                serde_json::json!({
                    "first_ordinal": note.first_ordinal,
                    "count": note.count,
                    "hide": note.hide,
                    "wait_ms": note.poll.wait_ms,
                    "sleeps": note.poll.sleeps,
                    "outcome": note.poll.outcome,
                    "ledger_ms": note.ledger_ms,
                })
            })
            .collect(),
    );
    out["visibility_batch_ledger_ms"] = serde_json::json!(stats.visibility_batch_ledger_ms);
    out["arrival_brackets"] = serde_json::Value::Array(arrival_brackets);
    out["arrival_brackets_omitted"] = serde_json::json!(arrival_brackets_omitted);
    out["states"] = serde_json::Value::Array(state_rows);
    out["states_omitted"] = serde_json::json!(
        state_attempts
            .len()
            .saturating_sub(state_attempts.len().min(MAX_APPLY_DIAG_ATTEMPTS))
    );
    out["receipt_views"] = serde_json::Value::Array(receipt_rows);
    out["receipt_views_omitted"] = serde_json::json!(
        receipt_views
            .len()
            .saturating_sub(out["receipt_views"].as_array().map_or(0, |rows| rows.len()))
    );
    out["receipt_proof_mono_ms"] = match receipt_proof_mono_ms {
        Some(stamp) => serde_json::json!(stamp),
        None => serde_json::Value::Null,
    };
    // Post-apply arrival map (fresh homing proof, distinct from the full-view
    // map above): the current-order equivalent arrival proof. Same
    // `receipt_proof_mono_ms` instant proves both maps post-apply; the staged
    // pre-focus proof (`stats.arrivals_visible_mono_ms`) is earlier and
    // separate. Empty means zero fresh arrival proof (empty arrival stays
    // N/A): extraction must require a homing row for the target view before
    // using the stamp, never treat the stamp alone as arrival success.
    // Bounded with an honest omitted count.
    let homing_rows: Vec<serde_json::Value> = stats
        .receipt_homing
        .iter()
        .take(super::super::world_diff::MAX_RECEIPT_HOMING_DIAG)
        .map(|(token, output, view)| {
            serde_json::json!({
                "window": token,
                "output": output,
                "view": view,
            })
        })
        .collect();
    out["receipt_homing"] = serde_json::Value::Array(homing_rows);
    out["receipt_homing_omitted"] = serde_json::json!(
        stats.receipt_homing_total.saturating_sub(
            out["receipt_homing"]
                .as_array()
                .map_or(0, |rows| rows.len())
        )
    );
    out["desired_windows"] = serde_json::Value::Array(desired_windows);
    out["desired_windows_omitted"] = serde_json::json!(
        reply
            .windows
            .len()
            .saturating_sub(reply.windows.len().min(MAX_APPLY_DIAG_WINDOWS))
    );
    out["desired_outputs"] = serde_json::Value::Array(desired_outputs);
    out["desired_outputs_omitted"] = serde_json::json!(
        reply.outputs.len().saturating_sub(
            out["desired_outputs"]
                .as_array()
                .map_or(0, |rows| rows.len())
        )
    );
    out["desired_workspaces"] = serde_json::Value::Array(desired_workspaces);
    out["desired_workspaces_omitted"] = serde_json::json!(
        reply.workspaces.len().saturating_sub(
            out["desired_workspaces"]
                .as_array()
                .map_or(0, |rows| rows.len())
        )
    );
    out["desired_geometry"] = serde_json::Value::Array(geometry_rows);
    out["desired_geometry_omitted"] = if geometry_paired {
        serde_json::json!(
            report.screens.len().saturating_sub(
                out["desired_geometry"]
                    .as_array()
                    .map_or(0, |rows| rows.len())
            )
        )
    } else {
        serde_json::Value::Null
    };
    out["geometry_status"] = serde_json::json!(if geometry_paired {
        "paired"
    } else {
        "mismatch"
    });
    out["geometry_report"] = serde_json::json!({
        "request": report.request_id.clone(),
        "observation": report.observation_seq,
        "incarnation": report.adapter_incarnation.clone(),
        "generation": report.core_generation.clone(),
    });
    out
}

/// Attach the staged report witness to a `world-apply` row: the loop-thread
/// raw-input pointer generation (`None` when uninstalled, never a fabricated
/// count) and the exact warp id spent this generation. Both keys are set
/// unconditionally so an absent witness is explicit `null`.
pub(super) fn attach_warp_witness(
    value: &mut serde_json::Value,
    witness: (Option<u64>, Option<String>),
) {
    let (pointer_activity, warp_spent) = witness;
    value["pointer_activity"] = serde_json::json!(pointer_activity);
    value["warp_spent"] = serde_json::json!(warp_spent);
}

/// Trace-only emission for one apply pass. Event-driven owner trace only:
/// no input-hook cost, no native re-read, no per-window dump. Returns true
/// when a row was emitted (the caller records the hover triple then, never
/// on quiet ticks).
// Twenty-two inputs are the disjoint trace context plus the pass products
// (reply, delivery, command kind, stats, raw attempts, fresh receipt proof,
// cursor-hit/FFC, dispatched-report geometry basis, staged report witness,
// hover-change, receipt-change, command-receipt stamp); bundling would hide
// the call-site borrow split.
#[allow(clippy::too_many_arguments)]
pub(super) fn log_apply_diag(
    log_path: &crate::owner_log::OwnerLog,
    trace: bool,
    tick: u64,
    reply: &WorldReplyV4,
    delivery: &'static str,
    command_kind: &str,
    stats: &super::super::world_diff::ApplyStats,
    member_attempts: &[tiler_core::world_report::MemberAttempt],
    view_attempts: &[LogicalViewWrite],
    command_result: Option<&CommandResult>,
    frame_attempts: &[tiler_core::world_report::FrameAttempt],
    state_attempts: &[tiler_core::world_report::StateAttempt],
    fresh_route: serde_json::Value,
    cursor_hit: Option<String>,
    ffc_enabled: bool,
    report: &tiler_core::world_report::WorldReportV4,
    receipt_views: &[(String, String)],
    receipt_proof_mono_ms: Option<u64>,
    witness: (Option<u64>, Option<String>),
    hover_changed: bool,
    receipt_changed: bool,
    recv_mono_ms: u64,
) -> bool {
    if !trace
        || !(should_log_apply(
            command_kind,
            stats,
            member_attempts,
            view_attempts,
            frame_attempts,
            state_attempts,
            reply,
        ) || hover_changed
            || receipt_changed
            || report
                .focus_feedback
                .iter()
                .any(|row| !row.arrival.is_empty()))
    {
        return false;
    }
    // Command-receipt stamp rides post-hoc so the stored proof snapshot (see
    // the call sites) and this emitted row share one value without
    // rethreading every `apply_diag_value` caller: both use the same
    // command-entry `recv_mono_ms` (sampled before the admission preamble),
    // never the post-preamble dispatch clock.
    let mut value = apply_diag_value(
        tick,
        reply,
        delivery,
        command_kind,
        stats,
        member_attempts,
        view_attempts,
        command_result,
        frame_attempts,
        state_attempts,
        fresh_route,
        cursor_hit,
        ffc_enabled,
        report,
        receipt_views,
        receipt_proof_mono_ms,
    );
    attach_warp_witness(&mut value, witness);
    value["recv_mono_ms"] = serde_json::json!(recv_mono_ms);
    super::super::trace::log_json_at(log_path, value);
    true
}
