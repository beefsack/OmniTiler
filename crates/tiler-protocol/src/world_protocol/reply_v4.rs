//! Whole-reply v4 decoding: reply-local desire/event decoders, the
//! decoded reply container, the strict reply envelope, and the host gate.

use crate::world_roster_wire;
use tiler_core::active_group::ActiveGroupMember;
use tiler_core::bounds::is_opaque_id;
use tiler_core::connection::HostCapabilities;
use tiler_core::contract::DragSide;
use tiler_core::directional::{NodeId, OutputId, WindowId, WorkspaceId};
use tiler_core::gesture::GestureSettled;
use tiler_core::ids::{MAX_CORRELATION_LEN, MAX_GENERATION_LEN};
use tiler_core::intent_data::MAX_INTENT_DATA_BYTES;
use tiler_core::policy::PriorGroupEdge;
use tiler_core::session::{DomainKey, DragHoverPrior};
use tiler_core::world_presentation::{
    GroupHideReason, PagerDetachedSlot, PagerScreen, PagerWindow, PagerWorkspace,
    PresentationUnderlay,
};
use tiler_core::world_report::{
    AfterShown, AfterShownMember, AfterShownScope, AuthorityScope, CommandRejectKind,
    DetachedDestination, DragPreviewV4, FloatOrigin, FocusRequest, FocusRequestCause, FocusTarget,
    HoldReason, IntentDesire, MAX_FOCUS_DEPARTING, MAX_FOCUS_MEMBERS, MAX_FOCUS_SELECTED,
    MAX_FOCUS_VIEWS, MAX_INTENT_DESIRED, MAX_NATIVE_PER_OUTPUT, MAX_REPLY_DIAGNOSTICS,
    MAX_REPLY_NATIVE_CREATIONS, MAX_REPLY_OPERATIONS, MAX_REPLY_OUTPUTS, MAX_REPLY_SCOPES,
    MAX_REPLY_SWITCH_EVENTS, MAX_REPLY_TRANSFERS, MAX_REPLY_WINDOWS, MAX_REPLY_WORKSPACES,
    MAX_STATE_TARGETS_PER_WINDOW, NativeCreationDesire, OperationEvent, OperationKind,
    OperationOutcome, OutputDesire, RowDiagnostic, RowDiagnosticKind, RowDiagnosticLane,
    ScopeAuthority, ScopeStatus, StateProperty, StateTarget, SwitchEvent, SwitchFocus,
    SwitchOutcome, TilingMode, TransferKind, TransferTargetV4, VisibilityTarget, WarpRequest,
    WindowDesire, WorkspaceDesire, WorldPresentationV4, WorldReplyV4,
};
use tiler_core::world_roster::SharedRosterPlan;

use super::error::{
    KIND_OVERSIZED, KIND_VERSION, MSG_OVERSIZED, MSG_VERSION, Result, WORLD_MAX_REPLY_BYTES,
    WorldProtocolError, malformed, reply_snapshot, unknown_value,
};
use super::presentation::{decode_border_presentation_v4, req_empty_or_id};
use super::request::WORLD_PROTOCOL_VERSION_V4;
use super::rows::decode_detached_ref;
use super::values::{
    as_object, check_keys, check_keys_with_optional, decode_authority_scope, is_correlation_text,
    is_generation_text, opt_id_or_null, opt_point_or_null, opt_rect_or_null, opt_u64_or_null,
    req_bool, req_bounded, req_id, req_id_ref, req_rect_value, req_str, req_u64_str,
};

// -- Staged whole-reply v4 decoder --
// Context-free strict decode of one v4 world reply plus the declared-host
// capability gate. Reuses the existing row decoders/helpers
// (`decode_authority_scope`, `decode_frame_witness`,
// `decode_border_presentation_v4`, `decode_pager_frame_v4`,
// `decode_render_target`, `check_keys`/`check_keys_with_optional`,
// `opt_u64_or_null`, `opt_point_or_null`) where their grammar matches the
// reply contract. Replies carry no held-row concept: any invalid row
// refuses the whole message. Envelope and section key order follows the
// contract table; typed fields carry only what the wire carries.

pub(crate) fn parse_hold_reason(text: &str) -> Option<HoldReason> {
    Some(match text {
        "unreadable" => HoldReason::Unreadable,
        "incomplete-inventory" => HoldReason::IncompleteInventory,
        "gesture-barrier" => HoldReason::GestureBarrier,
        "refused-target" => HoldReason::RefusedTarget,
        "ambiguous-creation" => HoldReason::AmbiguousCreation,
        "occupied-removal" => HoldReason::OccupiedRemoval,
        "constraint-clamp" => HoldReason::ConstraintClamp,
        "minimized" => HoldReason::Minimized,
        _ => return None,
    })
}

pub(crate) fn decode_authority_pair(
    map: &serde_json::Map<String, serde_json::Value>,
    auth_key: &str,
    reason_key: &str,
) -> Result<ScopeAuthority> {
    let auth = req_str(map, auth_key)?;
    let reason = req_str(map, reason_key)?;
    match auth {
        "controlled" | "untouched" => {
            if !reason.is_empty() {
                return Err(reply_snapshot("nonhold-reason"));
            }
            Ok(if auth == "controlled" {
                ScopeAuthority::Controlled
            } else {
                ScopeAuthority::Untouched
            })
        }
        "hold" => match parse_hold_reason(reason) {
            Some(hold) => Ok(ScopeAuthority::Hold(hold)),
            None => Err(unknown_value()),
        },
        _ => Err(unknown_value()),
    }
}

pub(crate) fn decode_hold_or_empty(
    map: &serde_json::Map<String, serde_json::Value>,
    key: &str,
) -> Result<Option<HoldReason>> {
    let text = req_str(map, key)?;
    if text.is_empty() {
        return Ok(None);
    }
    parse_hold_reason(text).map(Some).ok_or_else(unknown_value)
}

pub(crate) fn decode_tiling_mode(
    map: &serde_json::Map<String, serde_json::Value>,
    key: &str,
) -> Result<TilingMode> {
    match req_str(map, key)? {
        "tiled" => Ok(TilingMode::Tiled),
        "floating" => Ok(TilingMode::Floating),
        _ => Err(unknown_value()),
    }
}

pub(crate) fn decode_scope_status(value: &serde_json::Value) -> Result<ScopeStatus> {
    let map = as_object(value)?;
    check_keys(map, &["scope", "auth", "reason"])?;
    Ok(ScopeStatus {
        scope: decode_authority_scope(map.get("scope").ok_or_else(malformed)?)?,
        authority: decode_authority_pair(map, "auth", "reason")?,
    })
}

pub(crate) fn decode_workspace_desire(value: &serde_json::Value) -> Result<WorkspaceDesire> {
    let map = as_object(value)?;
    check_keys_with_optional(
        map,
        &[
            "id", "out", "bind", "scope", "order", "mode", "exist", "hold",
        ],
        &["trailing"],
    )?;
    if map
        .get("trailing")
        .is_some_and(|trailing| trailing != &serde_json::Value::Bool(true))
    {
        return Err(reply_snapshot("workspace-trailing-false"));
    }
    let order = map
        .get("order")
        .and_then(serde_json::Value::as_u64)
        .and_then(|order| usize::try_from(order).ok())
        .ok_or_else(malformed)?;
    Ok(WorkspaceDesire {
        id: req_id(map, "id")?,
        output: OutputId(req_id(map, "out")?),
        native_binding: {
            let bind = req_str(map, "bind")?;
            if bind.is_empty() {
                None
            } else if is_opaque_id(bind) {
                Some(bind.to_owned())
            } else {
                return Err(unknown_value());
            }
        },
        scope: decode_authority_scope(map.get("scope").ok_or_else(malformed)?)?,
        order,
        tiling_mode: decode_tiling_mode(map, "mode")?,
        existence: req_bool(map, "exist")?,
        hold: decode_hold_or_empty(map, "hold")?,
        trailing: map.contains_key("trailing"),
    })
}

pub(crate) fn decode_output_desire(value: &serde_json::Value) -> Result<OutputDesire> {
    let map = as_object(value)?;
    check_keys(map, &["out", "view", "mode", "hold"])?;
    let view = req_str(map, "view")?;
    Ok(OutputDesire {
        output: OutputId(req_id(map, "out")?),
        logical_view: if view.is_empty() {
            None
        } else if is_opaque_id(view) {
            Some(view.to_owned())
        } else {
            return Err(unknown_value());
        },
        tiling_mode: decode_tiling_mode(map, "mode")?,
        hold: decode_hold_or_empty(map, "hold")?,
    })
}

pub(crate) fn decode_visibility_target(value: &serde_json::Value) -> Result<VisibilityTarget> {
    let map = as_object(value)?;
    check_keys(map, &["shown", "rev", "fallback"])?;
    let shown = req_bool(map, "shown")?;
    let fallback = req_bool(map, "fallback")?;
    if shown && fallback {
        return Err(reply_snapshot("visibility-show-fallback"));
    }
    Ok(VisibilityTarget {
        shown,
        revision: req_u64_str(map, "rev")?,
        fallback,
    })
}

pub(crate) fn decode_state_target(value: &serde_json::Value) -> Result<StateTarget> {
    let map = as_object(value)?;
    check_keys_with_optional(
        map,
        &["property", "value", "auth", "reason", "cmdSeq"],
        &["automaticClear"],
    )?;
    let property = match req_str(map, "property")? {
        "fullscreen" => StateProperty::Fullscreen,
        "maximized" => StateProperty::Maximized,
        "sticky" => StateProperty::Sticky,
        "above" => StateProperty::Above,
        _ => return Err(unknown_value()),
    };
    let target_value = req_bool(map, "value")?;
    let automatic_clear = match map.get("automaticClear") {
        None => false,
        Some(raw) => {
            let flag = raw.as_bool().ok_or_else(malformed)?;
            if !flag || property != StateProperty::Maximized || target_value {
                return Err(unknown_value());
            }
            true
        }
    };
    Ok(StateTarget {
        property,
        value: target_value,
        authority: decode_authority_pair(map, "auth", "reason")?,
        command_seq: opt_u64_or_null(map, "cmdSeq")?,
        automatic_clear,
    })
}

pub(crate) fn decode_window_desire(value: &serde_json::Value) -> Result<WindowDesire> {
    let map = as_object(value)?;
    check_keys(
        map,
        &[
            "win",
            "out",
            "ws",
            "alloc",
            "frame",
            "frame_auth",
            "frame_hold",
            "member_auth",
            "member_hold",
            "frame_op",
            "floating",
            "float_origin",
            "cmdSeq",
            "visibility",
            "visibility_auth",
            "visibility_hold",
            "state",
        ],
    )?;
    let frame_operation = {
        let text = req_str(map, "frame_op")?;
        if text.is_empty() {
            None
        } else if is_opaque_id(text) {
            Some(text.to_owned())
        } else {
            return Err(unknown_value());
        }
    };
    let float_origin = match req_str(map, "float_origin")? {
        "" => None,
        "capacity" => Some(FloatOrigin::Capacity),
        _ => return Err(unknown_value()),
    };
    let visibility = match map.get("visibility") {
        None => return Err(malformed()),
        Some(serde_json::Value::Null) => None,
        Some(value) => Some(decode_visibility_target(value)?),
    };
    let state_value = map.get("state").ok_or_else(malformed)?;
    let state_items = state_value.as_array().ok_or_else(malformed)?;
    if state_items.len() > MAX_STATE_TARGETS_PER_WINDOW {
        return Err(reply_snapshot("state-target-count"));
    }
    let mut state = Vec::with_capacity(state_items.len());
    let mut seen = std::collections::BTreeSet::new();
    for item in state_items {
        let target = decode_state_target(item)?;
        if !seen.insert(target.property) {
            return Err(reply_snapshot("state-target-count"));
        }
        state.push(target);
    }
    Ok(WindowDesire {
        lifetime: WindowId(req_id(map, "win")?),
        output: OutputId(req_id(map, "out")?),
        workspace: req_id(map, "ws")?,
        allocation: opt_rect_or_null(map, "alloc")?,
        effective_frame: opt_rect_or_null(map, "frame")?,
        frame_authority: decode_authority_pair(map, "frame_auth", "frame_hold")?,
        membership_authority: decode_authority_pair(map, "member_auth", "member_hold")?,
        floating: req_bool(map, "floating")?,
        float_origin,
        frame_operation,
        command_seq: opt_u64_or_null(map, "cmdSeq")?,
        visibility,
        visibility_authority: decode_authority_pair(map, "visibility_auth", "visibility_hold")?,
        state,
    })
}

pub(crate) fn decode_transfer_v4<'a>(
    value: &'a serde_json::Value,
    seen: &mut tiler_core::world_reply_validation::TransferIdentities<'a>,
) -> Result<TransferTargetV4> {
    let map = as_object(value)?;
    check_keys(
        map,
        &[
            "op",
            "kind",
            "win",
            "out",
            "ws",
            "follow",
            "held",
            "cmdSeq",
            "parent",
            "detachedDestination",
        ],
    )?;
    let kind = match req_str(map, "kind")? {
        "window" => {
            let win = req_str(map, "win")?;
            if !is_opaque_id(win) {
                return Err(unknown_value());
            }
            TransferKind::Window(WindowId(win.to_owned()))
        }
        "view" => {
            if !req_str(map, "win")?.is_empty() {
                return Err(unknown_value());
            }
            TransferKind::View
        }
        "migration" => {
            if !req_str(map, "win")?.is_empty() {
                return Err(unknown_value());
            }
            TransferKind::Migration
        }
        _ => return Err(unknown_value()),
    };
    let out = req_id_ref(map, "out")?;
    let follow = req_bool(map, "follow")?;
    let command_seq = opt_u64_or_null(map, "cmdSeq")?;
    let parent = opt_id_or_null(map, "parent")?;
    let detached_destination = match map.get("detachedDestination") {
        None => return Err(malformed()),
        Some(serde_json::Value::Null) => None,
        Some(value) => {
            let row = as_object(value)?;
            check_keys(row, &["surface", "member"])?;
            let surface = decode_detached_ref(row.get("surface").ok_or_else(malformed)?)?;
            let member = WindowId(req_id(row, "member")?);
            Some(DetachedDestination { surface, member })
        }
    };
    // Grant provenance is part of the wire shape the adapter validates: only
    // a standalone explicit selection view flight may carry a detached
    // destination, and its surface is joined to the grant output. Anything
    // else is a malformed grant with no actuation.
    if let Some(destination) = detached_destination.as_ref()
        && !(kind == TransferKind::View
            && !follow
            && parent.is_none()
            && command_seq.is_some()
            && destination.surface.output.0 == out)
    {
        return Err(reply_snapshot("detached-destination-invalid"));
    }
    let operation_id = req_id_ref(map, "op")?;
    let target_workspace = req_id(map, "ws")?;
    let held = req_bool(map, "held")?;
    let view_output = (kind == TransferKind::View).then_some(out);
    if !seen.insert(operation_id, view_output) {
        return Err(reply_snapshot("duplicate-transfer"));
    }
    Ok(TransferTargetV4 {
        operation_id: operation_id.to_owned(),
        kind,
        target_output: OutputId(out.to_owned()),
        target_workspace,
        follow,
        held,
        command_seq,
        parent,
        detached_destination,
    })
}

pub(crate) fn decode_after_shown_scope(value: &serde_json::Value) -> Result<AfterShownScope> {
    let map = as_object(value)?;
    check_keys(map, &["out", "ws"])?;
    Ok(AfterShownScope {
        out: OutputId(req_id(map, "out")?),
        ws: req_id(map, "ws")?,
    })
}

pub(crate) fn decode_after_shown(value: &serde_json::Value) -> Result<Option<AfterShown>> {
    match value {
        serde_json::Value::Null => Ok(None),
        serde_json::Value::Object(map) => {
            check_keys(
                map,
                &["op", "obs", "members", "views", "selected", "departing"],
            )?;
            let op = req_id(map, "op")?;
            let obs = req_u64_str(map, "obs")?;
            let members_value = map.get("members").ok_or_else(malformed)?;
            let member_items = members_value.as_array().ok_or_else(malformed)?;
            if member_items.len() > MAX_FOCUS_MEMBERS {
                return Err(reply_snapshot("focus-members-over-cap"));
            }
            let mut members = Vec::with_capacity(member_items.len());
            let mut seen_members = std::collections::BTreeSet::new();
            for item in member_items {
                let row = as_object(item)?;
                check_keys(row, &["win", "out", "ws", "frame"])?;
                let win = req_id(row, "win")?;
                if !seen_members.insert(win.clone()) {
                    return Err(reply_snapshot("focus-duplicate-member"));
                }
                members.push(AfterShownMember {
                    win: WindowId(win),
                    out: OutputId(req_id(row, "out")?),
                    ws: req_id(row, "ws")?,
                    frame: opt_rect_or_null(row, "frame")?,
                });
            }
            let mut views = Vec::new();
            let mut seen_view_outs = std::collections::BTreeSet::new();
            let mut seen_views = std::collections::BTreeSet::new();
            for item in map
                .get("views")
                .ok_or_else(malformed)?
                .as_array()
                .ok_or_else(malformed)?
            {
                if views.len() >= MAX_FOCUS_VIEWS {
                    return Err(reply_snapshot("focus-views-over-cap"));
                }
                let scope = decode_after_shown_scope(item)?;
                if !seen_view_outs.insert(scope.out.0.clone()) {
                    return Err(reply_snapshot("focus-duplicate-view-output"));
                }
                seen_views.insert((scope.out.0.clone(), scope.ws.clone()));
                views.push(scope);
            }
            let mut selected = Vec::new();
            let mut seen_selected = std::collections::BTreeSet::new();
            for item in map
                .get("selected")
                .ok_or_else(malformed)?
                .as_array()
                .ok_or_else(malformed)?
            {
                if selected.len() >= MAX_FOCUS_SELECTED {
                    return Err(reply_snapshot("focus-selected-over-cap"));
                }
                let scope = decode_after_shown_scope(item)?;
                if !seen_selected.insert((scope.out.0.clone(), scope.ws.clone())) {
                    return Err(reply_snapshot("focus-duplicate-scope"));
                }
                selected.push(scope);
            }
            let mut departing = Vec::new();
            let mut seen_departing = std::collections::BTreeSet::new();
            for item in map
                .get("departing")
                .ok_or_else(malformed)?
                .as_array()
                .ok_or_else(malformed)?
            {
                if departing.len() >= MAX_FOCUS_DEPARTING {
                    return Err(reply_snapshot("focus-departing-over-cap"));
                }
                let scope = decode_after_shown_scope(item)?;
                if !seen_departing.insert((scope.out.0.clone(), scope.ws.clone())) {
                    return Err(reply_snapshot("focus-duplicate-scope"));
                }
                departing.push(scope);
            }
            // Every view target must occur in `selected`.
            for view in &views {
                if !seen_selected.contains(&(view.out.0.clone(), view.ws.clone())) {
                    return Err(reply_snapshot("focus-view-not-selected"));
                }
            }
            Ok(Some(AfterShown {
                op,
                obs,
                members,
                views,
                selected,
                departing,
            }))
        }
        _ => Err(malformed()),
    }
}

pub(crate) fn decode_focus_request(value: &serde_json::Value) -> Result<Option<FocusRequest>> {
    match value {
        serde_json::Value::Null => Ok(None),
        serde_json::Value::Object(map) => {
            // Flat kind arm: `window` requires `target`, `clear` omits it.
            // A window row without a target is malformed here, never a
            // clear; a clear row carrying `target` refuses on exact keys.
            let target = match req_str(map, "kind")? {
                "window" => {
                    check_keys(
                        map,
                        &[
                            "id",
                            "kind",
                            "target",
                            "rev",
                            "cause",
                            "out",
                            "ws",
                            "cmdSeq",
                            "afterShown",
                        ],
                    )?;
                    FocusTarget::Window(WindowId(req_id(map, "target")?))
                }
                "clear" => {
                    check_keys(
                        map,
                        &[
                            "id",
                            "kind",
                            "rev",
                            "cause",
                            "out",
                            "ws",
                            "cmdSeq",
                            "afterShown",
                        ],
                    )?;
                    FocusTarget::Clear
                }
                _ => return Err(unknown_value()),
            };
            let cause =
                FocusRequestCause::parse(req_str(map, "cause")?).ok_or_else(unknown_value)?;
            let explicit = cause == FocusRequestCause::ExplicitCommand;
            let cmd_seq = opt_u64_or_null(map, "cmdSeq")?;
            if explicit != cmd_seq.is_some() {
                return Err(reply_snapshot("focus-request-cmdseq-mismatch"));
            }
            let after_shown = decode_after_shown(map.get("afterShown").ok_or_else(malformed)?)?;
            if after_shown.is_some() && !explicit {
                return Err(reply_snapshot("focus-request-aftershown-non-explicit"));
            }
            Ok(Some(FocusRequest {
                id: req_id(map, "id")?,
                target,
                issued_revision: req_u64_str(map, "rev")?,
                cause,
                output: OutputId(req_id(map, "out")?),
                workspace: req_id(map, "ws")?,
                cmd_seq,
                after_shown,
            }))
        }
        _ => Err(malformed()),
    }
}

/// One retained cursor-warp request (`null` carries none): bounded opaque
/// id/target/output/workspace, quoted focus-decision revision, a required
/// carried point, and a nullable quoted pointer-activity baseline. Never a
/// second shape and never a point-only compatibility lane.
pub(crate) fn decode_warp_request(value: &serde_json::Value) -> Result<Option<WarpRequest>> {
    match value {
        serde_json::Value::Null => Ok(None),
        serde_json::Value::Object(map) => {
            check_keys(
                map,
                &[
                    "id",
                    "target",
                    "rev",
                    "out",
                    "ws",
                    "point",
                    "pointerBaseline",
                ],
            )?;
            Ok(Some(WarpRequest {
                id: req_id(map, "id")?,
                target: WindowId(req_id(map, "target")?),
                revision: req_u64_str(map, "rev")?,
                output: OutputId(req_id(map, "out")?),
                workspace: WorkspaceId(req_id(map, "ws")?),
                point: opt_point_or_null(map, "point")?.ok_or_else(unknown_value)?,
                pointer_baseline: opt_u64_or_null(map, "pointerBaseline")?,
            }))
        }
        _ => Err(malformed()),
    }
}

pub(crate) fn decode_domain_key(
    map: &serde_json::Map<String, serde_json::Value>,
    out_key: &str,
    ws_key: &str,
) -> Result<DomainKey> {
    Ok(DomainKey {
        output: OutputId(req_id(map, out_key)?),
        workspace: WorkspaceId(req_id(map, ws_key)?),
    })
}

pub(crate) fn decode_drag_prior(value: &serde_json::Value) -> Result<PriorGroupEdge> {
    let map = as_object(value)?;
    check_keys(map, &["group", "edge"])?;
    let edge = match req_str(map, "edge")? {
        "left" => DragSide::Left,
        "right" => DragSide::Right,
        "top" => DragSide::Top,
        "bottom" => DragSide::Bottom,
        "center" => DragSide::Center,
        _ => return Err(unknown_value()),
    };
    Ok(PriorGroupEdge {
        group: NodeId(req_id(map, "group")?),
        edge,
    })
}

pub(crate) fn decode_drag_hover(value: &serde_json::Value) -> Result<DragHoverPrior> {
    let map = as_object(value)?;
    check_keys(
        map,
        &[
            "domainOut",
            "domainWs",
            "leaf",
            "win",
            "rev",
            "prior",
            "priorOut",
            "priorWs",
        ],
    )?;
    Ok(DragHoverPrior {
        domain: decode_domain_key(map, "domainOut", "domainWs")?,
        source_leaf: NodeId(req_id(map, "leaf")?),
        source_window: WindowId(req_id(map, "win")?),
        revision: req_u64_str(map, "rev")?,
        prior: match map.get("prior") {
            None => return Err(malformed()),
            Some(serde_json::Value::Null) => None,
            Some(value) => Some(decode_drag_prior(value)?),
        },
        prior_domain: decode_domain_key(map, "priorOut", "priorWs")?,
    })
}

pub(crate) fn decode_drag_preview(value: &serde_json::Value) -> Result<Option<DragPreviewV4>> {
    if value.is_null() {
        return Ok(None);
    }
    let map = as_object(value)?;
    check_keys(
        map,
        &[
            "id",
            "rev",
            "domainOut",
            "domainWs",
            "sourceOut",
            "sourceWs",
            "rect",
            "hover",
            "win",
        ],
    )?;
    Ok(Some(DragPreviewV4 {
        id: req_u64_str(map, "id")?,
        rect: req_rect_value(map.get("rect").ok_or_else(malformed)?)?,
        hover: match map.get("hover") {
            None => return Err(malformed()),
            Some(serde_json::Value::Null) => None,
            Some(value) => Some(decode_drag_hover(value)?),
        },
        domain: decode_domain_key(map, "domainOut", "domainWs")?,
        source: decode_domain_key(map, "sourceOut", "sourceWs")?,
        target: WindowId(req_id(map, "win")?),
        revision: req_u64_str(map, "rev")?,
    }))
}

pub(crate) fn decode_gesture_settled(value: &serde_json::Value) -> Result<Option<GestureSettled>> {
    if value.is_null() {
        return Ok(None);
    }
    let map = as_object(value)?;
    check_keys(map, &["id", "committed"])?;
    Ok(Some(GestureSettled {
        id: req_u64_str(map, "id")?,
        committed: req_bool(map, "committed")?,
    }))
}

pub(crate) fn decode_operation_outcome(text: &str) -> Result<OperationOutcome> {
    match text {
        "continued-tiled" => Ok(OperationOutcome::ClearContinuedTiled),
        "continued-float" => Ok(OperationOutcome::ClearContinuedFloat),
        "refused-proven" => Ok(OperationOutcome::ClearRefusedProven),
        "abandoned-external-clear" => Ok(OperationOutcome::ClearAbandonedExternalClear),
        "abandoned-focus-changed" => Ok(OperationOutcome::ClearAbandonedFocusChanged),
        "abandoned-view-changed" => Ok(OperationOutcome::ClearAbandonedViewChanged),
        "abandoned-homing-changed" => Ok(OperationOutcome::ClearAbandonedHomingChanged),
        "abandoned-closed" => Ok(OperationOutcome::ClearAbandonedClosed),
        "abandoned-fullscreen" => Ok(OperationOutcome::ClearAbandonedFullscreen),
        "superseded" => Ok(OperationOutcome::ClearSuperseded),
        "continuation-refused" => Ok(OperationOutcome::ClearContinuationRefused),
        "float-frame-proven" => Ok(OperationOutcome::FloatFrameProven),
        "float-refused-proven" => Ok(OperationOutcome::FloatRefusedProven),
        "float-abandoned" => Ok(OperationOutcome::FloatAbandoned),
        _ => Err(unknown_value()),
    }
}

pub(crate) fn decode_operation_cause(text: &str) -> Result<Option<String>> {
    if text.is_empty() {
        return Ok(None);
    }
    if CommandRejectKind::parse(text).is_some() {
        return Ok(Some(text.to_owned()));
    }
    match text {
        "baseline-non-subject"
        | "closed"
        | "constraints"
        | "early-verdict"
        | "external"
        | "fixed"
        | "floating"
        | "homing-loss"
        | "invalid-direction"
        | "invalid-geometry"
        | "non-subject-focus"
        | "refused-with-unmaximized"
        | "sticky"
        | "tiling-changed"
        | "topology-unreadable"
        | "unknown-output"
        | "unknown-window" => Ok(Some(text.to_owned())),
        _ => Err(unknown_value()),
    }
}

pub(crate) fn decode_operation_event(value: &serde_json::Value) -> Result<OperationEvent> {
    let map = as_object(value)?;
    check_keys(map, &["win", "kind", "op", "outcome", "cause"])?;
    let kind = match req_str(map, "kind")? {
        "clear" => OperationKind::Clear,
        "float" => OperationKind::Float,
        _ => return Err(unknown_value()),
    };
    let outcome = decode_operation_outcome(req_str(map, "outcome")?)?;
    if outcome.kind() != kind {
        return Err(unknown_value());
    }
    Ok(OperationEvent {
        window: WindowId(req_id(map, "win")?),
        kind,
        operation_id: req_id(map, "op")?,
        outcome,
        cause: decode_operation_cause(req_str(map, "cause")?)?,
    })
}

pub(crate) fn decode_native_creation(value: &serde_json::Value) -> Result<NativeCreationDesire> {
    let map = as_object(value)?;
    check_keys(map, &["op", "ws", "out"])?;
    Ok(NativeCreationDesire {
        operation_id: req_id(map, "op")?,
        logical_workspace: req_id(map, "ws")?,
        target_output: OutputId(req_id(map, "out")?),
    })
}

pub(crate) fn decode_intent_desire(value: &serde_json::Value) -> Result<IntentDesire> {
    let map = as_object(value)?;
    check_keys(map, &["win", "data"])?;
    let data = match map.get("data") {
        None => return Err(malformed()),
        Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::String(text)) => {
            if text.len() > MAX_INTENT_DATA_BYTES {
                return Err(reply_snapshot("intent-data-invalid"));
            }
            Some(
                tiler_core::intent_data::decode_intent_data(text)
                    .map_err(|_| reply_snapshot("intent-data-invalid"))?,
            )
        }
        Some(_) => return Err(malformed()),
    };
    Ok(IntentDesire {
        win: WindowId(req_id(map, "win")?),
        data,
    })
}

pub(crate) fn decode_switch_event(value: &serde_json::Value) -> Result<SwitchEvent> {
    let map = as_object(value)?;
    check_keys(
        map,
        &["out", "op", "outcome", "failed", "focus", "fallback"],
    )?;
    let output = OutputId(req_id(map, "out")?);
    let outcome = match req_str(map, "outcome")? {
        "complete" => SwitchOutcome::Complete,
        "completed-with-failures" => SwitchOutcome::CompletedWithFailures,
        _ => return Err(unknown_value()),
    };
    let failed_value = map.get("failed").ok_or_else(malformed)?;
    let failed_items = failed_value.as_array().ok_or_else(malformed)?;
    if failed_items.len() > MAX_REPLY_WINDOWS {
        return Err(reply_snapshot("section-over-cap"));
    }
    let mut failed = Vec::with_capacity(failed_items.len());
    for item in failed_items {
        let id = item.as_str().ok_or_else(malformed)?;
        if !is_opaque_id(id) {
            return Err(unknown_value());
        }
        failed.push(WindowId(id.to_owned()));
    }
    let focus = match req_str(map, "focus")? {
        "proven" => SwitchFocus::Proven,
        "refused" => SwitchFocus::Refused,
        "unproven" => SwitchFocus::Unproven,
        _ => return Err(unknown_value()),
    };
    Ok(SwitchEvent {
        output,
        operation_id: req_id(map, "op")?,
        outcome,
        failed,
        focus,
        fallback: req_bool(map, "fallback")?,
    })
}

pub(crate) fn decode_row_diagnostic(value: &serde_json::Value) -> Result<RowDiagnostic> {
    let map = as_object(value)?;
    check_keys(map, &["scope", "row", "id", "kind"])?;
    let row = match req_str(map, "row")? {
        "screen" => RowDiagnosticLane::Screen,
        "window" => RowDiagnosticLane::Window,
        "native" => RowDiagnosticLane::Native,
        "attempt" => RowDiagnosticLane::Attempt,
        "presentation" => RowDiagnosticLane::Presentation,
        _ => return Err(unknown_value()),
    };
    let id = match map.get("id") {
        None => return Err(malformed()),
        Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::String(text)) => {
            if !is_opaque_id(text) {
                return Err(unknown_value());
            }
            Some(text.clone())
        }
        Some(_) => return Err(malformed()),
    };
    let kind = match req_str(map, "kind")? {
        "unreadable" => RowDiagnosticKind::Unreadable,
        "invalid-fact" => RowDiagnosticKind::InvalidFact,
        "conflicting-fact" => RowDiagnosticKind::ConflictingFact,
        _ => return Err(unknown_value()),
    };
    Ok(RowDiagnostic {
        scope: decode_authority_scope(map.get("scope").ok_or_else(malformed)?)?,
        row,
        id,
        kind,
    })
}

pub(crate) fn decode_group_hide_reason(text: &str) -> Result<GroupHideReason> {
    match text {
        "disabled" => Ok(GroupHideReason::Disabled),
        "minimized" => Ok(GroupHideReason::Minimized),
        "maximized" => Ok(GroupHideReason::Maximized),
        "fullscreen" => Ok(GroupHideReason::Fullscreen),
        "floating" => Ok(GroupHideReason::Floating),
        "pending" => Ok(GroupHideReason::Pending),
        "diverged" => Ok(GroupHideReason::Diverged),
        "root-leaf" => Ok(GroupHideReason::RootLeaf),
        "focus-changed" => Ok(GroupHideReason::FocusChanged),
        "no-group" => Ok(GroupHideReason::NoGroup),
        "idle" => Ok(GroupHideReason::Idle),
        "suspended" => Ok(GroupHideReason::Suspended),
        "unrepresentable" => Ok(GroupHideReason::Unrepresentable),
        _ => Err(unknown_value()),
    }
}

pub(crate) fn decode_underlay_member(value: &serde_json::Value) -> Result<ActiveGroupMember> {
    let map = as_object(value)?;
    check_keys(map, &["leaf", "win", "rect"])?;
    Ok(ActiveGroupMember {
        leaf: NodeId(req_id(map, "leaf")?),
        window: WindowId(req_id(map, "win")?),
        rect: req_rect_value(map.get("rect").ok_or_else(malformed)?)?,
    })
}

pub(crate) fn decode_presentation_underlay(
    value: &serde_json::Value,
) -> Result<PresentationUnderlay> {
    let map = as_object(value)?;
    match req_str(map, "status")? {
        "found" => {
            check_keys(
                map,
                &[
                    "status", "reason", "baseRev", "homeOut", "homeWs", "group", "leaf", "win",
                    "union", "outer", "members",
                ],
            )?;
            if !req_str(map, "reason")?.is_empty() {
                return Err(unknown_value());
            }
            let members_value = map.get("members").ok_or_else(malformed)?;
            let member_items = members_value.as_array().ok_or_else(malformed)?;
            if member_items.len() > MAX_REPLY_WINDOWS {
                return Err(reply_snapshot("section-over-cap"));
            }
            let mut members = Vec::with_capacity(member_items.len());
            for item in member_items {
                members.push(decode_underlay_member(item)?);
            }
            Ok(PresentationUnderlay::Found(
                tiler_core::world_presentation::PresentationUnderlayFound {
                    base_revision: req_u64_str(map, "baseRev")?,
                    home: decode_domain_key(map, "homeOut", "homeWs")?,
                    group: NodeId(req_id(map, "group")?),
                    focused_leaf: NodeId(req_id(map, "leaf")?),
                    focused_window: WindowId(req_id(map, "win")?),
                    members,
                    union_rect: req_rect_value(map.get("union").ok_or_else(malformed)?)?,
                    outer_rect: req_rect_value(map.get("outer").ok_or_else(malformed)?)?,
                },
            ))
        }
        "hidden" => {
            check_keys(map, &["status", "reason", "baseRev"])?;
            let base_revision = match map.get("baseRev") {
                None => return Err(malformed()),
                Some(serde_json::Value::Null) => None,
                Some(_) => Some(req_u64_str(map, "baseRev")?),
            };
            Ok(PresentationUnderlay::Hidden {
                base_revision,
                reason: decode_group_hide_reason(req_str(map, "reason")?)?,
            })
        }
        _ => Err(unknown_value()),
    }
}

pub(crate) fn decode_pager_window(value: &serde_json::Value) -> Result<PagerWindow> {
    let map = as_object(value)?;
    check_keys(map, &["win", "frame"])?;
    Ok(PagerWindow {
        window: WindowId(req_id(map, "win")?),
        frame: req_rect_value(map.get("frame").ok_or_else(malformed)?)?,
    })
}

pub(crate) fn decode_pager_workspace(value: &serde_json::Value) -> Result<PagerWorkspace> {
    let map = as_object(value)?;
    check_keys_with_optional(
        map,
        &[
            "id",
            "ordinal",
            "label",
            "current",
            "occupied",
            "containsFocused",
            "windows",
        ],
        &["trailing"],
    )?;
    if map
        .get("trailing")
        .is_some_and(|trailing| trailing != &serde_json::Value::Bool(true))
    {
        return Err(reply_snapshot("pager-trailing-false"));
    }
    let ordinal = map
        .get("ordinal")
        .and_then(serde_json::Value::as_u64)
        .and_then(|ordinal| u32::try_from(ordinal).ok())
        .ok_or_else(malformed)?;
    let windows_value = map.get("windows").ok_or_else(malformed)?;
    let window_items = windows_value.as_array().ok_or_else(malformed)?;
    if window_items.len() > MAX_REPLY_WINDOWS {
        return Err(reply_snapshot("section-over-cap"));
    }
    let mut windows = Vec::with_capacity(window_items.len());
    for item in window_items {
        windows.push(decode_pager_window(item)?);
    }
    Ok(PagerWorkspace {
        id: req_id(map, "id")?,
        ordinal,
        label: req_str(map, "label")?.to_owned(),
        current: req_bool(map, "current")?,
        occupied: req_bool(map, "occupied")?,
        contains_focused: req_bool(map, "containsFocused")?,
        trailing: map.contains_key("trailing"),
        windows,
    })
}

pub(crate) fn decode_pager_detached_slot(value: &serde_json::Value) -> Result<PagerDetachedSlot> {
    let map = as_object(value)?;
    check_keys(map, &["surface", "current"])?;
    Ok(PagerDetachedSlot {
        surface: decode_detached_ref(map.get("surface").ok_or_else(malformed)?)?,
        current: req_bool(map, "current")?,
    })
}

pub(crate) fn decode_pager_screen(value: &serde_json::Value) -> Result<PagerScreen> {
    let map = as_object(value)?;
    check_keys_with_optional(map, &["out", "workspaces"], &["detached"])?;
    let output = req_id(map, "out")?;
    let workspaces_value = map.get("workspaces").ok_or_else(malformed)?;
    let workspace_items = workspaces_value.as_array().ok_or_else(malformed)?;
    if workspace_items.len() > MAX_REPLY_WORKSPACES {
        return Err(reply_snapshot("section-over-cap"));
    }
    let mut workspaces = Vec::with_capacity(workspace_items.len());
    for item in workspace_items {
        workspaces.push(decode_pager_workspace(item)?);
    }
    // Detached slots ride only when non-empty: the key is omitted for the
    // common empty screen, and a present empty/null/wrong-output/duplicate
    // or multi-current lane refuses instead of normalizing away.
    let detached = match map.get("detached") {
        None => Vec::new(),
        Some(value) => {
            let items = value.as_array().ok_or_else(malformed)?;
            if items.is_empty() {
                return Err(reply_snapshot("pager-detached-empty"));
            }
            if items.len() > MAX_NATIVE_PER_OUTPUT {
                return Err(reply_snapshot("section-over-cap"));
            }
            let mut detached = Vec::with_capacity(items.len());
            let mut seen = std::collections::BTreeSet::new();
            let mut current_seen = false;
            for item in items {
                let slot = decode_pager_detached_slot(item)?;
                if slot.surface.output.0 != output {
                    return Err(reply_snapshot("pager-detached-wrong-output"));
                }
                if !seen.insert(slot.surface.clone()) {
                    return Err(reply_snapshot("pager-detached-duplicate"));
                }
                if slot.current {
                    if current_seen {
                        return Err(reply_snapshot("pager-detached-multiple-current"));
                    }
                    current_seen = true;
                }
                detached.push(slot);
            }
            detached
        }
    };
    Ok(PagerScreen {
        output,
        workspaces,
        detached,
    })
}

pub(crate) fn decode_reply_presentation_v4(
    value: &serde_json::Value,
) -> Result<WorldPresentationV4> {
    let map = as_object(value)?;
    check_keys_with_optional(
        map,
        &["foreground", "rev", "border", "underlay", "pager"],
        &["suspendedOutput"],
    )?;
    let foreground = req_empty_or_id(map, "foreground")?;
    let suspended_output = match map.get("suspendedOutput") {
        None => None,
        Some(serde_json::Value::String(text)) => {
            if !is_opaque_id(text) {
                return Err(unknown_value());
            }
            Some(OutputId(text.clone()))
        }
        Some(_) => return Err(malformed()),
    };
    let pager_value = map.get("pager").ok_or_else(malformed)?;
    let pager_items = pager_value.as_array().ok_or_else(malformed)?;
    if pager_items.len() > MAX_REPLY_OUTPUTS {
        return Err(reply_snapshot("section-over-cap"));
    }
    let mut pager = Vec::with_capacity(pager_items.len());
    for item in pager_items {
        pager.push(decode_pager_screen(item)?);
    }
    Ok(WorldPresentationV4 {
        foreground,
        rev: req_u64_str(map, "rev")?,
        suspended_output,
        border: decode_border_presentation_v4(map.get("border").ok_or_else(malformed)?)?,
        underlay: decode_presentation_underlay(map.get("underlay").ok_or_else(malformed)?)?,
        pager,
    })
}

/// Decoded v4 reply plus its optional shared-roster plan metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedReplyV4 {
    pub reply: WorldReplyV4,
    pub roster_plan: Option<SharedRosterPlan>,
}

/// Strict shape decode of one staged v4 whole-reply object. Enforces the
/// byte budget first, then exact envelope keys, quoted counters, closed
/// enum/union vocabularies, per-section caps, identity uniqueness, and the
/// row coupling rules. Never logs or echoes payload bytes.
pub fn decode_reply_v4(json: &str) -> std::result::Result<DecodedReplyV4, WorldProtocolError> {
    if json.len() > WORLD_MAX_REPLY_BYTES {
        return Err(WorldProtocolError {
            kind: KIND_OVERSIZED,
            message: MSG_OVERSIZED,
        });
    }
    let value: serde_json::Value =
        crate::connection_protocol::parse_strict_json(json).map_err(|e| {
            if e.0 == "oversized" {
                WorldProtocolError {
                    kind: KIND_OVERSIZED,
                    message: MSG_OVERSIZED,
                }
            } else {
                malformed()
            }
        })?;
    let map = as_object(&value)?;
    check_keys_with_optional(
        map,
        &[
            "v",
            "adapter",
            "gen",
            "req",
            "obs",
            "rev",
            "ready",
            "consumed",
            "scopes",
            "workspaces",
            "outputs",
            "windows",
            "transfers",
            "focusRequest",
            "dragPreview",
            "gestureSettled",
            "operationSettled",
            "nativeCreations",
            "warpRequest",
            "presentation",
            "intentDesired",
            "switchSettled",
            "diagnostics",
        ],
        &["rosterPlan"],
    )?;
    let version = map
        .get("v")
        .and_then(serde_json::Value::as_u64)
        .ok_or_else(malformed)?;
    if version != u64::from(WORLD_PROTOCOL_VERSION_V4) {
        return Err(WorldProtocolError {
            kind: KIND_VERSION,
            message: MSG_VERSION,
        });
    }
    let scopes_value = map.get("scopes").ok_or_else(malformed)?;
    let scope_items = scopes_value.as_array().ok_or_else(malformed)?;
    if scope_items.len() > MAX_REPLY_SCOPES {
        return Err(reply_snapshot("section-over-cap"));
    }
    let mut scopes = Vec::with_capacity(scope_items.len());
    let mut seen_scopes = std::collections::BTreeSet::new();
    for item in scope_items {
        let status = decode_scope_status(item)?;
        let key = match &status.scope {
            AuthorityScope::Output(out) => format!("out:{}", out.0),
            AuthorityScope::Workspace { output, workspace } => {
                format!("ws:{}:{}", output.0, workspace.0)
            }
        };
        if !seen_scopes.insert(key) {
            return Err(reply_snapshot("duplicate-scope"));
        }
        scopes.push(status);
    }
    let workspaces_value = map.get("workspaces").ok_or_else(malformed)?;
    let workspace_items = workspaces_value.as_array().ok_or_else(malformed)?;
    if workspace_items.len() > MAX_REPLY_WORKSPACES {
        return Err(reply_snapshot("section-over-cap"));
    }
    let mut workspaces = Vec::with_capacity(workspace_items.len());
    let mut seen_workspaces = std::collections::BTreeSet::new();
    for item in workspace_items {
        let workspace = decode_workspace_desire(item)?;
        if !seen_workspaces.insert((workspace.output.0.clone(), workspace.id.clone())) {
            return Err(reply_snapshot("duplicate-workspace"));
        }
        workspaces.push(workspace);
    }
    let outputs_value = map.get("outputs").ok_or_else(malformed)?;
    let output_items = outputs_value.as_array().ok_or_else(malformed)?;
    if output_items.len() > MAX_REPLY_OUTPUTS {
        return Err(reply_snapshot("section-over-cap"));
    }
    let mut outputs = Vec::with_capacity(output_items.len());
    let mut seen_outputs = std::collections::BTreeSet::new();
    for item in output_items {
        let output = decode_output_desire(item)?;
        if !seen_outputs.insert(output.output.0.clone()) {
            return Err(reply_snapshot("duplicate-output"));
        }
        outputs.push(output);
    }
    let windows_value = map.get("windows").ok_or_else(malformed)?;
    let window_items = windows_value.as_array().ok_or_else(malformed)?;
    if window_items.len() > MAX_REPLY_WINDOWS {
        return Err(reply_snapshot("section-over-cap"));
    }
    let mut windows = Vec::with_capacity(window_items.len());
    let mut seen_windows = std::collections::BTreeSet::new();
    for item in window_items {
        let window = decode_window_desire(item)?;
        if !seen_windows.insert(window.lifetime.0.clone()) {
            return Err(reply_snapshot("duplicate-window"));
        }
        windows.push(window);
    }
    let transfers_value = map.get("transfers").ok_or_else(malformed)?;
    let transfer_items = transfers_value.as_array().ok_or_else(malformed)?;
    if transfer_items.len() > MAX_REPLY_TRANSFERS {
        return Err(reply_snapshot("section-over-cap"));
    }
    let mut transfers = Vec::with_capacity(transfer_items.len());
    let mut seen_transfers = tiler_core::world_reply_validation::TransferIdentities::default();
    for item in transfer_items {
        transfers.push(decode_transfer_v4(item, &mut seen_transfers)?);
    }
    let drag_preview = decode_drag_preview(map.get("dragPreview").ok_or_else(malformed)?)?;
    let gesture_settled = decode_gesture_settled(map.get("gestureSettled").ok_or_else(malformed)?)?;
    let operations_value = map.get("operationSettled").ok_or_else(malformed)?;
    let operation_items = operations_value.as_array().ok_or_else(malformed)?;
    if operation_items.len() > MAX_REPLY_OPERATIONS {
        return Err(reply_snapshot("section-over-cap"));
    }
    let mut operation_settled = Vec::with_capacity(operation_items.len());
    let mut seen_operations = std::collections::BTreeSet::new();
    for item in operation_items {
        let event = decode_operation_event(item)?;
        if !seen_operations.insert((event.window.clone(), event.kind)) {
            return Err(reply_snapshot("duplicate-operation"));
        }
        operation_settled.push(event);
    }
    let creations_value = map.get("nativeCreations").ok_or_else(malformed)?;
    let creation_items = creations_value.as_array().ok_or_else(malformed)?;
    if creation_items.len() > MAX_REPLY_NATIVE_CREATIONS {
        return Err(reply_snapshot("section-over-cap"));
    }
    let mut native_creations = Vec::with_capacity(creation_items.len());
    let mut seen_creations = std::collections::BTreeSet::new();
    for item in creation_items {
        let creation = decode_native_creation(item)?;
        if !seen_creations.insert(creation.operation_id.clone()) {
            return Err(reply_snapshot("duplicate-native-creation"));
        }
        native_creations.push(creation);
    }
    let warp_request = decode_warp_request(map.get("warpRequest").ok_or_else(malformed)?)?;
    let presentation =
        decode_reply_presentation_v4(map.get("presentation").ok_or_else(malformed)?)?;
    let writes_value = map.get("intentDesired").ok_or_else(malformed)?;
    let write_items = writes_value.as_array().ok_or_else(malformed)?;
    if write_items.len() > MAX_INTENT_DESIRED {
        return Err(reply_snapshot("section-over-cap"));
    }
    let mut intent_desired = Vec::with_capacity(write_items.len());
    let mut seen_writes = std::collections::BTreeSet::new();
    for item in write_items {
        let write = decode_intent_desire(item)?;
        if !seen_writes.insert(write.win.0.clone()) {
            return Err(reply_snapshot("duplicate-intent-desire"));
        }
        intent_desired.push(write);
    }
    let switches_value = map.get("switchSettled").ok_or_else(malformed)?;
    let switch_items = switches_value.as_array().ok_or_else(malformed)?;
    if switch_items.len() > MAX_REPLY_SWITCH_EVENTS {
        return Err(reply_snapshot("section-over-cap"));
    }
    let mut switch_settled = Vec::with_capacity(switch_items.len());
    let mut seen_switches = std::collections::BTreeSet::new();
    for item in switch_items {
        let event = decode_switch_event(item)?;
        if !seen_switches.insert(event.output.clone()) {
            return Err(reply_snapshot("duplicate-switch"));
        }
        switch_settled.push(event);
    }
    let diagnostics_value = map.get("diagnostics").ok_or_else(malformed)?;
    let diagnostic_items = diagnostics_value.as_array().ok_or_else(malformed)?;
    if diagnostic_items.len() > MAX_REPLY_DIAGNOSTICS {
        return Err(reply_snapshot("section-over-cap"));
    }
    let mut diagnostics = Vec::with_capacity(diagnostic_items.len());
    for item in diagnostic_items {
        diagnostics.push(decode_row_diagnostic(item)?);
    }
    let adapter = req_id(map, "adapter")?;
    let generation = req_bounded(map, "gen", MAX_GENERATION_LEN, is_generation_text)?;
    let request = req_bounded(map, "req", MAX_CORRELATION_LEN, is_correlation_text)?;
    let roster_plan = map
        .get("rosterPlan")
        .map(world_roster_wire::decode_plan)
        .transpose()?;
    let observation_seq = req_u64_str(map, "obs")?;
    let revision = req_u64_str(map, "rev")?;
    let ready = req_bool(map, "ready")?;
    world_roster_wire::check_publication(
        roster_plan.as_ref(),
        &generation,
        revision,
        observation_seq,
        ready,
    )?;
    Ok(DecodedReplyV4 {
        reply: WorldReplyV4 {
            contract_version: WORLD_PROTOCOL_VERSION_V4,
            adapter_incarnation: adapter,
            core_generation: generation,
            request_id: request,
            based_on_observation_seq: observation_seq,
            state_revision: revision,
            ready,
            command_consumed: req_bool(map, "consumed")?,
            scopes,
            workspaces,
            outputs,
            windows,
            transfers,
            focus_request: decode_focus_request(map.get("focusRequest").ok_or_else(malformed)?)?,
            drag_preview,
            gesture_settled,
            operation_settled,
            native_creations,
            warp_request,
            presentation,
            intent_desired,
            switch_settled,
            diagnostics,
        },
        roster_plan,
    })
}

/// Staged v4 connection-context gate for decoder composition: calls the
/// context-free [`decode_reply_v4`] shape decoder, then applies the
/// handshake-declared capability gates the runtime owns. The caller passes
/// the bound [`HostCapabilities`]; the context is never inferred from the
/// reply. All three context shapes stay shape-valid in [`decode_reply_v4`];
/// a wrong-capability row here refuses as `snapshot-invalid` with a fixed
/// rule-token message and no new error catalog or API metadata.
pub fn decode_reply_v4_for_host(
    json: &str,
    host: &HostCapabilities,
) -> std::result::Result<DecodedReplyV4, WorldProtocolError> {
    let decoded = decode_reply_v4(json)?;
    if decoded.roster_plan.is_some() && !world_roster_wire::supports_roster(host) {
        return Err(reply_snapshot("roster-host-mismatch"));
    }
    if !host.above
        && decoded
            .reply
            .windows
            .iter()
            .flat_map(|window| window.state.iter())
            .any(|target| target.property == StateProperty::Above)
    {
        return Err(reply_snapshot("above-capability-false"));
    }
    if !host.warp && decoded.reply.warp_request.is_some() {
        return Err(reply_snapshot("warp-capability-false"));
    }
    if !host.clear_focus
        && matches!(
            decoded
                .reply
                .focus_request
                .as_ref()
                .map(|request| &request.target),
            Some(FocusTarget::Clear)
        )
    {
        return Err(reply_snapshot("clear-capability-false"));
    }
    if !host.native_sticky
        && decoded
            .reply
            .windows
            .iter()
            .flat_map(|window| window.state.iter())
            .any(|target| target.property == StateProperty::Sticky)
    {
        return Err(reply_snapshot("sticky-capability-false"));
    }
    if !host.detached_fullscreen_view
        && (decoded
            .reply
            .transfers
            .iter()
            .any(|row| row.detached_destination.is_some())
            || decoded
                .reply
                .presentation
                .pager
                .iter()
                .any(|screen| !screen.detached.is_empty()))
    {
        return Err(reply_snapshot("detached-capability-false"));
    }
    Ok(decoded)
}
