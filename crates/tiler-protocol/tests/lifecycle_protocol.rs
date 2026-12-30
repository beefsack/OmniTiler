//! GN5 lock-lifecycle codec fixtures (`test-fixtures/world-wire/v4-active`):
//! closed DiscoverWorld arms round-trip byte-exactly or refuse, typed
//! producers match the canonical witnesses, and cross-arm /
//! cross-envelope records refuse. Offline only.

use std::fs;
use std::path::PathBuf;

use serde_json::Value;
use tiler_core::connection::{ApplicationIdentity, HostCapabilities, NativeSelectorScope};
use tiler_core::ids::NativeWorkspaceId;
use tiler_protocol::connection_protocol::{
    decode_error, decode_handshake_reply, decode_handshake_request,
};
use tiler_protocol::lifecycle_protocol::{
    LifecycleBoundError, LifecycleErrorKind, LifecycleHint, LifecycleHintKind, LifecycleReply,
    ResumeReply, ResumeRequest, decode_lifecycle_bound_error, decode_lifecycle_hint,
    decode_lifecycle_reply, decode_lifecycle_setup_error, decode_resume_reply,
    decode_resume_request, encode_lifecycle_bound_error, encode_lifecycle_hint,
    encode_lifecycle_reply, encode_lifecycle_setup_error, encode_resume_reply,
    encode_resume_request,
};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../test-fixtures/world-wire/v4-active")
}

fn manifest() -> Value {
    serde_json::from_slice(&fs::read(root().join("manifest.json")).unwrap()).unwrap()
}

fn fixture_text(id: &str) -> String {
    let manifest = manifest();
    let path = manifest["fixtures"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["id"] == id)
        .unwrap_or_else(|| panic!("{id} in manifest"))["file"]
        .as_str()
        .unwrap();
    String::from_utf8(fs::read(root().join(path)).unwrap()).unwrap()
}

fn resume_capabilities() -> HostCapabilities {
    HostCapabilities {
        host_owned: true,
        equal_count: true,
        shared_native_roster: true,
        birth_clear: true,
        native_selector_scope: NativeSelectorScope::AllOutputs,
        window_suppression: true,
        state_neutral_suppression: false,
        level_triggered_visibility: false,
        maximize: true,
        fullscreen: true,
        native_sticky: true,
        above: true,
        warp: true,
        tiled_float_transfer: true,
        detached_fullscreen_view: false,
        non_overlay_pager: false,
        native_dynamic_roster: true,
        unavailable_facts: Vec::new(),
        clear_focus: false,
        attached_modal_dialogs: false,
    }
}

fn resume_identity() -> ApplicationIdentity {
    ApplicationIdentity {
        app_id: None,
        executable: Some("/synthetic/omnitiler".to_owned()),
        process_id: Some("pid-own-1".to_owned()),
    }
}

fn suspend_hint() -> LifecycleHint {
    LifecycleHint {
        kind: LifecycleHintKind::SuspendForLock,
        adapter: "adapter-a".to_owned(),
        request: "suspend-a".to_owned(),
        generation: "generation-a".to_owned(),
    }
}

fn resume_request() -> ResumeRequest {
    ResumeRequest {
        adapter: "adapter-b".to_owned(),
        request: "resume-a".to_owned(),
        application_identity: resume_identity(),
        capabilities: resume_capabilities(),
        workspace_count: 3,
    }
}

fn resume_reply() -> ResumeReply {
    ResumeReply {
        adapter: "adapter-b".to_owned(),
        request: "resume-a".to_owned(),
        generation: "generation-b".to_owned(),
        ready: false,
        source_floor: 7,
        clock: 12345,
        settings_rev: 2,
        native_roster: ["native-a", "native-b", "native-c"]
            .iter()
            .map(|id| NativeWorkspaceId::parse(id).unwrap())
            .collect(),
    }
}

#[test]
fn manifest_lifecycle_fixtures_round_trip_or_reject() {
    let manifest = manifest();
    let mut valid = 0usize;
    let mut rejects = 0usize;
    for fixture in manifest["fixtures"].as_array().unwrap() {
        let family = fixture["family"].as_str().unwrap();
        if !matches!(
            family,
            "LifecycleHint"
                | "LifecycleReply"
                | "ResumeRequest"
                | "ResumeReply"
                | "LifecycleSetupError"
                | "LifecycleBoundError"
        ) {
            continue;
        }
        let id = fixture["id"].as_str().unwrap();
        let bytes = fs::read(root().join(fixture["file"].as_str().unwrap())).unwrap();
        let input = std::str::from_utf8(&bytes).unwrap();
        if fixture["expectation"].as_str().unwrap() == "reject-wire" {
            rejects += 1;
            let result = match family {
                "LifecycleHint" => decode_lifecycle_hint(input).map(|_| ()),
                "LifecycleReply" => decode_lifecycle_reply(input).map(|_| ()),
                "ResumeRequest" => decode_resume_request(input).map(|_| ()),
                "ResumeReply" => decode_resume_reply(input).map(|_| ()),
                "LifecycleSetupError" => decode_lifecycle_setup_error(input).map(|_| ()),
                _ => decode_lifecycle_bound_error(input).map(|_| ()),
            };
            assert!(result.is_err(), "{id} unexpectedly decoded");
            continue;
        }
        valid += 1;
        let encoded = match family {
            "LifecycleHint" => decode_lifecycle_hint(input).and_then(|x| encode_lifecycle_hint(&x)),
            "LifecycleReply" => {
                decode_lifecycle_reply(input).and_then(|x| encode_lifecycle_reply(&x))
            }
            "ResumeRequest" => decode_resume_request(input).and_then(|x| encode_resume_request(&x)),
            "ResumeReply" => decode_resume_reply(input).and_then(|x| encode_resume_reply(&x)),
            "LifecycleSetupError" => decode_lifecycle_setup_error(input).and_then(|decoded| {
                assert_eq!(decoded.message, decoded.kind.as_str(), "{id} fixed message");
                encode_lifecycle_setup_error(decoded.kind, &decoded.generation)
            }),
            _ => decode_lifecycle_bound_error(input).and_then(|x| encode_lifecycle_bound_error(&x)),
        };
        assert_eq!(
            encoded.unwrap().as_bytes(),
            bytes.as_slice(),
            "{id} bytes differ"
        );
    }
    // Deliberate census: 9 valid witnesses, 30 reject witnesses.
    assert_eq!(valid, 9, "lifecycle valid fixture census changed");
    assert_eq!(rejects, 30, "lifecycle reject fixture census changed");
}

#[test]
fn typed_producers_match_valid_fixtures_byte_exactly() {
    assert_eq!(
        encode_lifecycle_hint(&suspend_hint()).unwrap(),
        fixture_text("lifecycle-suspend-hint")
    );
    let mut reset = suspend_hint();
    reset.kind = LifecycleHintKind::Reset;
    reset.request = "reset-a".to_owned();
    assert_eq!(
        encode_lifecycle_hint(&reset).unwrap(),
        fixture_text("lifecycle-reset-hint")
    );
    assert_eq!(
        encode_lifecycle_reply(&LifecycleReply {
            adapter: "adapter-a".to_owned(),
            request: "suspend-a".to_owned(),
            generation: "generation-a".to_owned(),
        })
        .unwrap(),
        fixture_text("lifecycle-reply")
    );
    assert_eq!(
        encode_resume_request(&resume_request()).unwrap(),
        fixture_text("resume-request")
    );
    assert_eq!(
        encode_resume_reply(&resume_reply()).unwrap(),
        fixture_text("resume-reply")
    );
    assert_eq!(
        encode_lifecycle_setup_error(LifecycleErrorKind::ResumeUnavailable, "").unwrap(),
        fixture_text("error-resume-unavailable")
    );
    assert_eq!(
        encode_lifecycle_setup_error(LifecycleErrorKind::LifecycleUnavailable, "generation-b",)
            .unwrap(),
        fixture_text("error-lifecycle-unavailable")
    );
    let proof_failed = LifecycleBoundError {
        kind: LifecycleErrorKind::ResumeProofFailed,
        message: LifecycleErrorKind::ResumeProofFailed.as_str().to_owned(),
        generation: "generation-b".to_owned(),
        source: "request-a".to_owned(),
        native_invalid: 9,
        clock: 23456,
    };
    assert_eq!(
        encode_lifecycle_bound_error(&proof_failed).unwrap(),
        fixture_text("error-resume-proof-failed-bound")
    );
    let mut unavailable = LifecycleBoundError {
        kind: LifecycleErrorKind::LifecycleUnavailable,
        ..proof_failed
    };
    unavailable.message = LifecycleErrorKind::LifecycleUnavailable.as_str().to_owned();
    assert_eq!(
        encode_lifecycle_bound_error(&unavailable).unwrap(),
        fixture_text("error-lifecycle-unavailable-bound")
    );
}

#[test]
fn closed_arms_refuse_cross_arm_records() {
    let hint = fixture_text("lifecycle-suspend-hint");
    assert!(
        decode_lifecycle_reply(&hint).is_err(),
        "hint is not its ack"
    );
    assert!(decode_resume_reply(&hint).is_err(), "hint is not a grant");
    assert!(
        decode_resume_request(&hint).is_err(),
        "hint is not a resume"
    );
    assert!(
        decode_handshake_request(&hint).is_err(),
        "hint is not a handshake"
    );

    let ack = fixture_text("lifecycle-reply");
    assert!(decode_lifecycle_hint(&ack).is_err(), "ack is not a hint");

    let grant = fixture_text("resume-reply");
    assert!(
        decode_lifecycle_reply(&grant).is_err(),
        "grant is not the hint ack"
    );
    assert!(
        decode_handshake_reply(&grant).is_err(),
        "grant is not a handshake reply"
    );

    let resume = fixture_text("resume-request");
    assert!(
        decode_handshake_request(&resume).is_err(),
        "resume is not a handshake"
    );
    assert!(
        decode_lifecycle_hint(&resume).is_err(),
        "resume is not a hint"
    );

    // The connection setup decoder keeps its closed ProtocolKind set;
    // lifecycle tokens decode through the lifecycle setup decoder.
    let refused = fixture_text("error-resume-unavailable");
    assert!(
        decode_error(&refused).is_err(),
        "lifecycle token stays out of ProtocolKind"
    );
    assert!(decode_lifecycle_setup_error(&refused).is_ok());
}

#[test]
fn encoders_refuse_invalid_typed_values() {
    let mut grant = resume_reply();
    grant.ready = true;
    assert!(encode_resume_reply(&grant).is_err(), "ready true refuses");

    let mut request = resume_request();
    request.workspace_count = 0;
    assert!(
        encode_resume_request(&request).is_err(),
        "count zero refuses"
    );
    request.workspace_count = 257;
    assert!(
        encode_resume_request(&request).is_err(),
        "count over refuses"
    );

    let mut grant = resume_reply();
    grant.native_roster.clear();
    assert!(encode_resume_reply(&grant).is_err(), "empty roster refuses");
    let mut grant = resume_reply();
    grant
        .native_roster
        .push(NativeWorkspaceId::parse("native-a").unwrap());
    assert!(
        encode_resume_reply(&grant).is_err(),
        "duplicate roster refuses"
    );

    let mut hint = suspend_hint();
    hint.generation = "Generation-A".to_owned();
    assert!(
        encode_lifecycle_hint(&hint).is_err(),
        "uppercase gen refuses"
    );

    assert!(
        encode_lifecycle_setup_error(LifecycleErrorKind::ResumeProofFailed, "").is_err(),
        "proof-failed never rides setup"
    );
    assert!(
        encode_lifecycle_setup_error(LifecycleErrorKind::ResumeUnavailable, "generation-b")
            .is_err(),
        "resume-unavailable always carries empty gen"
    );
    assert!(
        encode_lifecycle_bound_error(&LifecycleBoundError {
            kind: LifecycleErrorKind::ResumeUnavailable,
            message: "resume-unavailable".to_owned(),
            generation: "generation-b".to_owned(),
            source: String::new(),
            native_invalid: 0,
            clock: 0,
        })
        .is_err(),
        "resume-unavailable never rides the bound envelope"
    );
}

#[test]
fn error_envelopes_refuse_cross_envelope_tokens() {
    let setup = fixture_text("error-resume-unavailable");
    assert!(
        decode_lifecycle_bound_error(&setup).is_err(),
        "setup body is not bound"
    );

    let bound = fixture_text("error-resume-proof-failed-bound");
    assert!(
        decode_lifecycle_setup_error(&bound).is_err(),
        "bound body is not setup"
    );

    let setup_unavailable = fixture_text("error-lifecycle-unavailable");
    assert!(decode_lifecycle_bound_error(&setup_unavailable).is_err());
    let bound_unavailable = fixture_text("error-lifecycle-unavailable-bound");
    assert!(decode_lifecycle_setup_error(&bound_unavailable).is_err());
}
