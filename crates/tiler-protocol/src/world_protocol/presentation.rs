//! Presentation-adjacent row decoders and encoders: focus feedback,
//! arrival brackets, gesture ingress, frame witness, pager/render/
//! renderer inputs, presentation ingress, and border presentation.

use tiler_core::bounds::is_opaque_id;
use tiler_core::directional::{NodeId, OutputId, WindowId, WorkspaceId};
use tiler_core::world_report::{
    ArrivalBracket, ArrivalLocation, BorderHideReasonV4, BorderPresentationV4, FocusChange,
    FocusChanges, FocusFeedback, FrameWitness, MAX_FOCUS_CHANGES, PresentationIngressV4,
    PresentationPagerFrameV4, RenderTarget, RendererInput, ViewRef, VisibilityReason,
};

use super::error::{
    KIND_OVERSIZED, KIND_SNAPSHOT, MSG_OVERSIZED, Result, WORLD_MAX_REQUEST_BYTES,
    WorldProtocolError, malformed, snapshot_invalid, unknown_value,
};
use super::rows::{
    decode_view_ref, decode_visibility_sample, opt_bool_or_null, opt_window_or_null,
    opt_workspace_ref_or_null,
};
use super::values::{
    as_object, check_keys, check_keys_with_optional, opt_id_or_null, opt_point_or_null,
    opt_rect_or_null, opt_u64_or_null, parse_frame_setter, push_json_string, push_opt_bool,
    push_opt_rect, push_rect, req_bool, req_id, req_rect_value, req_str, req_u64_str,
};

/// Decode one correlated focus-evidence row. Every key is required on the
/// wire (`id`, `target`, `rev`, `setter`, `reason`, `pre`, `post`,
/// `foregroundProven`, `arrival`, `attemptMs`); absence refuses as malformed,
/// unknown keys refuse as unknown-field, and unknown setter/reason tokens
/// or bad decimal counters refuse as unknown-value. `pre`/`post` are
/// required nullable foreground lifetimes (`null` is unknown, never empty).
/// Bracket arm selection is context-free here; the engine host gate owns
/// the native/output check.
pub(crate) fn decode_focus_feedback(value: &serde_json::Value) -> Result<FocusFeedback> {
    let map = as_object(value)?;
    let disp_map = as_object(map.get("disposition").ok_or_else(malformed)?)?;
    let disposition = match req_str(disp_map, "kind")? {
        "called" => {
            check_keys(disp_map, &["kind", "setter"])?;
            check_keys(
                map,
                &[
                    "id",
                    "target",
                    "rev",
                    "disposition",
                    "reason",
                    "pre",
                    "post",
                    "foregroundProven",
                    "arrival",
                    "attemptMs",
                ],
            )?;
            let setter = parse_frame_setter(req_str(disp_map, "setter")?)?;
            let reason =
                VisibilityReason::parse(req_str(map, "reason")?).ok_or_else(unknown_value)?;
            tiler_core::world_report::FocusDisposition::Called { setter, reason }
        }
        "not-called" => {
            check_keys(disp_map, &["kind", "reason"])?;
            check_keys(
                map,
                &[
                    "id",
                    "target",
                    "rev",
                    "disposition",
                    "pre",
                    "post",
                    "foregroundProven",
                    "arrival",
                    "attemptMs",
                ],
            )?;
            let reason =
                tiler_core::world_report::FocusNoCallReason::parse(req_str(disp_map, "reason")?)
                    .ok_or_else(unknown_value)?;
            tiler_core::world_report::FocusDisposition::NotCalled { reason }
        }
        _ => return Err(unknown_value()),
    };
    let arrival_value = map.get("arrival").ok_or_else(malformed)?;
    let mut arrival = Vec::new();
    for item in arrival_value.as_array().ok_or_else(malformed)? {
        arrival.push(decode_arrival_bracket(item)?);
    }
    Ok(FocusFeedback {
        id: req_id(map, "id")?,
        target: opt_window_or_null(map, "target")?,
        revision: req_u64_str(map, "rev")?,
        disposition,
        pre: opt_window_or_null(map, "pre")?,
        post: opt_window_or_null(map, "post")?,
        foreground_proven: req_bool(map, "foregroundProven")?,
        arrival,
        attempt_ms: req_u64_str(map, "attemptMs")?,
    })
}

/// Decode one readiness bracket. `win`, `obs`, `before`, `kind`, `frame`,
/// and `after` are required in both arms; the exclusive location key rides
/// the selected arm only (`home` for `native`, `out` for `output`) and is
/// itself required there (nullable: `null` is unreadable evidence, never a
/// default), while the other arm's key is forbidden. A non-null native
/// `home` must use the native workspace namespace. Unknown kinds refuse as
/// unknown-value; missing keys refuse as malformed. `frame` is a required
/// nullable checked carried rect; unknown or mismatched sample facts are
/// preserved as facts, never verdicts.
pub(crate) fn decode_arrival_bracket(value: &serde_json::Value) -> Result<ArrivalBracket> {
    let map = as_object(value)?;
    let kind = req_str(map, "kind")?;
    let location = match kind {
        "native" => {
            check_keys(
                map,
                &["win", "obs", "before", "kind", "home", "frame", "after"],
            )?;
            ArrivalLocation::Native {
                home: opt_workspace_ref_or_null(map, "home", true)?,
            }
        }
        "output" => {
            check_keys(
                map,
                &["win", "obs", "before", "kind", "out", "frame", "after"],
            )?;
            ArrivalLocation::Output {
                out: opt_id_or_null(map, "out")?.map(OutputId),
            }
        }
        _ => return Err(unknown_value()),
    };
    Ok(ArrivalBracket {
        window: WindowId(req_id(map, "win")?),
        obs: req_u64_str(map, "obs")?,
        before: decode_visibility_sample(map.get("before").ok_or_else(malformed)?)?,
        location,
        frame: opt_rect_or_null(map, "frame")?,
        after: decode_visibility_sample(map.get("after").ok_or_else(malformed)?)?,
    })
}

pub(crate) fn decode_creation_attempt(
    value: &serde_json::Value,
) -> Result<tiler_core::world_report::NativeCreationAttempt> {
    let map = as_object(value)?;
    check_keys_with_optional(
        map,
        &["op", "ws", "out", "setter", "before", "after", "attemptMs"],
        &["created"],
    )?;
    let order_list = |key: &str| -> Result<Vec<String>> {
        let items = map.get(key).ok_or_else(malformed)?;
        let items = items.as_array().ok_or_else(malformed)?;
        let mut order = Vec::with_capacity(items.len());
        for item in items {
            let id = item.as_str().ok_or_else(malformed)?;
            if !is_opaque_id(id) {
                return Err(unknown_value());
            }
            order.push(id.to_owned());
        }
        Ok(order)
    };
    Ok(tiler_core::world_report::NativeCreationAttempt {
        operation_id: req_id(map, "op")?,
        logical_workspace: req_id(map, "ws")?,
        target_output: OutputId(req_id(map, "out")?),
        setter: parse_frame_setter(req_str(map, "setter")?)?,
        order_before: order_list("before")?,
        order_after: order_list("after")?,
        created_native: match map.get("created") {
            // Tolerant backfill: adapters predating the correlated receipt
            // omit it (or send null/empty) and read as uncorrelated.
            None => None,
            Some(serde_json::Value::Null) => None,
            Some(serde_json::Value::String(text)) if text.is_empty() => None,
            Some(serde_json::Value::String(text)) => {
                if !is_opaque_id(text) {
                    return Err(unknown_value());
                }
                Some(text.clone())
            }
            Some(_) => return Err(malformed()),
        },
        attempt_ms: req_u64_str(map, "attemptMs")?,
    })
}

/// Normalized gesture ingress: `{"win":S,"kind":"move"|"resize",
/// "phase":"started"|"updated"|"released"|"cancelled","id":"N",
/// "cursor":[x,y]|null,"startCursor":[x,y]|null,"esc":B,"modal":B,
/// "start":[x,y,w,h]}`. `id` is the stable nonzero adapter gesture
/// sequence in decimal-u64 string form (zero refuses); `startCursor` is
/// the START down point (`null` only when unreadable). Unknown
/// kind/phase tokens refuse; cursor/rect bounds refuse like the top-level
/// cursor and fact rects.
pub(crate) fn decode_gesture_ingress(
    value: &serde_json::Value,
) -> Result<tiler_core::gesture::GestureIngress> {
    let map = as_object(value)?;
    check_keys(
        map,
        &[
            "win",
            "kind",
            "phase",
            "id",
            "cursor",
            "startCursor",
            "esc",
            "modal",
            "start",
        ],
    )?;
    let kind = tiler_core::gesture::GestureKind::parse_wire(req_str(map, "kind")?)
        .ok_or_else(unknown_value)?;
    let phase = tiler_core::gesture::GesturePhase::parse_wire(req_str(map, "phase")?)
        .ok_or_else(unknown_value)?;
    let id = req_u64_str(map, "id")?;
    if id == 0 {
        return Err(unknown_value());
    }
    let start = map.get("start").ok_or_else(malformed)?;
    Ok(tiler_core::gesture::GestureIngress {
        id,
        window: WindowId(req_id(map, "win")?),
        kind,
        cursor: opt_point_or_null(map, "cursor")?,
        start_cursor: opt_point_or_null(map, "startCursor")?,
        phase,
        esc: req_bool(map, "esc")?,
        modal_move: req_bool(map, "modal")?,
        start_frame: req_rect_value(start)?,
    })
}

/// V4 presentation row codecs (normative target in
/// `docs/porting/world-contract.md`): strict
/// shape-only decode plus checked canonical encode for the standalone
/// [`PresentationIngressV4`], [`FrameWitness`], [`RendererInput`]/
/// [`RenderTarget`], and [`PresentationPagerFrameV4`] rows used by the whole
/// v4 ingress. Whole-report pairing (renderer/command, version gate) belongs
/// to the v4 whole-report codec.
///
/// Wire rules for these standalone row codecs: required means present;
/// unknown keys refuse as `unknown-field` (whole-report identifiable invalid
/// rows instead hold narrowly); unknown enum tokens and bad id grammar refuse
/// as `unknown-value`; wrong JSON types refuse as `malformed` (nullable
/// slots accept `null` only where documented). Duplicate-key rejection
/// (including escaped duplicates) applies ONLY at the `*_str` entry points,
/// which parse bytes through `parse_strict_json`; the
/// `serde_json::Value` decoders operate on already-parsed values and give
/// no duplicate promise. Counters are canonical decimal strings (quoted,
/// `u64::MAX` accepted); rects are `[x,y,w,h]` under
/// [`valid_carried_rect`]; ids are nonempty opaque ids (ASCII
/// `[A-Za-z0-9-_.]`, 1..128 bytes) except `foreground` and `moveWindow`,
/// which additionally allow the explicit empty string for none. Witness
/// `win`/`foreground` are always nonempty: no empty convention there. Pager
/// order and frame sources each cap at `MAX_PRESENTATION_ORDER` (1024);
/// over-cap refuses as `snapshot-invalid` with the existing fixed
/// `presentation-order-over-cap` / `presentation-frames-over-cap` tokens.
/// Row string entry points gate at the 4 MiB transport bound like the
/// current route. Shape only: ids need not match one another, the ingress,
/// or live reports; well-formed but dangling/mismatched rows are accepted
/// (causal join and target-row validation belong to later units).
/// Strict shape decode of one staged v4 frame-witness object value.
pub fn decode_frame_witness(value: &serde_json::Value) -> Result<FrameWitness> {
    let map = as_object(value)?;
    check_keys(map, &["win", "obs", "frame", "foreground"])?;
    Ok(FrameWitness {
        win: WindowId(req_id(map, "win")?),
        obs: req_u64_str(map, "obs")?,
        frame: req_rect_value(map.get("frame").ok_or_else(malformed)?)?,
        foreground: WindowId(req_id(map, "foreground")?),
    })
}

/// Strict shape decode of one staged v4 frame-witness object from its exact
/// canonical bytes (4 MiB row-input gate, duplicate-key rejection).
pub fn decode_frame_witness_str(json: &str) -> Result<FrameWitness> {
    decode_row_str(json, decode_frame_witness)
}

/// Checked canonical encode of one staged v4 frame-witness object
/// (`{"win":S,"obs":"N","frame":[x,y,w,h],"foreground":S}`). The built bytes
/// re-decode through the strict row decoder, so invalid typed ids,
/// non-canonical counters, or invalid geometry never emit unsafe JSON.
pub fn encode_frame_witness(witness: &FrameWitness) -> Result<String> {
    let mut out = String::new();
    out.push_str("{\"win\":");
    push_json_string(&mut out, &witness.win.0);
    out.push_str(",\"obs\":\"");
    out.push_str(&witness.obs.to_string());
    out.push_str("\",\"frame\":");
    push_rect(&mut out, &witness.frame);
    out.push_str(",\"foreground\":");
    push_json_string(&mut out, &witness.foreground.0);
    out.push('}');
    decode_frame_witness_str(&out)?;
    Ok(out)
}

/// Strict shape decode of one staged v4 pager frame row value
/// (`{"win":S,"live":[x,y,w,h]|null}`; no float/tile slots).
pub fn decode_pager_frame_v4(value: &serde_json::Value) -> Result<PresentationPagerFrameV4> {
    let row = as_object(value)?;
    check_keys(row, &["win", "live"])?;
    Ok(PresentationPagerFrameV4 {
        window: WindowId(req_id(row, "win")?),
        live: opt_rect_or_null(row, "live")?,
    })
}

/// Strict shape decode of one staged v4 pager frame row from its exact
/// canonical bytes (4 MiB row-input gate, duplicate-key rejection).
pub fn decode_pager_frame_v4_str(json: &str) -> Result<PresentationPagerFrameV4> {
    decode_row_str(json, decode_pager_frame_v4)
}

/// Checked canonical encode of one staged v4 pager frame row. The built
/// bytes re-decode through the strict row decoder, so invalid typed ids or
/// geometry never emit unsafe JSON.
pub fn encode_pager_frame_v4(row: &PresentationPagerFrameV4) -> Result<String> {
    let mut out = String::new();
    out.push_str("{\"win\":");
    push_json_string(&mut out, &row.window.0);
    out.push_str(",\"live\":");
    push_opt_rect(&mut out, &row.live);
    out.push('}');
    decode_pager_frame_v4_str(&out)?;
    Ok(out)
}

/// Strict shape decode of one staged v4 render-target object value.
pub fn decode_render_target(value: &serde_json::Value) -> Result<RenderTarget> {
    let map = as_object(value)?;
    let kind = req_str(map, "kind")?;
    match kind {
        "workspace" => {
            check_keys(map, &["kind", "out", "ws"])?;
            Ok(RenderTarget::Workspace {
                out: OutputId(req_id(map, "out")?),
                ws: WorkspaceId(req_id(map, "ws")?),
            })
        }
        "window" => {
            check_keys(map, &["kind", "out", "ws", "win"])?;
            Ok(RenderTarget::Window {
                out: OutputId(req_id(map, "out")?),
                ws: WorkspaceId(req_id(map, "ws")?),
                win: WindowId(req_id(map, "win")?),
            })
        }
        "group" => {
            check_keys(map, &["kind", "out", "ws", "group"])?;
            Ok(RenderTarget::Group {
                out: OutputId(req_id(map, "out")?),
                ws: WorkspaceId(req_id(map, "ws")?),
                group: NodeId(req_id(map, "group")?),
            })
        }
        _ => Err(unknown_value()),
    }
}

/// Checked canonical encode of one staged v4 render-target object
/// (`{"kind":K,"out":S,"ws":S}` plus `,"win":S` on the window arm or
/// `,"group":S` on the group arm only). The built bytes re-decode through
/// the strict row decoder, so invalid typed ids never emit unsafe JSON.
pub fn encode_render_target(target: &RenderTarget) -> Result<String> {
    let mut out = String::new();
    match target {
        RenderTarget::Workspace { out: output, ws } => {
            out.push_str("{\"kind\":\"workspace\",\"out\":");
            push_json_string(&mut out, &output.0);
            out.push_str(",\"ws\":");
            push_json_string(&mut out, &ws.0);
            out.push('}');
        }
        RenderTarget::Window {
            out: output,
            ws,
            win,
        } => {
            out.push_str("{\"kind\":\"window\",\"out\":");
            push_json_string(&mut out, &output.0);
            out.push_str(",\"ws\":");
            push_json_string(&mut out, &ws.0);
            out.push_str(",\"win\":");
            push_json_string(&mut out, &win.0);
            out.push('}');
        }
        RenderTarget::Group {
            out: output,
            ws,
            group,
        } => {
            out.push_str("{\"kind\":\"group\",\"out\":");
            push_json_string(&mut out, &output.0);
            out.push_str(",\"ws\":");
            push_json_string(&mut out, &ws.0);
            out.push_str(",\"group\":");
            push_json_string(&mut out, &group.0);
            out.push('}');
        }
    }
    decode_row_str(&out, decode_render_target)?;
    Ok(out)
}

/// Strict shape decode of one staged v4 renderer-input object value
/// (`{"rev":"N","target":{...}}`). Always an object here; top-level
/// nullability and command pairing belong to the future whole-report
/// integration, not this shape codec.
pub fn decode_renderer_input(value: &serde_json::Value) -> Result<RendererInput> {
    let map = as_object(value)?;
    check_keys(map, &["rev", "target"])?;
    Ok(RendererInput {
        rev: req_u64_str(map, "rev")?,
        target: decode_render_target(map.get("target").ok_or_else(malformed)?)?,
    })
}

/// Strict shape decode of one staged v4 renderer-input object from its exact
/// canonical bytes (4 MiB row-input gate, duplicate-key rejection).
pub fn decode_renderer_input_str(json: &str) -> Result<RendererInput> {
    decode_row_str(json, decode_renderer_input)
}

/// Checked canonical encode of one staged v4 renderer-input object. The
/// built bytes re-decode through the strict row decoder, so invalid typed
/// rows never emit unsafe JSON.
pub fn encode_renderer_input(input: &RendererInput) -> Result<String> {
    let mut out = String::new();
    out.push_str("{\"rev\":\"");
    out.push_str(&input.rev.to_string());
    out.push_str("\",\"target\":");
    out.push_str(&encode_render_target(&input.target)?);
    out.push('}');
    decode_renderer_input_str(&out)?;
    Ok(out)
}

/// Empty-or-opaque token (`foreground`/`moveWindow`): `""` means none, any
/// other value must be a nonempty opaque id.
pub(crate) fn req_empty_or_id(
    map: &serde_json::Map<String, serde_json::Value>,
    key: &str,
) -> Result<String> {
    let text = req_str(map, key)?;
    if !text.is_empty() && !is_opaque_id(text) {
        return Err(unknown_value());
    }
    Ok(text.to_owned())
}

pub(crate) fn decode_focus_changes(
    value: &serde_json::Value,
    detached_allowed: bool,
) -> Result<Option<FocusChanges>> {
    if value.is_null() {
        return Ok(None);
    }
    let map = as_object(value)?;
    check_keys(map, &["after", "events"])?;
    let after = opt_u64_or_null(map, "after")?;
    let events = match &map["events"] {
        serde_json::Value::Null => None,
        serde_json::Value::Array(items) => {
            if items.len() > MAX_FOCUS_CHANGES {
                return Err(snapshot_invalid("section-over-cap"));
            }
            let mut events = Vec::with_capacity(items.len());
            for item in items {
                let row = as_object(item)?;
                let event = match req_str(row, "kind")? {
                    "foreground" => {
                        check_keys(row, &["kind", "win"])?;
                        let win = if row["win"].is_null() {
                            None
                        } else {
                            Some(WindowId(req_empty_or_id(row, "win")?))
                        };
                        FocusChange::Foreground { win }
                    }
                    "view" => {
                        check_keys(row, &["kind", "out", "native"])?;
                        let out = OutputId(req_id(row, "out")?);
                        let native = decode_view_ref(row.get("native").ok_or_else(malformed)?)?;
                        // Ordered focus evidence has no held-row lane: a
                        // wrong-output reference is malformed, and a detached
                        // reference on a capability-false host is a contextual
                        // rejection (never a hold).
                        if native.output() != &out {
                            return Err(malformed());
                        }
                        if !detached_allowed && matches!(native, ViewRef::Detached(_)) {
                            return Err(snapshot_invalid("detached-capability-false"));
                        }
                        FocusChange::View { out, native }
                    }
                    _ => return Err(unknown_value()),
                };
                events.push(event);
            }
            Some(events)
        }
        _ => return Err(malformed()),
    };
    Ok(Some(FocusChanges { after, events }))
}

/// Strict shape decode of one staged v4 presentation-ingress object value.
pub fn decode_presentation_ingress_v4(value: &serde_json::Value) -> Result<PresentationIngressV4> {
    use tiler_core::world_report::MAX_PRESENTATION_ORDER;
    let map = as_object(value)?;
    check_keys(
        map,
        &[
            "foreground",
            "minimized",
            "maximized",
            "fullscreen",
            "hostHidden",
            "hiddenWorkspace",
            "frame",
            "chordHeld",
            "moveWindow",
            "pagerOrder",
            "pagerFrames",
            "witness",
            "foregroundOut",
        ],
    )?;
    let order_value = map.get("pagerOrder").ok_or_else(malformed)?;
    let order_items = order_value.as_array().ok_or_else(malformed)?;
    if order_items.len() > MAX_PRESENTATION_ORDER {
        return Err(WorldProtocolError {
            kind: KIND_SNAPSHOT,
            message: "presentation-order-over-cap",
        });
    }
    let mut pager_order = Vec::with_capacity(order_items.len());
    for item in order_items {
        let id = item.as_str().ok_or_else(malformed)?;
        if !is_opaque_id(id) {
            return Err(unknown_value());
        }
        pager_order.push(WindowId(id.to_owned()));
    }
    let frames_value = map.get("pagerFrames").ok_or_else(malformed)?;
    let frame_items = frames_value.as_array().ok_or_else(malformed)?;
    if frame_items.len() > MAX_PRESENTATION_ORDER {
        return Err(WorldProtocolError {
            kind: KIND_SNAPSHOT,
            message: "presentation-frames-over-cap",
        });
    }
    let mut pager_frames = Vec::with_capacity(frame_items.len());
    for item in frame_items {
        pager_frames.push(decode_pager_frame_v4(item)?);
    }
    let witness = match map.get("witness") {
        None => return Err(malformed()),
        Some(serde_json::Value::Null) => None,
        Some(value) => Some(decode_frame_witness(value)?),
    };
    let foreground_out = match map.get("foregroundOut") {
        None => return Err(malformed()),
        Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::String(text)) => {
            if !is_opaque_id(text) {
                return Err(unknown_value());
            }
            Some(OutputId(text.clone()))
        }
        Some(_) => return Err(malformed()),
    };
    Ok(PresentationIngressV4 {
        foreground: req_empty_or_id(map, "foreground")?,
        foreground_minimized: opt_bool_or_null(map, "minimized")?,
        foreground_maximized: opt_bool_or_null(map, "maximized")?,
        foreground_fullscreen: opt_bool_or_null(map, "fullscreen")?,
        foreground_host_hidden: opt_bool_or_null(map, "hostHidden")?,
        foreground_hidden_workspace: opt_bool_or_null(map, "hiddenWorkspace")?,
        foreground_frame: opt_rect_or_null(map, "frame")?,
        chord_held: req_bool(map, "chordHeld")?,
        move_window: req_empty_or_id(map, "moveWindow")?,
        pager_order,
        pager_frames,
        witness,
        foreground_out,
    })
}

/// Strict shape decode of one staged v4 presentation-ingress object from its
/// exact canonical bytes (4 MiB row-input gate, duplicate-key rejection).
pub fn decode_presentation_ingress_v4_str(json: &str) -> Result<PresentationIngressV4> {
    decode_row_str(json, decode_presentation_ingress_v4)
}

/// Checked canonical encode of one staged v4 presentation-ingress object in
/// contract table order. The built bytes re-decode through the strict row
/// decoder, so invalid typed ids, nullability, geometry, or over-cap rows
/// never emit unsafe JSON.
pub fn encode_presentation_ingress_v4(ingress: &PresentationIngressV4) -> Result<String> {
    let mut out = String::new();
    out.push_str("{\"foreground\":");
    push_json_string(&mut out, &ingress.foreground);
    out.push_str(",\"minimized\":");
    push_opt_bool(&mut out, &ingress.foreground_minimized);
    out.push_str(",\"maximized\":");
    push_opt_bool(&mut out, &ingress.foreground_maximized);
    out.push_str(",\"fullscreen\":");
    push_opt_bool(&mut out, &ingress.foreground_fullscreen);
    out.push_str(",\"hostHidden\":");
    push_opt_bool(&mut out, &ingress.foreground_host_hidden);
    out.push_str(",\"hiddenWorkspace\":");
    push_opt_bool(&mut out, &ingress.foreground_hidden_workspace);
    out.push_str(",\"frame\":");
    push_opt_rect(&mut out, &ingress.foreground_frame);
    out.push_str(",\"chordHeld\":");
    out.push_str(if ingress.chord_held { "true" } else { "false" });
    out.push_str(",\"moveWindow\":");
    push_json_string(&mut out, &ingress.move_window);
    out.push_str(",\"pagerOrder\":[");
    for (i, window) in ingress.pager_order.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        push_json_string(&mut out, &window.0);
    }
    out.push_str("],\"pagerFrames\":[");
    for (i, row) in ingress.pager_frames.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&encode_pager_frame_v4(row)?);
    }
    out.push_str("],\"witness\":");
    match &ingress.witness {
        None => out.push_str("null"),
        Some(witness) => out.push_str(&encode_frame_witness(witness)?),
    }
    out.push_str(",\"foregroundOut\":");
    match &ingress.foreground_out {
        None => out.push_str("null"),
        Some(output) => push_json_string(&mut out, &output.0),
    }
    out.push('}');
    decode_presentation_ingress_v4_str(&out)?;
    Ok(out)
}

pub(crate) fn parse_border_hide_reason_v4(text: &str) -> Result<BorderHideReasonV4> {
    match text {
        "disabled" => Ok(BorderHideReasonV4::Disabled),
        "no-target" => Ok(BorderHideReasonV4::NoTarget),
        "minimized" => Ok(BorderHideReasonV4::Minimized),
        "maximized" => Ok(BorderHideReasonV4::Maximized),
        "fullscreen" => Ok(BorderHideReasonV4::Fullscreen),
        "host-hidden" => Ok(BorderHideReasonV4::HostHidden),
        "hidden-workspace" => Ok(BorderHideReasonV4::HiddenWorkspace),
        "shell" => Ok(BorderHideReasonV4::Shell),
        "suspended" => Ok(BorderHideReasonV4::Suspended),
        _ => Err(unknown_value()),
    }
}

/// Staged v4 anchored-border row codec (normative target in
/// `docs/porting/world-contract.md`): strict
/// shape-only decode plus checked canonical encode for the standalone
/// [`BorderPresentationV4`] row. Staged: no existing v3 writer, estimator,
/// reservation, producer, or whole-report entry point changes, and this
/// function is not called from any existing route. No whole-reply codec is
/// claimed here; the full reply route is untouched.
///
/// Wire rules shared with the v3 lane: every key is required on the wire
/// (absence refuses as `malformed`); unknown keys (including the retired
/// absolute `inner`/`outer`) refuse as `unknown-field`; unknown reason
/// tokens and bad id grammar refuse as `unknown-value`; wrong JSON types
/// refuse as `malformed` (nullable slots accept `null` only where
/// documented). `reason` is the closed v4 token set with `host-hidden`
/// (v3 `cloaked` refuses as `unknown-value`); `None` spells `""`.
/// Duplicate-key rejection (including escaped duplicates) applies ONLY at
/// the `*_str` entry point, which parses bytes through
/// `parse_strict_json`; the `serde_json::Value` decoder operates on
/// already-parsed values and gives no duplicate promise. Counters are
/// canonical decimal strings (quoted, `u64::MAX` accepted); witness frames
/// are `[x,y,w,h]` under [`valid_carried_rect`]; ids are nonempty opaque
/// ids (ASCII `[A-Za-z0-9-_.]`, 1..128 bytes). `outsets` is exactly four
/// bare JSON integers (`i32` range, any sign: no `Rect` bound applies to
/// thickness rows); `width`/`radius` are bare JSON integers with
/// `value >= 0` (negative refuses as `unknown-value`, non-integers and
/// `i32` overflow refuse as `malformed`). No old report style cap applies
/// to any reply outset or style number. Shape only: `visible` with a reason
/// token refuses (the contract table requires empty when visible), but a
/// hidden row with `""` stays valid (geometry-veto carry-forward); every
/// other field combination is accepted: no descriptor coupling is imposed,
/// and the row shape does not validate causal or producer consistency.
///
/// Strict shape decode of one staged v4 anchored-border row value.
pub fn decode_border_presentation_v4(value: &serde_json::Value) -> Result<BorderPresentationV4> {
    let map = as_object(value)?;
    check_keys(
        map,
        &[
            "visible", "reason", "subject", "outsets", "width", "radius", "witness",
        ],
    )?;
    let visible = req_bool(map, "visible")?;
    let reason_text = req_str(map, "reason")?;
    let reason = if reason_text.is_empty() {
        None
    } else {
        Some(parse_border_hide_reason_v4(reason_text)?)
    };
    if visible && reason.is_some() {
        return Err(unknown_value());
    }
    let subject = match map.get("subject") {
        None => return Err(malformed()),
        Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::String(text)) => {
            if !is_opaque_id(text) {
                return Err(unknown_value());
            }
            Some(WindowId(text.clone()))
        }
        Some(_) => return Err(malformed()),
    };
    let outsets = match map.get("outsets") {
        None => return Err(malformed()),
        Some(serde_json::Value::Null) => None,
        Some(value) => {
            let items = value.as_array().ok_or_else(malformed)?;
            if items.len() != 4 {
                return Err(malformed());
            }
            let mut nums = [0i32; 4];
            for (i, item) in items.iter().enumerate() {
                nums[i] = item
                    .as_i64()
                    .and_then(|v| i32::try_from(v).ok())
                    .ok_or_else(malformed)?;
            }
            Some(nums)
        }
    };
    let width = match map.get("width") {
        None => return Err(malformed()),
        Some(serde_json::Value::Null) => None,
        Some(value) => {
            let num = value
                .as_i64()
                .and_then(|v| i32::try_from(v).ok())
                .ok_or_else(malformed)?;
            if num < 0 {
                return Err(unknown_value());
            }
            Some(num)
        }
    };
    let radius = match map.get("radius") {
        None => return Err(malformed()),
        Some(serde_json::Value::Null) => None,
        Some(value) => {
            let num = value
                .as_i64()
                .and_then(|v| i32::try_from(v).ok())
                .ok_or_else(malformed)?;
            if num < 0 {
                return Err(unknown_value());
            }
            Some(num)
        }
    };
    let witness = match map.get("witness") {
        None => return Err(malformed()),
        Some(serde_json::Value::Null) => None,
        Some(value) => Some(decode_frame_witness(value)?),
    };
    Ok(BorderPresentationV4 {
        visible,
        reason,
        subject,
        outsets,
        width,
        radius,
        witness,
    })
}

/// Strict shape decode of one staged v4 anchored-border row from its exact
/// canonical bytes (4 MiB row-input gate, duplicate-key rejection).
pub fn decode_border_presentation_v4_str(json: &str) -> Result<BorderPresentationV4> {
    decode_row_str(json, decode_border_presentation_v4)
}

/// Checked canonical encode of one staged v4 anchored-border row in
/// contract table order
/// (`{"visible":B,"reason":S,"subject":S|null,"outsets":[l,t,r,b]|null,
/// "width":N|null,"radius":N|null,"witness":W|null}`). The built bytes
/// re-decode through the strict row decoder, so invalid typed ids, reason
/// tokens, visible/reason coupling, or style numbers never emit unsafe
/// JSON.
pub fn encode_border_presentation_v4(row: &BorderPresentationV4) -> Result<String> {
    let mut out = String::new();
    out.push_str("{\"visible\":");
    out.push_str(if row.visible { "true" } else { "false" });
    out.push_str(",\"reason\":");
    match row.reason {
        None => out.push_str("\"\""),
        Some(reason) => {
            out.push('"');
            out.push_str(reason.as_str());
            out.push('"');
        }
    }
    out.push_str(",\"subject\":");
    match &row.subject {
        None => out.push_str("null"),
        Some(subject) => push_json_string(&mut out, &subject.0),
    }
    out.push_str(",\"outsets\":");
    match &row.outsets {
        None => out.push_str("null"),
        Some(outsets) => {
            out.push('[');
            out.push_str(&outsets[0].to_string());
            out.push(',');
            out.push_str(&outsets[1].to_string());
            out.push(',');
            out.push_str(&outsets[2].to_string());
            out.push(',');
            out.push_str(&outsets[3].to_string());
            out.push(']');
        }
    }
    out.push_str(",\"width\":");
    match row.width {
        None => out.push_str("null"),
        Some(width) => out.push_str(&width.to_string()),
    }
    out.push_str(",\"radius\":");
    match row.radius {
        None => out.push_str("null"),
        Some(radius) => out.push_str(&radius.to_string()),
    }
    out.push_str(",\"witness\":");
    match &row.witness {
        None => out.push_str("null"),
        Some(witness) => out.push_str(&encode_frame_witness(witness)?),
    }
    out.push('}');
    decode_border_presentation_v4_str(&out)?;
    Ok(out)
}

/// Row string entry point shared by the staged v4 row decoders: 4 MiB input
/// gate (mirroring the current route) plus duplicate-key rejection at every
/// depth (including escaped duplicates) before the shape decode.
pub(crate) fn decode_row_str<T>(
    json: &str,
    decode: fn(&serde_json::Value) -> Result<T>,
) -> Result<T> {
    if json.len() > WORLD_MAX_REQUEST_BYTES {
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
    decode(&value)
}
