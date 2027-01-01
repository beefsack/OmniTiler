//! Legacy command decode, report wire-presence metadata, the decoded
//! report container, and the typed request entry points.

use crate::world_roster_wire::RosterFeedbackWire;
use tiler_core::bounds::is_opaque_id;
use tiler_core::directional::{OutputId, WindowId, WindowSubject, WorkspaceId};
use tiler_core::ids::MAX_GENERATION_LEN;
use tiler_core::world_report::{
    AttemptLaneV4, FocusDirectionalSubject, WorldCommand, WorldReportV4,
};

use super::error::{Result, WorldProtocolError, malformed, unknown_value};
use super::report_v4::decode_report_v4;
use super::rows::decode_detached_ref;
use super::values::{
    as_object, check_keys, decode_send_source, is_generation_text, opt_id_or_null, parse_direction,
    req_bool, req_bounded, req_id, req_str, req_u64_str,
};

pub(crate) fn decode_command(value: &serde_json::Value) -> Result<WorldCommand> {
    let map = as_object(value)?;
    let op = req_str(map, "op")?;
    match op {
        "send" => {
            check_keys(map, &["op", "win", "out", "ws", "follow"])?;
            Ok(WorldCommand::Send {
                window: WindowSubject::Window(WindowId(req_id(map, "win")?)),
                target_output: OutputId(req_id(map, "out")?),
                target_workspace: WorkspaceId(req_id(map, "ws")?),
                follow: req_bool(map, "follow")?,
            })
        }
        "select-workspace" => {
            check_keys(map, &["op", "out", "ws"])?;
            Ok(WorldCommand::SelectWorkspace {
                output: OutputId(req_id(map, "out")?),
                workspace: WorkspaceId(req_id(map, "ws")?),
            })
        }
        "select-numbered" => {
            check_keys(map, &["op", "out", "index"])?;
            let index = map
                .get("index")
                .and_then(serde_json::Value::as_u64)
                .and_then(|v| u8::try_from(v).ok())
                .ok_or_else(malformed)?;
            if !(1..=9).contains(&index) {
                return Err(unknown_value());
            }
            // `null` resolves the output in core from the cursor-first
            // switch target; an opaque id names a genuinely semantic
            // explicit output.
            let output = opt_id_or_null(map, "out")?.map(OutputId);
            Ok(WorldCommand::SelectNumbered { output, index })
        }
        "select-relative" => {
            check_keys(map, &["op", "out", "delta"])?;
            let delta = map
                .get("delta")
                .and_then(serde_json::Value::as_i64)
                .and_then(|v| i32::try_from(v).ok())
                .ok_or_else(malformed)?;
            if delta != -1 && delta != 1 {
                return Err(unknown_value());
            }
            let output = opt_id_or_null(map, "out")?.map(OutputId);
            Ok(WorldCommand::SelectRelative { output, delta })
        }
        "select-previous" => {
            check_keys(map, &["op", "out"])?;
            let output = opt_id_or_null(map, "out")?.map(OutputId);
            Ok(WorldCommand::SelectPrevious { output })
        }
        "select-trailing" => {
            check_keys(map, &["op", "out"])?;
            let output = opt_id_or_null(map, "out")?.map(OutputId);
            Ok(WorldCommand::SelectTrailing { output })
        }
        "select-detached" => {
            check_keys(
                map,
                &[
                    "op",
                    "surface",
                    "renderedGeneration",
                    "renderedRevision",
                    "renderedObservationSeq",
                ],
            )?;
            Ok(WorldCommand::SelectDetached {
                surface: decode_detached_ref(map.get("surface").ok_or_else(malformed)?)?,
                rendered_generation: req_bounded(
                    map,
                    "renderedGeneration",
                    MAX_GENERATION_LEN,
                    is_generation_text,
                )?,
                rendered_revision: req_u64_str(map, "renderedRevision")?,
                rendered_observation_seq: req_u64_str(map, "renderedObservationSeq")?,
            })
        }
        "send-relative" => {
            check_keys(map, &["op", "win", "source", "delta", "follow"])?;
            let delta = map
                .get("delta")
                .and_then(serde_json::Value::as_i64)
                .and_then(|v| i32::try_from(v).ok())
                .ok_or_else(malformed)?;
            if delta != -1 && delta != 1 {
                return Err(unknown_value());
            }
            // The source selects the pre-observation retained home or an
            // explicit output; only the two named implicit fallbacks exist.
            let source = decode_send_source(map, "source")?;
            Ok(WorldCommand::SendRelative {
                window: WindowSubject::Window(WindowId(req_id(map, "win")?)),
                source,
                delta,
                follow: req_bool(map, "follow")?,
            })
        }
        "send-numbered" => {
            check_keys(map, &["op", "win", "source", "index", "follow"])?;
            let index = map
                .get("index")
                .and_then(serde_json::Value::as_u64)
                .and_then(|v| u8::try_from(v).ok())
                .ok_or_else(malformed)?;
            // 0 is the trailing path; 1..=9 are ring positions.
            if index > 9 {
                return Err(unknown_value());
            }
            let source = decode_send_source(map, "source")?;
            Ok(WorldCommand::SendNumbered {
                window: WindowSubject::Window(WindowId(req_id(map, "win")?)),
                source,
                index,
                follow: req_bool(map, "follow")?,
            })
        }
        "set-workspace-tiling" => {
            check_keys(map, &["op", "out", "ws", "tiled"])?;
            Ok(WorldCommand::SetWorkspaceTiling {
                output: OutputId(req_id(map, "out")?),
                workspace: WorkspaceId(req_id(map, "ws")?),
                tiled: req_bool(map, "tiled")?,
            })
        }
        "migrate-workspace" => {
            check_keys(map, &["op", "from", "to", "ws"])?;
            let from = req_id(map, "from")?;
            let to = req_id(map, "to")?;
            if from == to {
                return Err(unknown_value());
            }
            Ok(WorldCommand::MigrateWorkspace {
                source_output: OutputId(from),
                target_output: OutputId(to),
                workspace: WorkspaceId(req_id(map, "ws")?),
            })
        }
        "focus-directional" => {
            check_keys(map, &["op", "win", "direction"])?;
            // Explicit empty `win` is this command's no-focus marker (the
            // core starts from the current workspace/output); every other
            // form still names an opaque subject window.
            let win = req_str(map, "win")?;
            let window = if win.is_empty() {
                FocusDirectionalSubject::NoFocus
            } else if is_opaque_id(win) {
                FocusDirectionalSubject::Window(WindowId(win.to_owned()))
            } else {
                return Err(unknown_value());
            };
            Ok(WorldCommand::FocusDirectional {
                window,
                direction: parse_direction(req_str(map, "direction")?)?,
            })
        }
        "move-directional" => {
            check_keys(map, &["op", "win", "direction", "sameAxis"])?;
            let same_axis =
                tiler_core::directional::SameAxisMove::parse_wire(req_str(map, "sameAxis")?)
                    .ok_or_else(unknown_value)?;
            Ok(WorldCommand::MoveDirectional {
                window: WindowSubject::Window(WindowId(req_id(map, "win")?)),
                direction: parse_direction(req_str(map, "direction")?)?,
                same_axis,
            })
        }
        "send-directional" => {
            check_keys(map, &["op", "win", "direction", "follow"])?;
            Ok(WorldCommand::SendDirectional {
                window: WindowSubject::Window(WindowId(req_id(map, "win")?)),
                direction: parse_direction(req_str(map, "direction")?)?,
                follow: req_bool(map, "follow")?,
            })
        }
        "migrate-directional" => {
            // Direction only: the core resolves the action source and its
            // current view from the neutral report facts. Legacy `from`/`ws`
            // keys are deleted and refuse as unknown fields.
            check_keys(map, &["op", "direction"])?;
            Ok(WorldCommand::MigrateDirectional {
                direction: parse_direction(req_str(map, "direction")?)?,
            })
        }
        "toggle-workspace-tiling" => {
            // `out` and `ws` travel together or not at all: both absent
            // is the implicit active-workspace arm, both present the
            // explicit arm. Mixed presence and null legs refuse
            // (nulls fail the id readers on the explicit arm).
            match (map.contains_key("out"), map.contains_key("ws")) {
                (true, true) => {
                    check_keys(map, &["op", "out", "ws"])?;
                    Ok(WorldCommand::ToggleWorkspaceTiling {
                        output: OutputId(req_id(map, "out")?),
                        workspace: WorkspaceId(req_id(map, "ws")?),
                    })
                }
                (false, false) => {
                    check_keys(map, &["op"])?;
                    Ok(WorldCommand::ToggleActiveWorkspaceTiling)
                }
                _ => Err(malformed()),
            }
        }
        "toggle-maximize" => {
            check_keys(map, &["op", "win"])?;
            Ok(WorldCommand::ToggleMaximize {
                window: WindowSubject::Window(WindowId(req_id(map, "win")?)),
            })
        }
        "set-sticky" => {
            check_keys(map, &["op", "win", "value"])?;
            Ok(WorldCommand::SetSticky {
                window: WindowSubject::Window(WindowId(req_id(map, "win")?)),
                value: req_bool(map, "value")?,
            })
        }
        "toggle-sticky" => {
            check_keys(map, &["op", "win"])?;
            Ok(WorldCommand::ToggleSticky {
                window: WindowSubject::Window(WindowId(req_id(map, "win")?)),
            })
        }
        "set-fullscreen" => {
            check_keys(map, &["op", "win", "value"])?;
            Ok(WorldCommand::SetFullscreen {
                window: WindowSubject::Window(WindowId(req_id(map, "win")?)),
                value: req_bool(map, "value")?,
            })
        }
        "toggle-fullscreen" => {
            check_keys(map, &["op", "win"])?;
            Ok(WorldCommand::ToggleFullscreen {
                window: WindowSubject::Window(WindowId(req_id(map, "win")?)),
            })
        }
        _ => Err(unknown_value()),
    }
}

/// Optional cursor-hit wire spelling (report-level `cursorHit`): the
/// normalized [`WorldReportV4`](tiler_core::world_report::WorldReportV4) `cursor_hit` value stays in the typed report;
/// this records which tolerant spelling carried it. `Absent` means the key
/// was omitted, `Null` an explicit `null`, `Empty` an explicit `""`, and
/// `Id` a validated opaque lifetime. `Absent`/`Null`/`Empty` normalize to
/// `None`; `Id` normalizes to `Some`. The id itself stays in the report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CursorHitWire {
    Absent,
    Null,
    Empty,
    Id,
}

/// Optional gesture-ingress wire presence (report-level `gestureIngress`):
/// `Absent` means the key was omitted, `Null` an explicit `null` (both
/// normalize to `None`), and `Present` a validated object (normalizes to
/// `Some`). The normalized value stays in the typed report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GestureIngressWire {
    Absent,
    Null,
    Present,
}

/// Report-level optional wire metadata: which tolerant spellings the
/// request carried. Normalized values stay in [`WorldReportV4`](tiler_core::world_report::WorldReportV4); this only
/// records presence/spelling so callers can reconstruct the exact carried
/// optional groups. Never influences [`WorldReportV4`](tiler_core::world_report::WorldReportV4) equality, the report
/// digest, or engine input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReportWireOptionals {
    pub cursor_hit: CursorHitWire,
    pub monotonic_ms_present: bool,
    pub creation_attempts_present: bool,
    pub gesture_ingress: GestureIngressWire,
}

/// Decode one JSON world request into the typed core v4 report. This is
/// a typed-only projection of [`decode_report_v4`]: it discards wire metadata
/// (`ReportWireOptionals`, `creation_receipts`) and protocol-owned residual
/// evidence (`WorldReportResidual`). Checked wire routes must use
/// [`decode_request_with_wire`] / [`decode_report_v4`] instead.
pub fn decode_request(json: &str) -> std::result::Result<WorldReportV4, WorldProtocolError> {
    decode_report_v4(json).map(|decoded| decoded.report)
}

/// Decode one JSON world request into the typed core v4 report plus its
/// optional wire metadata. This is the sole public wired report ingress:
/// the genuine v4 codec ([`decode_report_v4`]). No legacy dual decode
/// and no report conversion.
pub fn decode_request_with_wire(
    json: &str,
) -> std::result::Result<DecodedReportV4, WorldProtocolError> {
    decode_report_v4(json)
}

// -- V4 whole-report decoder --
// Genuine v4 codec for the v4 contract (`rendererInput` carried, `views`
// refused, identifiable bad rows held narrowly instead of refusing the
// envelope). Snapshot refusal vocabulary is reused verbatim from the core gate:
// no new error metadata is minted here.

/// V4 world protocol version: `rendererInput` carried, `views` refused,
/// identifiable bad rows held narrowly. Equals [`WORLD_PROTOCOL_VERSION`]:
/// the public contract is v4.
pub const WORLD_PROTOCOL_VERSION_V4: u32 = tiler_core::world_report::WORLD_CONTRACT_VERSION;

/// Per-valid-row creation-receipt wire spelling (lane-level
/// `creationAttempts[].created`): the normalized
/// [`tiler_core::world_report::NativeCreationAttempt::created_native`] value
/// stays in the typed row; this records which tolerant spelling carried it.
/// `Absent` means the key was omitted, `Null` an explicit `null`, `Empty`
/// an explicit `""`, and `Id` a validated opaque lifetime.
/// `Absent`/`Null`/`Empty` normalize to `None`; `Id` normalizes to `Some`.
/// The id itself stays in the row. Held rows keep their raw fields plus
/// ordinal instead, so this vector aligns to the valid creation rows only,
/// in order. Never influences report equality, the digest, or engine input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CreationReceiptWire {
    Absent,
    Null,
    Empty,
    Id,
}

/// Decoded v4 request plus its optional wire metadata.
#[derive(Debug, Clone, PartialEq)]
pub struct DecodedReportV4 {
    pub report: WorldReportV4,
    pub wire: ReportWireOptionals,
    /// Wire kind sequence of `propertyAttempts`, so canonical re-encoding
    /// preserves the exact carried row order across mixed property kinds.
    pub property_attempt_order: Vec<AttemptLaneV4>,
    /// Creation-receipt spellings aligned to [`WorldReportV4::creation_attempts`]
    /// in order (one entry per valid row).
    pub creation_receipts: Vec<CreationReceiptWire>,
    /// Protocol-owned residual evidence: raw held-row fields and shared roster
    /// setter readbacks. Retained for lossless re-encoding, sizing and exact
    /// replay discrimination; absent when neither kind of evidence is carried.
    pub residual: Option<std::sync::Arc<crate::world_report_residual::WorldReportResidual>>,
}

impl DecodedReportV4 {
    /// Checked native setter readbacks and their derived core proofs.
    pub fn roster_feedback(&self) -> Option<&RosterFeedbackWire> {
        self.residual.as_ref()?.roster_feedback.as_ref()
    }
}
