//! Broker regressions, split by subject beside their production siblings.
//!
//! Rust resolves one module to one file, so the subject fragments are pulled
//! in with `include!` rather than declared as child modules: every historical
//! `world_broker::tests::<name>` path stays exactly stable.

use std::collections::VecDeque;

use tiler_log::Level;
use tiler_protocol::world_protocol::{
    WORLD_MAX_REPLY_BYTES, WORLD_MAX_REQUEST_BYTES, WorldOutcome, decode_command_value_v4,
    decode_report_v4_map, decode_request,
};
use tiler_protocol::world_reply_write::{BrokerReplyBind, write_cached_projection_v4};

use crate::host::Host;

use super::capture::{gate_decoded_attempts_by_clock, prepare_capture_reply_checked};
use super::presentation::{
    CarriedPreview, drag_preview_of, preview_suspended_by_presentation, project_read, project_reply,
};
use super::state::{BROKER_KEYS, QueuedCommand, Settlement, valid_sender};
use super::wire::{
    ParsedCapture, compact_json_exceeds_limit, json_string, map_protocol_reply_error,
    parse_capture_envelope, parse_queue_request, parse_take_request, take_settlement_reply,
};
use super::*;

fn handshake_message(adapter: &str, req: &str) -> String {
    format!(
        "{{\"type\":\"handshake\",\"v\":4,\"adapter\":\"{adapter}\",\"req\":\"{req}\",\
          \"applicationIdentity\":{{\"appId\":null,\"executable\":\"/usr/bin/kwin\",\
          \"processId\":\"pid-own-1\"}},\
          \"capabilities\":{{\"hostOwned\":false,\"equalCount\":false,\"sharedNativeRoster\":false,\"birthClear\":false,\
          \"nativeSelectorScope\":\"per-output\",\"windowSuppression\":false,\
          \"maximize\":false,\"fullscreen\":false,\"nativeSticky\":false,\"above\":false,\
          \"warp\":false,\"tiledFloatTransfer\":false,\"unavailableFacts\":[],\"detachedFullscreenView\":false,\"nonOverlayPager\":false,\"nativeDynamicRoster\":false,\"stateNeutralSuppression\":false,\"levelTriggeredVisibility\":false,\"clearFocus\":false,\"attachedModalDialogs\":false}}}}"
    )
}

fn settings_message(adapter: &str, generation: &str, req: &str) -> String {
    format!(
        "{{\"type\":\"settings\",\"v\":4,\"adapter\":\"{adapter}\",\"gen\":\"{generation}\",\
          \"req\":\"{req}\",\"rev\":\"1\",\"values\":{{}}}}"
    )
}

fn bound_test_broker() -> (WorldBroker, &'static str, String) {
    bound_test_broker_with_host(Host::default())
}

fn bound_test_broker_with_host(host: Host) -> (WorldBroker, &'static str, String) {
    let mut broker = WorldBroker::with_host(host);
    let adapter = "kwin-stamp-gate-1";
    let hs = format!(
        "{{\"type\":\"handshake\",\"v\":4,\"adapter\":\"{adapter}\",\"req\":\"hs-1\",\
          \"applicationIdentity\":{{\"appId\":null,\"executable\":\"/usr/bin/kwin\",\
          \"processId\":\"pid-own-1\"}},\
          \"capabilities\":{{\"hostOwned\":false,\"equalCount\":false,\"sharedNativeRoster\":false,\"birthClear\":false,\
          \"nativeSelectorScope\":\"per-output\",\"windowSuppression\":false,\
          \"maximize\":true,\"fullscreen\":true,\"nativeSticky\":true,\"above\":false,\
          \"warp\":false,\"tiledFloatTransfer\":false,\"unavailableFacts\":[],\"detachedFullscreenView\":false,\"nonOverlayPager\":false,\"nativeDynamicRoster\":false,\"stateNeutralSuppression\":false,\"levelTriggeredVisibility\":false,\"clearFocus\":false,\"attachedModalDialogs\":false}}}}"
    );
    let _ = broker.discover_connection(&hs).expect("handshake");
    let generation = broker.generation().to_owned();
    let _ = broker
        .discover_connection(&settings_message(adapter, &generation, "set-1"))
        .expect("settings");
    (broker, adapter, generation)
}

fn test_window_json(win: &str) -> String {
    format!(
        "{{\"win\":\"{win}\",\"out\":\"DP-1\",\"rect\":[0,0,200,200],\
        \"fullscreen\":false,\"maximized\":false,\"sticky\":false,\"minimized\":false,\
        \"hints\":{{\"minW\":null,\"minH\":null,\"maxW\":null,\"maxH\":null}},\
        \"hostHidden\":false,\"privileged\":false,\"managed\":true,\"acceptsInput\":true,\
        \"activationInhibited\":false,\"toolWindow\":false,\"owned\":false,\"transient\":false,\
        \"modal\":false,\"resizable\":true,\"above\":false,\"below\":false,\"owner\":null,\
        \"parent\":null,\"role\":null,\"appId\":null,\"executable\":null,\
        \"processId\":\"pid-foreign-1\",\"class\":\"Synthetic\",\"title\":null,\
        \"type\":\"normal\",\"activationPolicy\":\"regular\",\"layer\":0,\"shellSurface\":false,\
        \"fullscreenOwner\":null,\"fullscreenExitable\":null,\"suppressionAvailable\":null,\
        \"visibility\":{{\"visible\":true,\"suppressionOwned\":null}},\"detachedSurface\":null,\"homeSeed\":null}}"
    )
}

fn bound_capture_env(
    adapter: &str,
    generation: &str,
    source_seq: u64,
    property_attempts_json: &str,
) -> String {
    let win_a = test_window_json("win-a");
    let win_b = test_window_json("win-b");
    let inner = format!(
        "{{\"screens\":[{{\"out\":\"DP-1\",\"full\":[0,0,1920,1080],\
        \"work\":[0,0,1920,1040],\"complete\":true,\"scale\":1,\
        \"identity\":{{\"manufacturer\":null,\"model\":null,\"serial\":null,\"connector\":null}}}}],\
        \"windows\":[{win_a},{win_b}],\"closed\":[],\"native\":[],\"focused\":\"win-a\",\"foregroundKnown\":true,\
        \"complete\":true,\"gesture\":false,\"cursor\":null,\"pointerActivity\":null,\"warpSpent\":null,\"actionForeground\":null,\
        \"actionCached\":null,\"actionOutputs\":[\"DP-1\"],\
        \"presentation\":{{\"foreground\":\"\",\"minimized\":false,\"maximized\":false,\
        \"fullscreen\":false,\"hostHidden\":false,\"hiddenWorkspace\":false,\"frame\":null,\
        \"chordHeld\":false,\"moveWindow\":\"\",\"pagerOrder\":[\"win-a\",\"win-b\"],\
        \"pagerFrames\":[{{\"win\":\"win-a\",\"live\":[0,0,200,200]}},{{\"win\":\"win-b\",\"live\":[0,0,200,200]}}],\
        \"witness\":null,\"foregroundOut\":null}},\
        \"intentRecords\":[],\"propertyAttempts\":{property_attempts_json},\"focusFeedback\":[],\
        \"focusChanges\":null,\"rendererInput\":null,\
        \"gestureIngress\":null,\"nativeGesture\":null,\"cursorWindow\":null,\"nativeInvalidWitness\":null}}"
    );
    format!(
        "{{\"v\":4,\"adapter\":\"{adapter}\",\"gen\":\"{generation}\",\
        \"source\":\"src-{source_seq}-t\",\"sourceSeq\":\"{source_seq}\",\"nativeInvalid\":\"{source_seq}\",\
        \"report\":{inner}}}"
    )
}

fn with_inline_commands(base: String, inline_json: &str) -> String {
    let end = base.rfind('}').expect("outer capture object close");
    let mut out = base;
    out.insert_str(end, &format!(",\"inlineCommands\":{inline_json}"));
    out
}

fn focus_command(win: &str) -> tiler_core::world_report::WorldCommand {
    decode_command_value_v4(&serde_json::json!({"op":"focus","win":win}))
        .expect("focus command decodes")
}

fn build_overflow_settings_request(
    adapter: &str,
    generation: &str,
    req: &str,
    rev: &str,
    unknown_key_count: usize,
    extra_pairs: &[(&str, &str)],
) -> String {
    let mut out = format!(
        "{{\"type\":\"settings\",\"v\":4,\"adapter\":\"{adapter}\",\"gen\":\"{generation}\",\"req\":\"{req}\",\"rev\":\"{rev}\",\"values\":{{"
    );
    let mut first = true;
    for &(k, v) in extra_pairs {
        if !first {
            out.push(',');
        }
        first = false;
        out.push_str(&format!("\"{k}\":{v}"));
    }
    for i in 0..unknown_key_count {
        if !first {
            out.push(',');
        }
        first = false;
        out.push_str(&format!("\"u{i:05}\":0"));
    }
    out.push_str("}}");
    out
}

include!("discovery_tests.rs");
include!("capture_tests.rs");
include!("command_tests.rs");
include!("presentation_tests.rs");
