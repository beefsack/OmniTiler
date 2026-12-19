//! GN5 GNOME lock-screen lifecycle codecs (closed `DiscoverWorld` arms).
//!
//! These records ride the discovery method next to handshake and
//! settings; they are not new D-Bus methods and not alternate handshake
//! shapes. The broker owns dispatch and session state: this module is
//! pure DTO codecs only and never calls the world engine. Fixed
//! declarations reuse the handshake identity/capability parser and
//! encoder from [`crate::connection_protocol`].
//!
//! Arms are closed and distinct: a hint (`suspend-for-lock` / `reset`)
//! is acknowledged by `lifecycle-reply` echoing the retired binding,
//! while a resume request is answered by the `resume-reply` grant
//! binding a fresh generation with `ready` literally `false`. The
//! grant selects no workspace and authorises no native write.
//!
//! Refusals reuse the existing envelopes. `resume-unavailable` is the
//! five-key setup refusal with empty `gen`; `resume-proof-failed` is
//! the bound (capture-lane) refusal; `lifecycle-unavailable` may ride
//! either envelope, in the refusal envelope of the route whose
//! operation is phase-blocked. Cross-envelope tokens refuse.

use std::collections::HashSet;

use serde_json::{Map, Value};
use tiler_core::connection::{ApplicationIdentity, HostCapabilities};
use tiler_core::ids::NativeWorkspaceId;

use crate::connection_protocol::{
    CodecError, MAX_MESSAGE, MAX_METADATA_TEXT, boolean, counter, decode_application_identity,
    decode_host_capabilities, encode_application_identity_json, encode_host_capabilities_json,
    encode_json_string, exact, object, parse_strict_json, strv, valid_gen, valid_id,
};

/// Physical workspace bound shared by the resume `workspaceCount` and
/// the grant `nativeRoster` (contract: 1..=256 including the spare).
pub const MAX_LIFECYCLE_WORKSPACES: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LifecycleHintKind {
    SuspendForLock,
    Reset,
}

impl LifecycleHintKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SuspendForLock => "suspend-for-lock",
            Self::Reset => "reset",
        }
    }
}

/// Suspend-or-reset hint identifying the retiring binding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LifecycleHint {
    pub kind: LifecycleHintKind,
    pub adapter: String,
    pub request: String,
    pub generation: String,
}

/// Resume request from the new enable lifetime, carrying the fixed
/// handshake declarations plus the physical workspace count.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumeRequest {
    pub adapter: String,
    pub request: String,
    pub application_identity: ApplicationIdentity,
    pub capabilities: HostCapabilities,
    pub workspace_count: u32,
}

/// Hint acknowledgement echoing the accepted hint correlation and the
/// retired generation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LifecycleReply {
    pub adapter: String,
    pub request: String,
    pub generation: String,
}

/// Resume grant binding a fresh generation. `ready` is literally
/// `false`; the counters are quoted canonical decimals and bind no
/// freshness proof of their own.
#[derive(Debug, Clone, PartialEq)]
pub struct ResumeReply {
    pub adapter: String,
    pub request: String,
    pub generation: String,
    pub ready: bool,
    pub source_floor: u64,
    pub clock: u64,
    pub settings_rev: u64,
    pub native_roster: Vec<NativeWorkspaceId>,
}

/// Broker refusal tokens for the lifecycle arms.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LifecycleErrorKind {
    ResumeUnavailable,
    ResumeProofFailed,
    LifecycleUnavailable,
}

impl LifecycleErrorKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ResumeUnavailable => "resume-unavailable",
            Self::ResumeProofFailed => "resume-proof-failed",
            Self::LifecycleUnavailable => "lifecycle-unavailable",
        }
    }

    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "resume-unavailable" => Self::ResumeUnavailable,
            "resume-proof-failed" => Self::ResumeProofFailed,
            "lifecycle-unavailable" => Self::LifecycleUnavailable,
            _ => return None,
        })
    }
}

/// Five-key setup refusal (`DiscoverWorld` route). `message` rides
/// verbatim on decode; the encoder fixes it to the kind token exactly
/// like [`crate::connection_protocol::encode_error`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LifecycleSetupError {
    pub kind: LifecycleErrorKind,
    pub message: String,
    pub generation: String,
}

/// Bound ten-key refusal (capture route): the setup body plus the
/// broker-bound `source`/`nativeInvalid`/`clock` and null gesture
/// associations, mirroring the existing bound rejection envelope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LifecycleBoundError {
    pub kind: LifecycleErrorKind,
    pub message: String,
    pub generation: String,
    pub source: String,
    pub native_invalid: u64,
    pub clock: u64,
}

fn adapter_request(m: &Map<String, Value>) -> Result<(String, String), CodecError> {
    let adapter = strv(&m["adapter"])?.to_owned();
    let request = strv(&m["req"])?.to_owned();
    if !valid_id(&adapter) || !valid_id(&request) {
        return Err(CodecError("id"));
    }
    Ok((adapter, request))
}

fn generation(m: &Map<String, Value>) -> Result<String, CodecError> {
    let generation = strv(&m["gen"])?.to_owned();
    if !valid_gen(&generation) {
        return Err(CodecError("generation"));
    }
    Ok(generation)
}

fn version_ok(m: &Map<String, Value>) -> Result<(), CodecError> {
    if m["v"].as_u64() != Some(4) {
        return Err(CodecError("version"));
    }
    Ok(())
}

pub fn decode_lifecycle_hint(input: &str) -> Result<LifecycleHint, CodecError> {
    let v = parse_strict_json(input)?;
    exact(&v, &["type", "v", "adapter", "req", "gen"])?;
    let m = object(&v)?;
    let kind = match strv(&m["type"])? {
        "suspend-for-lock" => LifecycleHintKind::SuspendForLock,
        "reset" => LifecycleHintKind::Reset,
        _ => return Err(CodecError("version")),
    };
    version_ok(m)?;
    let (adapter, request) = adapter_request(m)?;
    Ok(LifecycleHint {
        kind,
        adapter,
        request,
        generation: generation(m)?,
    })
}

pub fn encode_lifecycle_hint(v: &LifecycleHint) -> Result<String, CodecError> {
    if !valid_id(&v.adapter) || !valid_id(&v.request) || !valid_gen(&v.generation) {
        return Err(CodecError("identity"));
    }
    let out = format!(
        "{{\"type\":{},\"v\":4,\"adapter\":{},\"req\":{},\"gen\":{}}}",
        encode_json_string(v.kind.as_str()),
        encode_json_string(&v.adapter),
        encode_json_string(&v.request),
        encode_json_string(&v.generation)
    );
    decode_lifecycle_hint(&out)?;
    Ok(out)
}

pub fn decode_resume_request(input: &str) -> Result<ResumeRequest, CodecError> {
    let v = parse_strict_json(input)?;
    exact(
        &v,
        &[
            "type",
            "v",
            "adapter",
            "req",
            "applicationIdentity",
            "capabilities",
            "workspaceCount",
        ],
    )?;
    let m = object(&v)?;
    if strv(&m["type"])? != "resume" {
        return Err(CodecError("version"));
    }
    version_ok(m)?;
    let (adapter, request) = adapter_request(m)?;
    let application_identity = decode_application_identity(&m["applicationIdentity"])?;
    let capabilities = decode_host_capabilities(&m["capabilities"], &application_identity)?;
    let count = m["workspaceCount"]
        .as_u64()
        .ok_or(CodecError("workspace-count"))?;
    if count == 0 || count > MAX_LIFECYCLE_WORKSPACES as u64 {
        return Err(CodecError("workspace-count"));
    }
    Ok(ResumeRequest {
        adapter,
        request,
        application_identity,
        capabilities,
        workspace_count: count as u32,
    })
}

pub fn encode_resume_request(v: &ResumeRequest) -> Result<String, CodecError> {
    if !valid_id(&v.adapter) || !valid_id(&v.request) {
        return Err(CodecError("identity"));
    }
    if v.workspace_count == 0 || v.workspace_count as usize > MAX_LIFECYCLE_WORKSPACES {
        return Err(CodecError("workspace-count"));
    }
    let out = format!(
        "{{\"type\":\"resume\",\"v\":4,\"adapter\":{},\"req\":{},\"applicationIdentity\":{},\"capabilities\":{},\"workspaceCount\":{}}}",
        encode_json_string(&v.adapter),
        encode_json_string(&v.request),
        encode_application_identity_json(&v.application_identity),
        encode_host_capabilities_json(&v.capabilities),
        v.workspace_count
    );
    if out.len() > MAX_MESSAGE {
        return Err(CodecError("oversized"));
    }
    decode_resume_request(&out)?;
    Ok(out)
}

pub fn decode_lifecycle_reply(input: &str) -> Result<LifecycleReply, CodecError> {
    let v = parse_strict_json(input)?;
    exact(&v, &["type", "v", "adapter", "req", "gen"])?;
    let m = object(&v)?;
    if strv(&m["type"])? != "lifecycle-reply" {
        return Err(CodecError("version"));
    }
    version_ok(m)?;
    let (adapter, request) = adapter_request(m)?;
    Ok(LifecycleReply {
        adapter,
        request,
        generation: generation(m)?,
    })
}

pub fn encode_lifecycle_reply(v: &LifecycleReply) -> Result<String, CodecError> {
    if !valid_id(&v.adapter) || !valid_id(&v.request) || !valid_gen(&v.generation) {
        return Err(CodecError("identity"));
    }
    let out = format!(
        "{{\"type\":\"lifecycle-reply\",\"v\":4,\"adapter\":{},\"req\":{},\"gen\":{}}}",
        encode_json_string(&v.adapter),
        encode_json_string(&v.request),
        encode_json_string(&v.generation)
    );
    decode_lifecycle_reply(&out)?;
    Ok(out)
}

fn decode_native_roster(v: &Value) -> Result<Vec<NativeWorkspaceId>, CodecError> {
    let entries = v.as_array().ok_or(CodecError("type"))?;
    if entries.is_empty() || entries.len() > MAX_LIFECYCLE_WORKSPACES {
        return Err(CodecError("roster"));
    }
    let mut seen = HashSet::new();
    let mut roster = Vec::with_capacity(entries.len());
    for entry in entries {
        let text = strv(entry)?;
        let id = NativeWorkspaceId::parse(text).ok_or(CodecError("roster-id"))?;
        if !seen.insert(text.to_owned()) {
            return Err(CodecError("roster-duplicate"));
        }
        roster.push(id);
    }
    Ok(roster)
}

pub fn decode_resume_reply(input: &str) -> Result<ResumeReply, CodecError> {
    let v = parse_strict_json(input)?;
    exact(
        &v,
        &[
            "type",
            "v",
            "adapter",
            "req",
            "gen",
            "ready",
            "sourceFloor",
            "clock",
            "settingsRev",
            "nativeRoster",
        ],
    )?;
    let m = object(&v)?;
    if strv(&m["type"])? != "resume-reply" {
        return Err(CodecError("version"));
    }
    version_ok(m)?;
    let (adapter, request) = adapter_request(m)?;
    let generation = generation(m)?;
    let ready = boolean(&m["ready"])?;
    if ready {
        return Err(CodecError("ready"));
    }
    Ok(ResumeReply {
        adapter,
        request,
        generation,
        ready,
        source_floor: counter(strv(&m["sourceFloor"])?)?,
        clock: counter(strv(&m["clock"])?)?,
        settings_rev: counter(strv(&m["settingsRev"])?)?,
        native_roster: decode_native_roster(&m["nativeRoster"])?,
    })
}

pub fn encode_resume_reply(v: &ResumeReply) -> Result<String, CodecError> {
    if !valid_id(&v.adapter) || !valid_id(&v.request) || !valid_gen(&v.generation) {
        return Err(CodecError("identity"));
    }
    if v.ready {
        return Err(CodecError("ready"));
    }
    if v.native_roster.is_empty() || v.native_roster.len() > MAX_LIFECYCLE_WORKSPACES {
        return Err(CodecError("roster"));
    }
    let mut seen = HashSet::new();
    for id in &v.native_roster {
        if !seen.insert(id.as_str()) {
            return Err(CodecError("roster-duplicate"));
        }
    }
    let roster = v
        .native_roster
        .iter()
        .map(|id| encode_json_string(id.as_str()))
        .collect::<Vec<_>>()
        .join(",");
    let out = format!(
        "{{\"type\":\"resume-reply\",\"v\":4,\"adapter\":{},\"req\":{},\"gen\":{},\"ready\":false,\"sourceFloor\":{},\"clock\":{},\"settingsRev\":{},\"nativeRoster\":[{}]}}",
        encode_json_string(&v.adapter),
        encode_json_string(&v.request),
        encode_json_string(&v.generation),
        encode_json_string(&v.source_floor.to_string()),
        encode_json_string(&v.clock.to_string()),
        encode_json_string(&v.settings_rev.to_string()),
        roster
    );
    decode_resume_reply(&out)?;
    Ok(out)
}

pub fn decode_lifecycle_setup_error(input: &str) -> Result<LifecycleSetupError, CodecError> {
    let v = parse_strict_json(input)?;
    exact(&v, &["v", "outcome", "kind", "message", "gen"])?;
    let m = object(&v)?;
    if m["v"].as_u64() != Some(4) || strv(&m["outcome"])? != "rejected" {
        return Err(CodecError("version/outcome"));
    }
    let kind = LifecycleErrorKind::parse(strv(&m["kind"])?).ok_or(CodecError("kind"))?;
    if kind == LifecycleErrorKind::ResumeProofFailed {
        return Err(CodecError("error-arm"));
    }
    let message = strv(&m["message"])?;
    let generation = strv(&m["gen"])?;
    if message.len() > MAX_METADATA_TEXT
        || generation.len() > 64
        || (!generation.is_empty() && !valid_gen(generation))
    {
        return Err(CodecError("error-bounds"));
    }
    if kind == LifecycleErrorKind::ResumeUnavailable && !generation.is_empty() {
        return Err(CodecError("error-arm"));
    }
    Ok(LifecycleSetupError {
        kind,
        message: message.to_owned(),
        generation: generation.to_owned(),
    })
}

pub fn encode_lifecycle_setup_error(
    kind: LifecycleErrorKind,
    generation: &str,
) -> Result<String, CodecError> {
    if kind == LifecycleErrorKind::ResumeProofFailed {
        return Err(CodecError("error-arm"));
    }
    if kind == LifecycleErrorKind::ResumeUnavailable && !generation.is_empty() {
        return Err(CodecError("error-arm"));
    }
    if generation.len() > 64 || (!generation.is_empty() && !valid_gen(generation)) {
        return Err(CodecError("error-bounds"));
    }
    let out = format!(
        "{{\"v\":4,\"outcome\":\"rejected\",\"kind\":{},\"message\":{},\"gen\":{}}}",
        encode_json_string(kind.as_str()),
        encode_json_string(kind.as_str()),
        encode_json_string(generation)
    );
    decode_lifecycle_setup_error(&out)?;
    Ok(out)
}

pub fn decode_lifecycle_bound_error(input: &str) -> Result<LifecycleBoundError, CodecError> {
    let v = parse_strict_json(input)?;
    exact(
        &v,
        &[
            "v",
            "outcome",
            "kind",
            "message",
            "gen",
            "source",
            "nativeInvalid",
            "clock",
            "gestureAssoc",
            "gestureSettledAssoc",
        ],
    )?;
    let m = object(&v)?;
    if m["v"].as_u64() != Some(4) || strv(&m["outcome"])? != "rejected" {
        return Err(CodecError("version/outcome"));
    }
    let kind = LifecycleErrorKind::parse(strv(&m["kind"])?).ok_or(CodecError("kind"))?;
    if kind == LifecycleErrorKind::ResumeUnavailable {
        return Err(CodecError("error-arm"));
    }
    let message = strv(&m["message"])?;
    let generation = strv(&m["gen"])?;
    let source = strv(&m["source"])?;
    if message.len() > MAX_METADATA_TEXT
        || !valid_gen(generation)
        || (!source.is_empty() && !valid_id(source))
    {
        return Err(CodecError("error-bounds"));
    }
    if !m["gestureAssoc"].is_null() || !m["gestureSettledAssoc"].is_null() {
        return Err(CodecError("error-assoc"));
    }
    Ok(LifecycleBoundError {
        kind,
        message: message.to_owned(),
        generation: generation.to_owned(),
        source: source.to_owned(),
        native_invalid: counter(strv(&m["nativeInvalid"])?)?,
        clock: counter(strv(&m["clock"])?)?,
    })
}

pub fn encode_lifecycle_bound_error(v: &LifecycleBoundError) -> Result<String, CodecError> {
    if v.kind == LifecycleErrorKind::ResumeUnavailable {
        return Err(CodecError("error-arm"));
    }
    if v.message.len() > MAX_METADATA_TEXT
        || !valid_gen(&v.generation)
        || (!v.source.is_empty() && !valid_id(&v.source))
    {
        return Err(CodecError("error-bounds"));
    }
    let out = format!(
        "{{\"v\":4,\"outcome\":\"rejected\",\"kind\":{},\"message\":{},\"gen\":{},\"source\":{},\"nativeInvalid\":{},\"clock\":{},\"gestureAssoc\":null,\"gestureSettledAssoc\":null}}",
        encode_json_string(v.kind.as_str()),
        encode_json_string(&v.message),
        encode_json_string(&v.generation),
        encode_json_string(&v.source),
        encode_json_string(&v.native_invalid.to_string()),
        encode_json_string(&v.clock.to_string())
    );
    decode_lifecycle_bound_error(&out)?;
    Ok(out)
}
