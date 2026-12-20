//! JSON DTO codec for the world report/reply boundary (D1-D5).
//!
//! Structured request/reply mapping between the JSON transport and the
//! typed core contract in [`tiler_core::world_report`]. The KDE
//! adapter calls this through the planner service; no D-Bus, KWin, or
//! platform imports live here.
//!
//! Wire rules:
//! - Every `u64` counter (`obs`, `reqSeq`, `cmdSeq`, reply `rev`, effect
//!   `rev`, hover `rev`) is a bounded canonical decimal STRING, never a
//!   JSON number: JavaScript `Number` loses precision past 2^53, and JSON
//!   numbers decode as `f64`. A JSON number where a counter belongs
//!   refuses as `unknown-value`. Small `i32` geometry/gap values stay JSON
//!   numbers with exact integer/range checks.
//! - Unknown object fields refuse (`unknown-field`); unknown enum tokens
//!   refuse (`unknown-value`). `null` appears only where documented
//!   (`cmdSeq`/`command` pairing, nullable rects/hovers, empty-string
//!   optional ids in replies).
//! - Bounds mirror the core budget: 4 MiB request AND reply. The service
//!   enforces byte length before decoding and after encoding; the core
//!   enforces its structural estimate plus the exact canonical encoding
//!   before commit. [`encode_reply_v4`] is checked independently: core byte count,
//!   roundtrips, and immutable literal bytes lock the canonical v4 encoding,
//!   so the core commit gate and this transport gate cannot differ. No second writer.
//!
//! Request shape (v4): the sole public ingress is [`decode_request`] /
//! [`decode_request_with_wire`] through [`decode_report_v4`]; see that
//! function for the exact required/optional envelope keys (v4 carries
//! `rendererInput`, refuses `views`, holds identifiable bad rows narrowly).
//! Window rows carry normalized native v4 facts, never adapter verdicts:
//! retired membership verdict keys hold the identifiable row fail-closed.
//! Attempt lanes carry mechanical write/readback facts only; the core owns
//! every verdict. No legacy shapes remain: v4 is the sole wire shape.
//!
//! Reply keys are exactly the core canonical reply encoding (`v`, `adapter`,
//! `gen`, `req`, `obs`/`rev` as decimal strings, `ready`, `consumed`,
//! `scopes`, `workspaces`, `outputs`, `windows`, `transfers`, `effects`,
//! `focusRequest`, `dragPreview`: null or the retained active drag-preview
//! overlay state `{"id","rev","domainOut","domainWs","sourceOut","sourceWs","rect","hover","win"}`,
//! plus `gestureSettled`:
//! null or the retained latest `{"id":"N","committed":B}` terminal
//! incorporated in this generation (never cleared by commandless or
//! consumed/stale replays), plus `operationSettled`: [] or one
//! `{"op","win","outcome","cause"}` object per retired retained operation
//! (directional maximize-clear verdict or explicit float-placement verdict:
//! original op/window/outcome; a clear continuation means the intent
//! resumed, never that the final frame arrived; only `float-frame-proven`
//! means native observation confirmed the float target), plus
//! `nativeCreations`: [] or one `{"op","ws","out"}` object per outstanding
//! core-owned native creation authorization (capability-gated, at most once
//! per op), plus
//! `warpRequest`: null or the one retained
//! `{"id","target","rev","out","ws","point","pointerBaseline"}` cursor-warp
//! request (cross-output focus only; frozen at mint, retained until spent,
//! superseded, or canceled), plus `presentation`: the uniform
//! border/underlay/pager presentation (`foreground` token, required `rev`
//! issuing label, `border` shape, `underlay` found/hidden shape, `pager`
//! content), plus `diagnostics`: []
//! or one `{"scope","row","id","kind"}` object per held identifiable row
//! (a missing `id` encodes as JSON null, never the empty string).
//! Bootstrap/discovery replies reuse the same shape with `ready:false` and
//! empty sections. Bounded errors reuse
//! `{v:4,outcome:"rejected",kind,message,gen}`.

mod encode;
mod error;
mod presentation;
mod reply_v4;
mod report_rows;
mod report_v4;
mod request;
mod rows;
mod values;

#[cfg(test)]
mod tests;

pub use crate::world_property_attempts::{
    decode_member_attempt, decode_state_attempt, decode_view_attempt,
};
pub use crate::world_reply_write::{count_reply_v4, write_reply_v4, write_reply_v4_into};
pub use crate::world_report_rows::{
    encode_held_screen_canonical, encode_held_window_canonical, encode_screen_canonical,
    encode_window_canonical,
};
pub use tiler_core::world_engine::{WorldEngine, WorldOutcome};

pub use encode::{encode_reply, encode_reply_v4, encode_report_v4};
pub use error::{
    WORLD_MAX_REPLY_BYTES, WORLD_MAX_REQUEST_BYTES, WORLD_PROTOCOL_VERSION, WorldProtocolError,
    encode_error,
};
pub use presentation::{
    decode_border_presentation_v4, decode_border_presentation_v4_str, decode_frame_witness,
    decode_frame_witness_str, decode_pager_frame_v4, decode_pager_frame_v4_str,
    decode_presentation_ingress_v4, decode_presentation_ingress_v4_str, decode_render_target,
    decode_renderer_input, decode_renderer_input_str, encode_border_presentation_v4,
    encode_frame_witness, encode_pager_frame_v4, encode_presentation_ingress_v4,
    encode_render_target, encode_renderer_input,
};
pub use reply_v4::{DecodedReplyV4, decode_reply_v4, decode_reply_v4_for_host};
pub use report_v4::{
    decode_command_value_v4, decode_inline_entry_v4, decode_queue_entry_proof_v4, decode_report_v4,
    decode_report_v4_for_host, decode_report_v4_map, decode_report_v4_map_with_context,
};
pub use request::{
    CreationReceiptWire, CursorHitWire, DecodedReportV4, GestureIngressWire, ReportWireOptionals,
    WORLD_PROTOCOL_VERSION_V4, decode_request, decode_request_with_wire,
};
pub use values::{decode_authority_scope, is_valid_adapter_id, is_valid_request_id};

pub(crate) use encode::{
    encode_held_fields, push_opt_u32, push_opt_view_ref, push_opt_workspace_ref,
    push_visibility_sample,
};
pub(crate) use error::{
    KIND_SNAPSHOT, Result, malformed, reply_snapshot, snapshot_invalid, unknown_value,
};
pub(crate) use reply_v4::decode_focus_request;
pub(crate) use report_rows::{attempt_hold_scope, attempt_identity, held_attempt_row};
pub(crate) use rows::{
    decode_visibility_sample, opt_bool_or_null, opt_u32_or_null, opt_view_ref_or_null,
    opt_workspace_ref_or_null, reorder_visibility_sample,
};
pub(crate) use values::{
    as_object, check_keys, check_keys_with_optional, is_correlation_text, is_generation_text,
    opt_rect_or_null, parse_frame_setter, parse_u64_decimal, push_json_string, push_opt_bool,
    push_opt_rect, push_rect, req_bool, req_id, req_rect_value, req_str, req_u64_str,
};
