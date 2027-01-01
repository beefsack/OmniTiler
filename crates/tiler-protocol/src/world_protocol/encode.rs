//! Canonical v4 encoders: whole-reply and whole-report writers,
//! command/implicit-command encoders, and shared push helpers.

use tiler_core::boundary::CoreCommand;
use tiler_core::connection::RawSettingValue;
use tiler_core::directional::{OutputId, WindowId, WindowSubject};
use tiler_core::world_report::{
    ArrivalBracket, ArrivalLocation, AttemptLaneV4, DetachedRef, FocusChange, FocusChanges,
    FocusDirectionalSubject, FocusFeedback, NativeObservation, PresentationRowV4, ViewRef,
    VisibilitySample, WorkspaceRef, WorldCommand,
};

use crate::world_report_rows::{
    encode_held_screen_canonical, encode_held_window_canonical, encode_screen_canonical,
    encode_window_canonical,
};

use super::error::{Result, snapshot_invalid};
use super::presentation::{encode_presentation_ingress_v4, encode_renderer_input};
use super::reply_v4::DecodedReplyV4;
use super::report_v4::decode_report_v4;
use super::request::{CreationReceiptWire, CursorHitWire, DecodedReportV4, GestureIngressWire};
use super::values::{push_json_string, push_opt_bool, push_opt_rect, push_rect};

// Checked canonical encode of one decoded v4 reply: compact JSON in
// contract table key order with the codec row key order, quoted counters
// via to_string, JSON integers for order/ordinal/floats, C0 escapes as
// lowercase \u00xx through the shared push_json_string, and no final LF.
// Reuses the staged border encoder, the frame witness encoder, and the
// legacy per-row lane encoders whose bytes are identical for the v4 row
// (command result, gesture settled, operation settled, native creations,
// switch settled, row diagnostics, window target lanes). Typed values
// determine every spelling except suspended-output presence, which the
// caller carries as wire metadata; an inconsistent combination refuses as
// snapshot-invalid with a fixed message, never a silent null or a payload
// echo. Unrepresentable or decoder-refused typed values refuse with the
// fixed 5a vocabulary where the rule matches. The built bytes re-decode
// through decode_reply_v4 and must equal the input, so a writer bug
// surfaces as snapshot-invalid/encode-mismatch instead of corrupt bytes.

/// Checked canonical encode of one decoded v4 reply. Refuses unspellable
/// typed values instead of emitting non-wire bytes.
pub fn encode_reply_v4(decoded: &DecodedReplyV4) -> Result<String> {
    crate::world_reply_write::write_reply_v4_with_plan(&decoded.reply, decoded.roster_plan.as_ref())
}

// -- Staged canonical v4 report writer --
// Checked canonical encode of one decoded v4 report: compact JSON in
// contract table key order with the codec/table key order for rows,
// shortest binary64 spelling, C0 escapes as lowercase `\u00xx`, and no
// final LF. Reuses the row encoders (`encode_screen_canonical`,
// `encode_window_canonical`, `encode_held_screen_canonical`,
// `encode_held_window_canonical`, `encode_presentation_ingress_v4`,
// `encode_pager_frame_v4`, `encode_frame_witness`, `encode_render_target`,
// `encode_renderer_input`) and the shared canonical scalar writers, so no
// number/string spelling is duplicated here. Checked: inconsistent wire
// metadata or unrepresentable values refuse as `snapshot-invalid` with a
// fixed message (never a silent `null`, never a payload echo) instead of
// emitting non-wire bytes. The built bytes re-decode through
// [`decode_report_v4`] and must equal the input, so a writer bug surfaces
// as `snapshot-invalid`/`encode-mismatch` instead of corrupt bytes.

/// Validate that held ordinals are unique and inside the merged lane
/// before looking up residual fields.
pub(crate) fn validate_held_ordinals(
    valid_len: usize,
    held_len: usize,
    ordinals: impl IntoIterator<Item = usize>,
) -> Result<()> {
    let total = valid_len + held_len;
    let mut seen = std::collections::BTreeSet::new();
    for ordinal in ordinals {
        if ordinal >= total || !seen.insert(ordinal) {
            return Err(snapshot_invalid("held-ordinal-invalid"));
        }
    }
    Ok(())
}

/// Merge one report lane from its valid rows (kept in relative order) and
/// its held rows (pinned to their carried ordinals) into wire order.
/// Held ordinals must be unique and inside the merged lane.
pub(crate) fn merge_lane(valid: Vec<String>, held: Vec<(usize, String)>) -> Result<Vec<String>> {
    let total = valid.len() + held.len();
    let mut seen = std::collections::BTreeSet::new();
    for (ordinal, _) in &held {
        if *ordinal >= total || !seen.insert(*ordinal) {
            return Err(snapshot_invalid("held-ordinal-invalid"));
        }
    }
    let mut slots: Vec<Option<String>> = (0..total).map(|_| None).collect();
    for (ordinal, bytes) in held {
        slots[ordinal] = Some(bytes);
    }
    let mut valid = valid.into_iter();
    for slot in slots.iter_mut() {
        if slot.is_none() {
            slot.replace(valid.next().expect("slots match valid count"));
        }
    }
    Ok(slots
        .into_iter()
        .map(|slot| slot.expect("slot filled"))
        .collect())
}

/// Encode one retained held row field map in stored order (canonical schema
/// order at decode, then extras lexicographically). A non-finite retained
/// number anywhere inside refuses instead of normalizing to `null`.
pub(crate) fn encode_held_fields(fields: &[(String, RawSettingValue)]) -> Result<String> {
    let mut out = String::new();
    out.push('{');
    for (i, (key, value)) in fields.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        push_json_string(&mut out, key);
        out.push(':');
        crate::canonical_json::push_raw_setting_value(&mut out, value)
            .map_err(|_| snapshot_invalid("nonfinite"))?;
    }
    out.push('}');
    Ok(out)
}

/// Checked canonical encode of one valid v4 native row
/// (`{"out":S,"order":[S...],"current":S|null,"occupancy":[{native,count}]}`).
pub(crate) fn encode_native_observation_v4(row: &NativeObservation) -> Result<String> {
    let mut out = String::new();
    out.push_str("{\"out\":");
    push_json_string(&mut out, &row.output.0);
    out.push_str(",\"order\":[");
    for (i, id) in row.native_order.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        push_json_string(&mut out, id);
    }
    out.push_str("],\"current\":");
    match &row.current_native {
        None => out.push_str("null"),
        Some(id) => push_json_string(&mut out, id),
    }
    out.push_str(",\"occupancy\":[");
    for (i, item) in row.occupancy.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str("{\"native\":");
        push_json_string(&mut out, &item.native);
        out.push_str(",\"count\":");
        match item.count {
            None => out.push_str("null"),
            Some(count) => out.push_str(&count.to_string()),
        }
        out.push('}');
    }
    out.push_str("],\"currentKnown\":");
    out.push_str(if row.current_known { "true" } else { "false" });
    out.push_str(",\"detachedCurrent\":");
    push_opt_detached_ref(&mut out, &row.detached_current);
    out.push('}');
    // Checked writer: a typed row whose tri-state contradicts itself never
    // emits (a gap carries no arm, both arms never coexist, and a detached
    // arm is joined to its own output).
    if (row.current_native.is_some() && !row.current_known)
        || row.detached_current.as_ref().is_some_and(|reference| {
            !row.current_known || row.current_native.is_some() || reference.output != row.output
        })
    {
        return Err(snapshot_invalid("native-observation-inconsistent"));
    }
    Ok(out)
}

/// Checked canonical encode of one valid v4 frame row.
/// Canonical encode of one nullable bare `u32` lane scalar.
pub(crate) fn push_opt_u32(out: &mut String, value: &Option<u32>) {
    match value {
        None => out.push_str("null"),
        Some(value) => out.push_str(&value.to_string()),
    }
}

/// Canonical encode of one workspace reference (`{"kind","out","ws"}` on
/// the logical arm, `{"kind","out","ws"}` with the native id on the
/// native arm).
pub(crate) fn push_workspace_ref(out: &mut String, reference: &WorkspaceRef) {
    match reference {
        WorkspaceRef::Logical { output, workspace } => {
            out.push_str("{\"kind\":\"logical\",\"out\":");
            push_json_string(out, &output.0);
            out.push_str(",\"ws\":");
            push_json_string(out, &workspace.0);
        }
        WorkspaceRef::Native { output, workspace } => {
            out.push_str("{\"kind\":\"native\",\"out\":");
            push_json_string(out, &output.0);
            out.push_str(",\"ws\":");
            push_json_string(out, workspace.as_str());
        }
    }
    out.push('}');
}

/// Canonical encode of one nullable workspace reference.
pub(crate) fn push_opt_workspace_ref(out: &mut String, value: &Option<WorkspaceRef>) {
    match value {
        None => out.push_str("null"),
        Some(reference) => push_workspace_ref(out, reference),
    }
}

/// Canonical encode of one detached surface reference
/// (`{"kind":"detached","out":S,"surface":S}`).
pub(crate) fn push_detached_ref(out: &mut String, reference: &DetachedRef) {
    out.push_str("{\"kind\":\"detached\",\"out\":");
    push_json_string(out, &reference.output.0);
    out.push_str(",\"surface\":");
    push_json_string(out, reference.surface.as_str());
    out.push('}');
}

/// Canonical encode of one nullable detached surface reference.
pub(crate) fn push_opt_detached_ref(out: &mut String, value: &Option<DetachedRef>) {
    match value {
        None => out.push_str("null"),
        Some(reference) => push_detached_ref(out, reference),
    }
}

/// Canonical encode of one physical view reference (native desktop arm or
/// detached family).
pub(crate) fn push_view_ref(out: &mut String, reference: &ViewRef) {
    match reference {
        ViewRef::Native { output, workspace } => {
            out.push_str("{\"kind\":\"native\",\"out\":");
            push_json_string(out, &output.0);
            out.push_str(",\"ws\":");
            push_json_string(out, workspace.as_str());
            out.push('}');
        }
        ViewRef::Detached(detached) => push_detached_ref(out, detached),
    }
}

/// Canonical encode of one nullable physical view reference.
pub(crate) fn push_opt_view_ref(out: &mut String, value: &Option<ViewRef>) {
    match value {
        None => out.push_str("null"),
        Some(reference) => push_view_ref(out, reference),
    }
}

/// Checked canonical encode of one valid v4 creation row. The receipt key
/// spelling rides `receipt`: `Absent` omits the key, every other spelling
/// carries it, and the carried id always comes from the row. A receipt
/// spelling inconsistent with the carried value refuses.
pub(crate) fn encode_creation_attempt_v4(
    row: &tiler_core::world_report::NativeCreationAttempt,
    receipt: CreationReceiptWire,
) -> Result<String> {
    match (receipt, &row.created_native) {
        (
            CreationReceiptWire::Absent | CreationReceiptWire::Null | CreationReceiptWire::Empty,
            None,
        ) => {}
        (CreationReceiptWire::Id, Some(_)) => {}
        _ => return Err(snapshot_invalid("creation-receipt-inconsistent")),
    }
    let mut out = String::new();
    out.push_str("{\"op\":");
    push_json_string(&mut out, &row.operation_id);
    out.push_str(",\"ws\":");
    push_json_string(&mut out, &row.logical_workspace);
    out.push_str(",\"out\":");
    push_json_string(&mut out, &row.target_output.0);
    out.push_str(",\"setter\":");
    push_json_string(&mut out, row.setter.as_str());
    out.push_str(",\"before\":[");
    for (i, id) in row.order_before.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        push_json_string(&mut out, id);
    }
    out.push_str("],\"after\":[");
    for (i, id) in row.order_after.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        push_json_string(&mut out, id);
    }
    out.push(']');
    match receipt {
        CreationReceiptWire::Absent => {}
        CreationReceiptWire::Null => out.push_str(",\"created\":null"),
        CreationReceiptWire::Empty => out.push_str(",\"created\":\"\""),
        CreationReceiptWire::Id => {
            out.push_str(",\"created\":");
            push_json_string(
                &mut out,
                row.created_native.as_deref().expect("id receipt carries"),
            );
        }
    }
    out.push_str(",\"attemptMs\":\"");
    out.push_str(&row.attempt_ms.to_string());
    out.push_str("\"}");
    Ok(out)
}

/// Canonical encode of one visibility sample.
pub(crate) fn push_visibility_sample(out: &mut String, sample: &VisibilitySample) {
    out.push_str("{\"obs\":\"");
    out.push_str(&sample.obs.to_string());
    out.push_str("\",\"lifetimeMatched\":");
    push_opt_bool(out, &sample.lifetime_matched);
    out.push_str(",\"visibility\":{\"visible\":");
    push_opt_bool(out, &sample.visibility.visible);
    out.push_str(",\"suppressionOwned\":");
    push_opt_bool(out, &sample.visibility.suppression_owned);
    out.push_str("},\"minimized\":");
    push_opt_bool(out, &sample.minimized);
    out.push_str(",\"hostHidden\":");
    push_opt_bool(out, &sample.host_hidden);
    out.push('}');
}

/// Canonical encode of one arrival bracket: the location key rides the
/// carried arm only (`home` for native, `out` for output).
pub(crate) fn push_arrival_bracket(out: &mut String, bracket: &ArrivalBracket) {
    out.push_str("{\"win\":");
    push_json_string(out, &bracket.window.0);
    out.push_str(",\"obs\":\"");
    out.push_str(&bracket.obs.to_string());
    out.push_str("\",\"before\":");
    push_visibility_sample(out, &bracket.before);
    out.push_str(",\"kind\":\"");
    out.push_str(bracket.location.kind_str());
    out.push('"');
    match &bracket.location {
        ArrivalLocation::Native { home } => {
            out.push_str(",\"home\":");
            push_opt_workspace_ref(out, home);
        }
        ArrivalLocation::Output { out: output } => {
            out.push_str(",\"out\":");
            match output {
                None => out.push_str("null"),
                Some(output) => push_json_string(out, &output.0),
            }
        }
    }
    out.push_str(",\"frame\":");
    push_opt_rect(out, &bracket.frame);
    out.push_str(",\"after\":");
    push_visibility_sample(out, &bracket.after);
    out.push('}');
}

/// Checked canonical encode of one focus-feedback row.
pub(crate) fn encode_focus_feedback(row: &FocusFeedback) -> Result<String> {
    let mut out = String::new();
    out.push_str("{\"id\":");
    push_json_string(&mut out, &row.id);
    out.push_str(",\"target\":");
    push_opt_window(&mut out, &row.target);
    out.push_str(",\"rev\":\"");
    out.push_str(&row.revision.to_string());
    out.push_str("\",\"disposition\":");
    match row.disposition {
        tiler_core::world_report::FocusDisposition::Called { setter, reason } => {
            crate::world_property_attempts::push_called_disposition(&mut out, setter);
            out.push_str(",\"reason\":");
            push_json_string(&mut out, reason.as_str());
        }
        tiler_core::world_report::FocusDisposition::NotCalled { reason } => {
            out.push_str("{\"kind\":\"not-called\",\"reason\":");
            push_json_string(&mut out, reason.as_str());
            out.push('}');
        }
    }
    out.push_str(",\"pre\":");
    push_opt_window(&mut out, &row.pre);
    out.push_str(",\"post\":");
    push_opt_window(&mut out, &row.post);
    out.push_str(",\"foregroundProven\":");
    out.push_str(if row.foreground_proven {
        "true"
    } else {
        "false"
    });
    out.push_str(",\"arrival\":[");
    for (i, bracket) in row.arrival.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        push_arrival_bracket(&mut out, bracket);
    }
    out.push_str("],\"attemptMs\":\"");
    out.push_str(&row.attempt_ms.to_string());
    out.push_str("\"}");
    Ok(out)
}

/// Canonical encode of one nullable window lifetime.
pub(crate) fn push_opt_window(out: &mut String, value: &Option<WindowId>) {
    match value {
        None => out.push_str("null"),
        Some(window) => push_json_string(out, &window.0),
    }
}

pub(crate) fn push_focus_changes(out: &mut String, changes: Option<&FocusChanges>) {
    use std::fmt::Write;

    let Some(changes) = changes else {
        out.push_str("null");
        return;
    };
    out.push_str("{\"after\":");
    match changes.after {
        None => out.push_str("null"),
        Some(after) => write!(out, "\"{after}\"").expect("writing to a String cannot fail"),
    }
    out.push_str(",\"events\":");
    match &changes.events {
        None => out.push_str("null"),
        Some(events) => {
            out.push('[');
            for (i, event) in events.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                match event {
                    FocusChange::Foreground { win } => {
                        out.push_str("{\"kind\":\"foreground\",\"win\":");
                        push_opt_window(out, win);
                    }
                    FocusChange::View {
                        out: output,
                        native,
                    } => {
                        out.push_str("{\"kind\":\"view\",\"out\":");
                        push_json_string(out, &output.0);
                        out.push_str(",\"native\":");
                        push_view_ref(out, native);
                    }
                }
                out.push('}');
            }
            out.push(']');
        }
    }
    out.push('}');
}

/// Canonical encode of one nullable output id.
pub(crate) fn push_opt_output(out: &mut String, value: &Option<OutputId>) {
    match value {
        None => out.push_str("null"),
        Some(output) => push_json_string(out, &output.0),
    }
}

/// Checked canonical encode of one gesture-ingress object.
pub(crate) fn encode_gesture_ingress_v4(
    row: &tiler_core::gesture::GestureIngress,
) -> Result<String> {
    let mut out = String::new();
    out.push_str("{\"win\":");
    push_json_string(&mut out, &row.window.0);
    out.push_str(",\"kind\":");
    push_json_string(&mut out, row.kind.as_str());
    out.push_str(",\"phase\":");
    push_json_string(&mut out, row.phase.as_str());
    out.push_str(",\"id\":\"");
    out.push_str(&row.id.to_string());
    out.push_str("\",\"cursor\":");
    push_opt_point(&mut out, &row.cursor);
    out.push_str(",\"startCursor\":");
    push_opt_point(&mut out, &row.start_cursor);
    out.push_str(",\"esc\":");
    out.push_str(if row.esc { "true" } else { "false" });
    out.push_str(",\"modal\":");
    out.push_str(if row.modal_move { "true" } else { "false" });
    out.push_str(",\"start\":");
    push_rect(&mut out, &row.start_frame);
    out.push('}');
    Ok(out)
}

/// Canonical encode of one nullable cursor point.
pub(crate) fn push_opt_point(out: &mut String, value: &Option<(i32, i32)>) {
    match value {
        None => out.push_str("null"),
        Some((x, y)) => {
            out.push('[');
            out.push_str(&x.to_string());
            out.push(',');
            out.push_str(&y.to_string());
            out.push(']');
        }
    }
}

/// Canonical encode of one send source (`{"explicit":S}` or
/// `{"implicit":"home-then-action"}`).
pub(crate) fn push_send_source(out: &mut String, source: &tiler_core::world_report::SendSource) {
    match source {
        tiler_core::world_report::SendSource::Explicit(output) => {
            out.push_str("{\"explicit\":");
            push_json_string(out, &output.0);
            out.push('}');
        }
        tiler_core::world_report::SendSource::HomeThenAction => {
            out.push_str("{\"implicit\":\"home-then-action\"}");
        }
    }
}

/// Checked canonical encode of one v4 command. Unpromoted core operations
/// refuse as `command-invalid` instead of emitting unknown wire shapes.
pub(crate) fn encode_command_v4(command: &WorldCommand) -> Result<String> {
    let mut out = String::new();
    // Execution-time subjects encode the identical op shape with the
    // closed `{"currentFocus":true}` subject; every other field rides verbatim.
    if tiler_core::world_report::is_current_focus_command(command) {
        return encode_implicit_command_v4(command);
    }
    match command {
        WorldCommand::Focus {
            window: WindowSubject::Window(window),
        } => {
            out.push_str("{\"op\":\"focus\",\"win\":");
            push_json_string(&mut out, &window.0);
            out.push('}');
        }
        WorldCommand::Send {
            window: WindowSubject::Window(window),
            target_output,
            target_workspace,
            follow,
        } => {
            out.push_str("{\"op\":\"send\",\"win\":");
            push_json_string(&mut out, &window.0);
            out.push_str(",\"out\":");
            push_json_string(&mut out, &target_output.0);
            out.push_str(",\"ws\":");
            push_json_string(&mut out, &target_workspace.0);
            out.push_str(",\"follow\":");
            out.push_str(if *follow { "true" } else { "false" });
            out.push('}');
        }
        WorldCommand::SelectWorkspace { output, workspace } => {
            out.push_str("{\"op\":\"select-workspace\",\"out\":");
            push_json_string(&mut out, &output.0);
            out.push_str(",\"ws\":");
            push_json_string(&mut out, &workspace.0);
            out.push('}');
        }
        WorldCommand::SelectNumbered { output, index } => {
            out.push_str("{\"op\":\"select-numbered\",\"out\":");
            push_opt_output(&mut out, output);
            out.push_str(",\"index\":");
            out.push_str(&index.to_string());
            out.push('}');
        }
        WorldCommand::SelectRelative { output, delta } => {
            out.push_str("{\"op\":\"select-relative\",\"out\":");
            push_opt_output(&mut out, output);
            out.push_str(",\"delta\":");
            out.push_str(&delta.to_string());
            out.push('}');
        }
        WorldCommand::SelectPrevious { output } => {
            out.push_str("{\"op\":\"select-previous\",\"out\":");
            push_opt_output(&mut out, output);
            out.push('}');
        }
        WorldCommand::SelectTrailing { output } => {
            out.push_str("{\"op\":\"select-trailing\",\"out\":");
            push_opt_output(&mut out, output);
            out.push('}');
        }
        WorldCommand::SelectDetached {
            surface,
            rendered_generation,
            rendered_revision,
            rendered_observation_seq,
        } => {
            out.push_str("{\"op\":\"select-detached\",\"surface\":");
            push_detached_ref(&mut out, surface);
            out.push_str(",\"renderedGeneration\":");
            push_json_string(&mut out, rendered_generation);
            out.push_str(",\"renderedRevision\":");
            push_json_string(&mut out, &rendered_revision.to_string());
            out.push_str(",\"renderedObservationSeq\":");
            push_json_string(&mut out, &rendered_observation_seq.to_string());
            out.push('}');
        }
        WorldCommand::SendRelative {
            window: WindowSubject::Window(window),
            source,
            delta,
            follow,
        } => {
            out.push_str("{\"op\":\"send-relative\",\"win\":");
            push_json_string(&mut out, &window.0);
            out.push_str(",\"source\":");
            push_send_source(&mut out, source);
            out.push_str(",\"delta\":");
            out.push_str(&delta.to_string());
            out.push_str(",\"follow\":");
            out.push_str(if *follow { "true" } else { "false" });
            out.push('}');
        }
        WorldCommand::SendNumbered {
            window: WindowSubject::Window(window),
            source,
            index,
            follow,
        } => {
            out.push_str("{\"op\":\"send-numbered\",\"win\":");
            push_json_string(&mut out, &window.0);
            out.push_str(",\"source\":");
            push_send_source(&mut out, source);
            out.push_str(",\"index\":");
            out.push_str(&index.to_string());
            out.push_str(",\"follow\":");
            out.push_str(if *follow { "true" } else { "false" });
            out.push('}');
        }
        WorldCommand::SetWorkspaceTiling {
            output,
            workspace,
            tiled,
        } => {
            out.push_str("{\"op\":\"set-workspace-tiling\",\"out\":");
            push_json_string(&mut out, &output.0);
            out.push_str(",\"ws\":");
            push_json_string(&mut out, &workspace.0);
            out.push_str(",\"tiled\":");
            out.push_str(if *tiled { "true" } else { "false" });
            out.push('}');
        }
        WorldCommand::ToggleWorkspaceTiling { output, workspace } => {
            out.push_str("{\"op\":\"toggle-workspace-tiling\",\"out\":");
            push_json_string(&mut out, &output.0);
            out.push_str(",\"ws\":");
            push_json_string(&mut out, &workspace.0);
            out.push('}');
        }
        WorldCommand::ToggleActiveWorkspaceTiling => {
            out.push_str("{\"op\":\"toggle-workspace-tiling\"}");
        }
        WorldCommand::MigrateWorkspace {
            source_output,
            target_output,
            workspace,
        } => {
            out.push_str("{\"op\":\"migrate-workspace\",\"from\":");
            push_json_string(&mut out, &source_output.0);
            out.push_str(",\"to\":");
            push_json_string(&mut out, &target_output.0);
            out.push_str(",\"ws\":");
            push_json_string(&mut out, &workspace.0);
            out.push('}');
        }
        WorldCommand::FocusDirectional { window, direction } => {
            let win_str = match window {
                FocusDirectionalSubject::Window(w) => w.0.as_str(),
                FocusDirectionalSubject::NoFocus => "",
                FocusDirectionalSubject::CurrentFocus => {
                    unreachable!("current-focus commands encode through the current-focus path")
                }
            };
            out.push_str("{\"op\":\"focus-directional\",\"win\":");
            push_json_string(&mut out, win_str);
            out.push_str(",\"direction\":");
            push_json_string(&mut out, direction.as_wire_str());
            out.push('}');
        }
        WorldCommand::MoveDirectional {
            window: WindowSubject::Window(window),
            direction,
            same_axis,
        } => {
            out.push_str("{\"op\":\"move-directional\",\"win\":");
            push_json_string(&mut out, &window.0);
            out.push_str(",\"direction\":");
            push_json_string(&mut out, direction.as_wire_str());
            out.push_str(",\"sameAxis\":");
            push_json_string(&mut out, same_axis.as_wire_str());
            out.push('}');
        }
        WorldCommand::SendDirectional {
            window: WindowSubject::Window(window),
            direction,
            follow,
        } => {
            out.push_str("{\"op\":\"send-directional\",\"win\":");
            push_json_string(&mut out, &window.0);
            out.push_str(",\"direction\":");
            push_json_string(&mut out, direction.as_wire_str());
            out.push_str(",\"follow\":");
            out.push_str(if *follow { "true" } else { "false" });
            out.push('}');
        }
        WorldCommand::MigrateDirectional { direction } => {
            out.push_str("{\"op\":\"migrate-directional\",\"direction\":");
            push_json_string(&mut out, direction.as_wire_str());
            out.push('}');
        }
        WorldCommand::ToggleMaximize {
            window: WindowSubject::Window(window),
        } => {
            out.push_str("{\"op\":\"toggle-maximize\",\"win\":");
            push_json_string(&mut out, &window.0);
            out.push('}');
        }
        WorldCommand::SetSticky {
            window: WindowSubject::Window(window),
            value,
        } => {
            out.push_str("{\"op\":\"set-sticky\",\"win\":");
            push_json_string(&mut out, &window.0);
            out.push_str(",\"value\":");
            out.push_str(if *value { "true" } else { "false" });
            out.push('}');
        }
        WorldCommand::ToggleSticky {
            window: WindowSubject::Window(window),
        } => {
            out.push_str("{\"op\":\"toggle-sticky\",\"win\":");
            push_json_string(&mut out, &window.0);
            out.push('}');
        }
        WorldCommand::SetFullscreen {
            window: WindowSubject::Window(window),
            value,
        } => {
            out.push_str("{\"op\":\"set-fullscreen\",\"win\":");
            push_json_string(&mut out, &window.0);
            out.push_str(",\"value\":");
            out.push_str(if *value { "true" } else { "false" });
            out.push('}');
        }
        WorldCommand::ToggleFullscreen {
            window: WindowSubject::Window(window),
        } => {
            out.push_str("{\"op\":\"toggle-fullscreen\",\"win\":");
            push_json_string(&mut out, &window.0);
            out.push('}');
        }
        WorldCommand::Operation(core) => match core {
            CoreCommand::ToggleFloat {
                window: WindowSubject::Window(window),
                float_rect,
            } => {
                out.push_str("{\"op\":\"toggle-float\",\"win\":");
                push_json_string(&mut out, &window.0);
                out.push_str(",\"rect\":");
                push_opt_rect(&mut out, float_rect);
                out.push('}');
            }
            CoreCommand::ToggleOrientation {
                window: WindowSubject::Window(window),
            } => {
                out.push_str("{\"op\":\"toggle-orientation\",\"win\":");
                push_json_string(&mut out, &window.0);
                out.push('}');
            }
            CoreCommand::Resize {
                window: WindowSubject::Window(window),
                direction,
                mode,
                press_index,
            } => {
                out.push_str("{\"op\":\"resize\",\"win\":");
                push_json_string(&mut out, &window.0);
                out.push_str(",\"direction\":");
                push_json_string(&mut out, direction.as_wire_str());
                out.push_str(",\"mode\":");
                push_json_string(&mut out, mode.as_wire_str());
                out.push_str(",\"press\":");
                out.push_str(&press_index.to_string());
                out.push('}');
            }
            _ => return Err(snapshot_invalid("command-invalid")),
        },
        _ => {
            unreachable!("current-focus commands encode through the current-focus path")
        }
    }
    Ok(out)
}

/// Canonical encode of one execution-time (`win:{"currentFocus":true}`)
/// v4 command: the identical op shape with the closed current-focus
/// subject. Windowless payloads (never a valid implicit spelling) refuse instead of emitting wrong-subject
/// bytes.
pub(crate) fn encode_implicit_command_v4(command: &WorldCommand) -> Result<String> {
    let mut out = String::new();
    match command {
        WorldCommand::Focus { .. } => {
            out.push_str("{\"op\":\"focus\",\"win\":{\"currentFocus\":true}}");
        }
        WorldCommand::Send {
            target_output,
            target_workspace,
            follow,
            ..
        } => {
            out.push_str("{\"op\":\"send\",\"win\":{\"currentFocus\":true}");
            out.push_str(",\"out\":");
            push_json_string(&mut out, &target_output.0);
            out.push_str(",\"ws\":");
            push_json_string(&mut out, &target_workspace.0);
            out.push_str(",\"follow\":");
            out.push_str(if *follow { "true" } else { "false" });
            out.push('}');
        }
        WorldCommand::SendRelative {
            source,
            delta,
            follow,
            ..
        } => {
            out.push_str("{\"op\":\"send-relative\",\"win\":{\"currentFocus\":true}");
            out.push_str(",\"source\":");
            push_send_source(&mut out, source);
            out.push_str(",\"delta\":");
            out.push_str(&delta.to_string());
            out.push_str(",\"follow\":");
            out.push_str(if *follow { "true" } else { "false" });
            out.push('}');
        }
        WorldCommand::SendNumbered {
            source,
            index,
            follow,
            ..
        } => {
            out.push_str("{\"op\":\"send-numbered\",\"win\":{\"currentFocus\":true}");
            out.push_str(",\"source\":");
            push_send_source(&mut out, source);
            out.push_str(",\"index\":");
            out.push_str(&index.to_string());
            out.push_str(",\"follow\":");
            out.push_str(if *follow { "true" } else { "false" });
            out.push('}');
        }
        WorldCommand::FocusDirectional { direction, .. } => {
            out.push_str("{\"op\":\"focus-directional\",\"win\":{\"currentFocus\":true}");
            out.push_str(",\"direction\":");
            push_json_string(&mut out, direction.as_wire_str());
            out.push('}');
        }
        WorldCommand::MoveDirectional {
            direction,
            same_axis,
            ..
        } => {
            out.push_str("{\"op\":\"move-directional\",\"win\":{\"currentFocus\":true}");
            out.push_str(",\"direction\":");
            push_json_string(&mut out, direction.as_wire_str());
            out.push_str(",\"sameAxis\":");
            push_json_string(&mut out, same_axis.as_wire_str());
            out.push('}');
        }
        WorldCommand::SendDirectional {
            direction, follow, ..
        } => {
            out.push_str("{\"op\":\"send-directional\",\"win\":{\"currentFocus\":true}");
            out.push_str(",\"direction\":");
            push_json_string(&mut out, direction.as_wire_str());
            out.push_str(",\"follow\":");
            out.push_str(if *follow { "true" } else { "false" });
            out.push('}');
        }
        WorldCommand::ToggleMaximize { .. } => {
            out.push_str("{\"op\":\"toggle-maximize\",\"win\":{\"currentFocus\":true}}");
        }
        WorldCommand::SetSticky { value, .. } => {
            out.push_str("{\"op\":\"set-sticky\",\"win\":{\"currentFocus\":true}");
            out.push_str(",\"value\":");
            out.push_str(if *value { "true" } else { "false" });
            out.push('}');
        }
        WorldCommand::ToggleSticky { .. } => {
            out.push_str("{\"op\":\"toggle-sticky\",\"win\":{\"currentFocus\":true}}");
        }
        WorldCommand::SetFullscreen { value, .. } => {
            out.push_str("{\"op\":\"set-fullscreen\",\"win\":{\"currentFocus\":true}");
            out.push_str(",\"value\":");
            out.push_str(if *value { "true" } else { "false" });
            out.push('}');
        }
        WorldCommand::ToggleFullscreen { .. } => {
            out.push_str("{\"op\":\"toggle-fullscreen\",\"win\":{\"currentFocus\":true}}");
        }
        WorldCommand::Operation(core) => match core {
            CoreCommand::ToggleFloat { float_rect, .. } => {
                out.push_str("{\"op\":\"toggle-float\",\"win\":{\"currentFocus\":true}");
                out.push_str(",\"rect\":");
                push_opt_rect(&mut out, float_rect);
                out.push('}');
            }
            CoreCommand::ToggleOrientation { .. } => {
                out.push_str("{\"op\":\"toggle-orientation\",\"win\":{\"currentFocus\":true}}");
            }
            CoreCommand::Resize {
                direction,
                mode,
                press_index,
                ..
            } => {
                out.push_str("{\"op\":\"resize\",\"win\":{\"currentFocus\":true}");
                out.push_str(",\"direction\":");
                push_json_string(&mut out, direction.as_wire_str());
                out.push_str(",\"mode\":");
                push_json_string(&mut out, mode.as_wire_str());
                out.push_str(",\"press\":");
                out.push_str(&press_index.to_string());
                out.push('}');
            }
            _ => return Err(snapshot_invalid("command-invalid")),
        },
        _ => return Err(snapshot_invalid("command-invalid")),
    }
    Ok(out)
}

/// Checked canonical encode of one decoded v4 report: compact JSON in
/// contract table key order that re-decodes to the input. Optional groups
/// ride their carried spellings from the wire metadata; carried attempt
/// rows without their lane, a nonzero clock without its key, a cursor hit
/// or gesture ingress inconsistent with its spelling, mismatched creation
/// receipts, unmergeable held ordinals, and unencodable commands refuse
/// instead of emitting non-wire bytes.
pub fn encode_report_v4(decoded: &DecodedReportV4) -> Result<String> {
    let report = &decoded.report;
    let wire = &decoded.wire;
    if report.command_seq.is_none() != report.command.is_none() {
        return Err(snapshot_invalid("command-pair-invalid"));
    }
    if report.renderer_input.is_some() && report.command.is_none() {
        return Err(snapshot_invalid("command-pair-invalid"));
    }
    match (&report.cursor_hit, wire.cursor_hit) {
        (None, CursorHitWire::Absent | CursorHitWire::Null | CursorHitWire::Empty) => {}
        (Some(_), CursorHitWire::Id) => {}
        _ => return Err(snapshot_invalid("cursor-hit-inconsistent")),
    }
    if report.monotonic_ms != 0 && !wire.monotonic_ms_present {
        return Err(snapshot_invalid("monotonic-inconsistent"));
    }
    match (&report.gesture, wire.gesture_ingress) {
        (None, GestureIngressWire::Absent | GestureIngressWire::Null) => {}
        (Some(_), GestureIngressWire::Present) => {}
        _ => return Err(snapshot_invalid("gesture-ingress-inconsistent")),
    }
    if !report.foreground_known && !report.focused_global.is_empty() {
        return Err(snapshot_invalid("focused-unknown-mismatch"));
    }
    let held_in_lane = |lane: AttemptLaneV4| {
        decoded
            .report
            .held_attempts
            .iter()
            .filter(move |held| held.lane == lane)
            .count()
    };
    if (!report.creation_attempts.is_empty() || held_in_lane(AttemptLaneV4::Creation) > 0)
        && !wire.creation_attempts_present
    {
        return Err(snapshot_invalid("attempt-lane-inconsistent"));
    }
    if decoded.creation_receipts.len() != report.creation_attempts.len() {
        return Err(snapshot_invalid("creation-receipt-mismatch"));
    }
    let mut out = String::new();
    out.push_str("{\"v\":");
    out.push_str(&report.contract_version.to_string());
    out.push_str(",\"adapter\":");
    push_json_string(&mut out, &report.adapter_incarnation);
    out.push_str(",\"gen\":");
    push_json_string(&mut out, &report.core_generation);
    out.push_str(",\"obs\":\"");
    out.push_str(&report.observation_seq.to_string());
    out.push_str("\",\"reqSeq\":\"");
    out.push_str(&report.request_seq.to_string());
    out.push_str("\",\"req\":");
    push_json_string(&mut out, &report.request_id);
    out.push_str(",\"cmdSeq\":");
    match report.command_seq {
        None => out.push_str("null"),
        Some(seq) => {
            out.push('"');
            out.push_str(&seq.to_string());
            out.push('"');
        }
    }
    out.push_str(",\"command\":");
    match &report.command {
        None => out.push_str("null"),
        Some(command) => out.push_str(&encode_command_v4(command)?),
    }
    out.push_str(",\"screens\":[");
    let mut screens = Vec::with_capacity(report.screens.len());
    for screen in &report.screens {
        screens.push(encode_screen_canonical(screen).map_err(|_| snapshot_invalid("nonfinite"))?);
    }
    let residual_ref = decoded.residual.as_deref();
    validate_held_ordinals(
        report.screens.len(),
        report.held_screens.len(),
        report.held_screens.iter().map(|held| held.ordinal),
    )?;
    let mut held_screens = Vec::with_capacity(report.held_screens.len());
    let mut residual_screens = residual_ref
        .map(|r| r.held_screen_fields.as_slice())
        .unwrap_or(&[])
        .iter()
        .peekable();
    for held in &report.held_screens {
        while let Some((ord, _)) = residual_screens.peek() {
            if *ord < held.ordinal {
                residual_screens.next();
            } else {
                break;
            }
        }
        let fields = residual_screens
            .peek()
            .filter(|(ord, _)| *ord == held.ordinal)
            .map(|(_, fields)| fields.as_slice())
            .ok_or_else(|| snapshot_invalid("held-screen-residual-missing"))?;
        residual_screens.next();
        held_screens.push((
            held.ordinal,
            encode_held_screen_canonical(fields).map_err(|_| snapshot_invalid("nonfinite"))?,
        ));
    }
    for (i, row) in merge_lane(screens, held_screens)?.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(row);
    }
    out.push_str("],\"windows\":[");
    let mut windows = Vec::with_capacity(report.windows.len());
    for fact in &report.windows {
        windows.push(encode_window_canonical(fact).map_err(|_| snapshot_invalid("nonfinite"))?);
    }
    validate_held_ordinals(
        report.windows.len(),
        report.held_windows.len(),
        report.held_windows.iter().map(|held| held.ordinal),
    )?;
    let mut held_windows = Vec::with_capacity(report.held_windows.len());
    let mut residual_windows = residual_ref
        .map(|r| r.held_window_fields.as_slice())
        .unwrap_or(&[])
        .iter()
        .peekable();
    for held in &report.held_windows {
        while let Some((ord, _)) = residual_windows.peek() {
            if *ord < held.ordinal {
                residual_windows.next();
            } else {
                break;
            }
        }
        let fields = residual_windows
            .peek()
            .filter(|(ord, _)| *ord == held.ordinal)
            .map(|(_, fields)| fields.as_slice())
            .ok_or_else(|| snapshot_invalid("held-window-residual-missing"))?;
        residual_windows.next();
        held_windows.push((
            held.ordinal,
            encode_held_window_canonical(fields).map_err(|_| snapshot_invalid("nonfinite"))?,
        ));
    }
    for (i, row) in merge_lane(windows, held_windows)?.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(row);
    }
    out.push_str("],\"closed\":[");
    for (i, id) in report.closed.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        push_json_string(&mut out, &id.0);
    }
    out.push_str("],\"native\":[");
    let mut native = Vec::with_capacity(report.native.len());
    for row in &report.native {
        native.push(encode_native_observation_v4(row)?);
    }
    validate_held_ordinals(
        report.native.len(),
        report.held_native.len(),
        report.held_native.iter().map(|held| held.ordinal),
    )?;
    let mut held_native = Vec::with_capacity(report.held_native.len());
    let mut residual_native = residual_ref
        .map(|r| r.held_native_fields.as_slice())
        .unwrap_or(&[])
        .iter()
        .peekable();
    for held in &report.held_native {
        while let Some((ord, _)) = residual_native.peek() {
            if *ord < held.ordinal {
                residual_native.next();
            } else {
                break;
            }
        }
        let fields = residual_native
            .peek()
            .filter(|(ord, _)| *ord == held.ordinal)
            .map(|(_, fields)| fields.as_slice())
            .ok_or_else(|| snapshot_invalid("held-native-residual-missing"))?;
        residual_native.next();
        held_native.push((held.ordinal, encode_held_fields(fields)?));
    }
    for (i, row) in merge_lane(native, held_native)?.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(row);
    }
    out.push_str("],\"focused\":");
    push_json_string(&mut out, &report.focused_global);
    out.push_str(",\"foregroundKnown\":");
    out.push_str(if report.foreground_known {
        "true"
    } else {
        "false"
    });
    out.push_str(",\"focusChanges\":");
    push_focus_changes(&mut out, report.focus_changes.as_ref());
    out.push_str(",\"complete\":");
    out.push_str(if report.inventory_complete {
        "true"
    } else {
        "false"
    });
    out.push_str(",\"gesture\":");
    out.push_str(if report.gesture_barrier {
        "true"
    } else {
        "false"
    });
    out.push_str(",\"cursor\":");
    push_opt_point(&mut out, &report.cursor);
    out.push_str(",\"pointerActivity\":");
    match report.pointer_activity {
        None => out.push_str("null"),
        Some(activity) => {
            out.push('"');
            out.push_str(&activity.to_string());
            out.push('"');
        }
    }
    out.push_str(",\"warpSpent\":");
    match &report.warp_spent {
        None => out.push_str("null"),
        Some(id) => push_json_string(&mut out, id),
    }
    out.push_str(",\"actionForeground\":");
    push_opt_output(&mut out, &report.action_foreground);
    out.push_str(",\"actionCached\":");
    push_opt_output(&mut out, &report.action_cached);
    out.push_str(",\"actionOutputs\":[");
    for (i, output) in report.action_outputs.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        push_json_string(&mut out, &output.0);
    }
    out.push_str("],\"presentation\":");
    match &report.presentation {
        PresentationRowV4::Valid(ingress) => {
            out.push_str(&encode_presentation_ingress_v4(ingress)?);
        }
        PresentationRowV4::Held(_) => {
            let fields = decoded
                .residual
                .as_deref()
                .and_then(|r| r.held_presentation_fields.as_deref())
                .ok_or_else(|| snapshot_invalid("held-presentation-residual-missing"))?;
            out.push_str(&encode_held_fields(fields)?);
        }
    }
    match (&report.cursor_hit, wire.cursor_hit) {
        (None, CursorHitWire::Absent) => {}
        (None, CursorHitWire::Null) => out.push_str(",\"cursorHit\":null"),
        (None, CursorHitWire::Empty) => out.push_str(",\"cursorHit\":\"\""),
        (Some(hit), CursorHitWire::Id) => {
            out.push_str(",\"cursorHit\":");
            push_json_string(&mut out, &hit.0);
        }
        _ => return Err(snapshot_invalid("cursor-hit-inconsistent")),
    }
    if wire.monotonic_ms_present {
        out.push_str(",\"monotonicMs\":\"");
        out.push_str(&report.monotonic_ms.to_string());
        out.push('"');
    }
    let mut residual_attempts = residual_ref
        .map(|r| r.held_attempt_fields.as_slice())
        .unwrap_or(&[])
        .iter()
        .peekable();
    let mut collect_held_attempts =
        |lane: AttemptLaneV4, valid_len: usize| -> Result<Vec<(usize, String)>> {
            let held_count = report
                .held_attempts
                .iter()
                .filter(|held| held.lane == lane)
                .count();
            validate_held_ordinals(
                valid_len,
                held_count,
                report
                    .held_attempts
                    .iter()
                    .filter(|held| held.lane == lane)
                    .map(|held| held.ordinal),
            )?;
            let mut rows = Vec::with_capacity(held_count);
            for held in report.held_attempts.iter().filter(|held| held.lane == lane) {
                while let Some((row_lane, ord, _)) = residual_attempts.peek() {
                    if (*row_lane, *ord) < (lane, held.ordinal) {
                        residual_attempts.next();
                    } else {
                        break;
                    }
                }
                let fields = residual_attempts
                    .peek()
                    .filter(|(row_lane, ord, _)| *row_lane == lane && *ord == held.ordinal)
                    .map(|(_, _, fields)| fields.as_slice())
                    .ok_or_else(|| snapshot_invalid("held-attempt-residual-missing"))?;
                residual_attempts.next();
                rows.push((held.ordinal, encode_held_fields(fields)?));
            }
            Ok(rows)
        };
    emit_attempt_lane(
        &mut out,
        "creationAttempts",
        wire.creation_attempts_present,
        merge_lane(
            report
                .creation_attempts
                .iter()
                .zip(decoded.creation_receipts.iter())
                .map(|(row, receipt)| encode_creation_attempt_v4(row, *receipt))
                .collect::<Result<Vec<_>>>()?,
            collect_held_attempts(AttemptLaneV4::Creation, report.creation_attempts.len())?,
        )?,
    );
    match (&report.gesture, wire.gesture_ingress) {
        (None, GestureIngressWire::Absent) => {}
        (None, GestureIngressWire::Null) => out.push_str(",\"gestureIngress\":null"),
        (Some(ingress), GestureIngressWire::Present) => {
            out.push_str(",\"gestureIngress\":");
            out.push_str(&encode_gesture_ingress_v4(ingress)?);
        }
        _ => return Err(snapshot_invalid("gesture-ingress-inconsistent")),
    }
    if let Some(primary) = &report.primary_output {
        out.push_str(",\"primary\":");
        push_json_string(&mut out, &primary.0);
    }
    out.push_str(",\"intentRecords\":[");
    for (i, record) in report.intent_records.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str("{\"win\":");
        push_json_string(&mut out, &record.win.0);
        out.push_str(",\"data\":");
        push_json_string(&mut out, &record.data);
        out.push('}');
    }
    out.push(']');
    crate::world_property_attempts::encode_property_attempts_v4(
        &mut out,
        report,
        &decoded.property_attempt_order,
        residual_ref
            .map(|r| r.held_attempt_fields.as_slice())
            .unwrap_or(&[]),
    )?;
    out.push_str(",\"focusFeedback\":[");
    for (i, row) in report.focus_feedback.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&encode_focus_feedback(row)?);
    }
    out.push_str("],\"rendererInput\":");
    match &report.renderer_input {
        None => out.push_str("null"),
        Some(input) => out.push_str(&encode_renderer_input(input)?),
    }
    if let Some(feedback) = decoded.roster_feedback() {
        out.push_str(",\"rosterFeedback\":");
        feedback.write(&mut crate::world_reply_sink::StringSink(&mut out))?;
    }
    out.push('}');
    let back = match decode_report_v4(&out) {
        Ok(back) => back,
        Err(_) => return Err(snapshot_invalid("encode-mismatch")),
    };
    if back != *decoded {
        return Err(snapshot_invalid("encode-mismatch"));
    }
    Ok(out)
}

/// Emit one optional attempt lane (`,"lane":[...]`) when the lane was
/// carried, including the empty-array spelling.
pub(crate) fn emit_attempt_lane(out: &mut String, lane: &str, present: bool, rows: Vec<String>) {
    if !present {
        return;
    }
    out.push_str(",\"");
    out.push_str(lane);
    out.push_str("\":[");
    for (i, row) in rows.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(row);
    }
    out.push(']');
}

/// Checked canonical encode of one decoded v4 reply. This is the sole
/// public reply encode: the genuine v4 codec ([`encode_reply_v4`]) with
/// strict v4 shape enforcement. No legacy dual encode.
pub fn encode_reply(decoded: &DecodedReplyV4) -> Result<String> {
    encode_reply_v4(decoded)
}
