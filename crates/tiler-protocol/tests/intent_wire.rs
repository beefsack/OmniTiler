//! Wire ingress/publication for the opaque outer intent lanes.
//!
//! Nested `intentRecords[].data` / `intentDesired[].data` strings are
//! extracted from the immutable v4 fixtures and run through the genuine v4
//! wire path: [`decode_request`](tiler_protocol::world_protocol::decode_request)
//! preserves them verbatim (unsupported or malformed inner JSON stays an
//! accepted envelope), outer shape/byte bounds refuse the envelope, typed
//! direct construction refuses the same bounds through
//! [`validate_report_v4_reason`](tiler_core::world_report_v4_checks::validate_report_v4_reason),
//! the digest separates every carried byte, the engine accepts opaque
//! records yet publishes no writes, outbound write rows share the same
//! fixed vocabulary through a typed helper enforced at the publication
//! commit gate, and the canonical reply writer spells save/clear rows
//! with literal row-byte pins, independent core byte counts and a decoder
//! roundtrip. The staged envelope is a
//! genuine v4 envelope (immutable v4 fixture base carrying the required
//! `rendererInput` lane and the v4 wire version).
//!
//! Offline only: no adapters, no live work.

use tiler_core::connection::{
    ApplicationIdentity, HandshakeRequest, HostCapabilities, SettingsRequest,
};
use tiler_core::directional::WindowId;
use tiler_core::world_engine::WorldEngine;
use tiler_core::world_report::{
    IntentDesire, IntentRecord, WORLD_CONTRACT_VERSION, WorldReplyV4,
    validate_intent_desired_reason,
};
use tiler_core::world_report_v4_checks::{report_digest_v4, validate_report_v4_reason};
use tiler_protocol::world_admission::ProtocolAdmissionGate;
use tiler_protocol::world_admission_sizing::{
    MAX_INTENT_DESIRED_HOME_ROW_BYTES, MAX_INTENT_DESIRED_ROW_BYTES, max_intent_desired_bound,
    max_intent_save_bound_v4, reply_upper_bound_v4, report_estimate_v4,
};
use tiler_protocol::world_protocol::{
    DecodedReplyV4, WorldOutcome, decode_reply_v4, decode_request, encode_reply_v4,
};
use tiler_protocol::world_reply_write::count_reply_v4_bytes;

fn fixture(name: &str) -> serde_json::Value {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../test-fixtures/world-wire/v4-active/messages")
        .join(format!("{name}.json"));
    serde_json::from_str(&std::fs::read_to_string(&path).expect("fixture JSON"))
        .expect("fixture JSON")
}

/// Otherwise-accepted v4 envelope carrying the intent rows under test. The
/// base is an immutable v4 fixture (valid screens, windows, presentation,
/// and the required `rendererInput` lane); only the identity stamps are
/// rebound to the connected test engine and only this lane varies.
fn envelope(intent_records: serde_json::Value) -> String {
    let mut base = fixture("report-intent-float");
    base["adapter"] = serde_json::json!("adapter-1");
    base["gen"] = serde_json::json!("gen-1");
    base["req"] = serde_json::json!("req-1");
    base["intentRecords"] = intent_records;
    base.to_string()
}

fn nested_record(name: &str) -> serde_json::Value {
    let envelope_fixture: serde_json::Value = fixture(name);
    let records = envelope_fixture["intentRecords"]
        .as_array()
        .expect("fixture intentRecords");
    assert_eq!(records.len(), 1, "{name}");
    records[0].clone()
}

fn nested_write(name: &str, index: usize) -> serde_json::Value {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../test-fixtures/world-wire/v4-active/messages")
        .join(format!("{name}.json"));
    let envelope_fixture: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).expect("fixture JSON"))
            .expect("fixture JSON");
    let writes = envelope_fixture["intentDesired"]
        .as_array()
        .expect("fixture intentDesired");
    writes[index].clone()
}

fn eval_report(
    engine: &mut WorldEngine,
    report: &tiler_core::world_report::WorldReportV4,
) -> WorldOutcome {
    let gate = ProtocolAdmissionGate::new();
    engine
        .handle_report_with_gate_and_prepare(report, &[], &gate, |_| {
            Ok::<(), std::convert::Infallible>(())
        })
        .unwrap_or_else(|e| match e {})
        .outcome
}

fn connected_engine(generation: &str, caps: HostCapabilities) -> WorldEngine {
    let mut engine = WorldEngine::new(generation).expect("generation");
    let unavailable = &caps.unavailable_facts;
    let handshake = engine.handshake(&HandshakeRequest {
        adapter: "adapter-1".to_owned(),
        request: "handshake-1".to_owned(),
        application_identity: ApplicationIdentity {
            app_id: None,
            executable: if unavailable.contains(&tiler_core::connection::FactName::Executable) {
                None
            } else {
                Some("test-own-executable".to_owned())
            },
            process_id: if unavailable.contains(&tiler_core::connection::FactName::ProcessId) {
                None
            } else {
                Some("test-own-pid".to_owned())
            },
        },
        capabilities: caps,
    });
    let bound_generation = handshake.generation.expect("handshake accepted");
    engine
        .handle_settings(&SettingsRequest {
            adapter: "adapter-1".to_owned(),
            generation: bound_generation,
            request: "settings-1".to_owned(),
            revision: 0,
            values: Vec::new(),
        })
        .expect("settings accepted");
    engine
}

/// Encode one engine-published v4 reply with the canonical reply
/// writer; the bytes must match the independent core byte count exactly
/// and round-trip through the reply decoder to the identical typed reply
/// plus wire metadata.
fn reply_wire(reply: &WorldReplyV4) -> String {
    let decoded = DecodedReplyV4 {
        roster_plan: None,
        reply: reply.clone(),
    };
    let wire = encode_reply_v4(&decoded).expect("reply encodes");
    assert_eq!(
        wire.len(),
        count_reply_v4_bytes(reply),
        "protocol canonical byte count is exact over the wire"
    );
    assert_eq!(
        decode_reply_v4(&wire).expect("reply round-trips"),
        decoded,
        "wire round-trips to the identical typed reply and metadata"
    );
    wire
}

#[test]
fn nested_fixture_rows_decode_verbatim() {
    // Supported inner positives ride the outer record byte-for-byte: the
    // wire never decodes or recanonicalizes the inner string.
    for name in [
        "report-intent-float",
        "report-intent-tile",
        "report-intent-null",
    ] {
        let row = nested_record(name);
        let expected = row["data"].as_str().expect("record data string").to_owned();
        let report = decode_request(&envelope(serde_json::json!([row]))).expect("decodes");
        assert_eq!(report.intent_records.len(), 1, "{name}");
        assert_eq!(report.intent_records[0].win.0, "win-a", "{name}");
        assert_eq!(report.intent_records[0].data, expected, "{name}");
    }
}

#[test]
fn unsupported_and_malformed_inner_stay_accepted_verbatim() {
    // An unsupported inner version is unusable inner data, never a
    // transport refusal: the envelope accepts and preserves it.
    let row = nested_record("report-intent-unsupported-inner-version");
    let expected = row["data"].as_str().expect("record data string").to_owned();
    assert_eq!(expected, "{\"v\":2,\"float\":true,\"stickyPrior\":null}");
    let report = decode_request(&envelope(serde_json::json!([row]))).expect("decodes");
    assert_eq!(report.intent_records[0].data, expected);
    // Malformed and whitespace-padded inner strings are equally opaque:
    // the outer record carries bytes, not verdicts.
    for data in [
        "{not json",
        "[1,2]",
        "  {\"v\":1,\"float\":true,\"stickyPrior\":null}  ",
        "",
    ] {
        let report = decode_request(&envelope(
            serde_json::json!([{"win": "win-a", "data": data}]),
        ))
        .expect("malformed inner stays accepted");
        assert_eq!(report.intent_records[0].data, data);
    }
}

#[test]
fn outer_invalid_rows_refuse_with_fixed_kinds() {
    // Missing key: required presence is malformed.
    let mut value: serde_json::Value =
        serde_json::from_str(&envelope(serde_json::json!([]))).expect("valid");
    value
        .as_object_mut()
        .expect("object")
        .remove("intentRecords");
    let error = decode_request(&value.to_string()).expect_err("missing refuses");
    assert_eq!(error.kind, "malformed");
    // Wrong container or row shapes refuse before any bound check.
    for (rows, kind) in [
        (serde_json::json!({}), "malformed"),
        (serde_json::json!([[]]), "malformed"),
        (serde_json::json!(["x"]), "malformed"),
        (serde_json::json!([{"data": "x"}]), "malformed"),
        (
            serde_json::json!([{"win": "win-a", "data": "x", "extra": 1}]),
            "unknown-field",
        ),
        (serde_json::json!([{"win": 1, "data": "x"}]), "malformed"),
        (serde_json::json!([{"win": "win-a"}]), "malformed"),
    ] {
        let error = decode_request(&envelope(rows)).expect_err("shape refuses");
        assert_eq!(error.kind, kind);
    }
    // Bad subjects refuse as unknown values, never as typed facts.
    for win in ["", "has space", "win!a"] {
        let error = decode_request(&envelope(
            serde_json::json!([{"win": win, "data": "{\"v\":1}"}]),
        ))
        .expect_err("bad subject refuses");
        assert_eq!(error.kind, "unknown-value", "win {win:?}");
    }
    // A non-string payload is an outer shape violation, not inner data:
    // `null` (the write-lane clear spelling) never clears on the record
    // lane, and objects never coerce to strings.
    for data in [
        serde_json::Value::Null,
        serde_json::json!({"v": 1}),
        serde_json::json!(1),
        serde_json::json!(true),
    ] {
        let error = decode_request(&envelope(
            serde_json::json!([{"win": "win-a", "data": data}]),
        ))
        .expect_err("wrong-typed data refuses");
        assert_eq!(error.kind, "malformed");
    }
    // The overbound fixture string is 8193 UTF-8 bytes: one past the slot.
    let overbound = nested_record("invalid-intent-overbound");
    let data = overbound["data"].as_str().expect("record data string");
    assert_eq!(data.len(), 8193);
    let error =
        decode_request(&envelope(serde_json::json!([overbound]))).expect_err("overbound refuses");
    assert_eq!(error.kind, "snapshot-invalid");
    assert_eq!(error.message, "intent-data-invalid");
}

#[test]
fn section_cap_refuses_at_10001_and_accepts_at_10000() {
    let rows: Vec<serde_json::Value> = (0..10_000)
        .map(|i| serde_json::json!({"win": format!("win-{i}"), "data": "{\"v\":1}"}))
        .collect();
    assert_eq!(rows.len(), 10_000);
    let report = decode_request(&envelope(serde_json::json!(rows))).expect("cap admits");
    assert_eq!(report.intent_records.len(), 10_000);
    let too_many = (0..10_001)
        .map(|i| serde_json::json!({"win": format!("win-{i}"), "data": "{\"v\":1}"}))
        .collect::<Vec<_>>();
    assert_eq!(too_many.len(), 10_001);
    // Keep the byte bound out of the cap witness: tiny payloads isolate
    // the section cap from the slot bound.
    let error =
        decode_request(&envelope(serde_json::json!(too_many))).expect_err("over cap refuses");
    assert_eq!(error.kind, "snapshot-invalid");
    assert_eq!(error.message, "section-over-cap");
}

#[test]
fn typed_direct_construction_refuses_the_same_outer_bounds() {
    // Decode and typed-direct paths refuse the same outer bounds with the
    // same fixed vocabulary (the decoder's structural kinds stay
    // malformed/unknown-value/unknown-field; bound verdicts match here).
    let mut report = decode_request(&envelope(serde_json::json!([]))).expect("decodes");
    assert_eq!(validate_report_v4_reason(&report), None);
    report.intent_records.push(IntentRecord {
        win: WindowId("bad id!".to_owned()),
        data: "{\"v\":1}".to_owned(),
    });
    assert_eq!(
        validate_report_v4_reason(&report),
        Some("window-id-invalid")
    );
    report.intent_records[0].win = WindowId("win-a".to_owned());
    report.intent_records[0].data = "x".repeat(8193);
    assert_eq!(report.intent_records[0].data.len(), 8193);
    assert_eq!(
        validate_report_v4_reason(&report),
        Some("intent-data-invalid")
    );
    report.intent_records[0].data = "x".repeat(8192);
    assert_eq!(validate_report_v4_reason(&report), None);
    report.intent_records = (0..10_001)
        .map(|i| IntentRecord {
            win: WindowId(format!("win-{i}")),
            data: "{\"v\":1}".to_owned(),
        })
        .collect();
    assert_eq!(validate_report_v4_reason(&report), Some("section-over-cap"));
}

#[test]
fn outer_string_bound_is_utf8_bytes_not_chars() {
    // 4096 "e-acute" chars are exactly 8192 UTF-8 bytes: admitted.
    let at_bound = "\u{e9}".repeat(4096);
    assert_eq!(at_bound.len(), 8192);
    assert_eq!(at_bound.chars().count(), 4096);
    let report = decode_request(&envelope(
        serde_json::json!([{"win": "win-a", "data": at_bound}]),
    ))
    .expect("8192 bytes admit");
    assert_eq!(report.intent_records[0].data.len(), 8192);
    // One more multibyte char is 8194 bytes: refused.
    let over = format!("{at_bound}\u{e9}");
    assert_eq!(over.len(), 8194);
    let error = decode_request(&envelope(
        serde_json::json!([{"win": "win-a", "data": over}]),
    ))
    .expect_err("multibyte overbound refuses");
    assert_eq!(error.kind, "snapshot-invalid");
    assert_eq!(error.message, "intent-data-invalid");
}

#[test]
fn digest_separates_every_carried_record_byte() {
    let base = decode_request(&envelope(serde_json::json!([
        {"win": "win-a", "data": "{\"v\":1,\"float\":true,\"stickyPrior\":null}"},
        {"win": "win-b", "data": "{\"v\":1,\"float\":null,\"stickyPrior\":null}"},
    ])))
    .expect("decodes");
    let witness = report_digest_v4(&base);
    // Inner whitespace is an outer byte change: the digest separates it
    // even though the inner record is semantically identical.
    let mut spaced = base.clone();
    spaced.intent_records[0].data = " {\"v\":1,\"float\":true,\"stickyPrior\":null} ".to_owned();
    assert_ne!(report_digest_v4(&spaced), witness, "whitespace separates");
    assert_ne!(spaced, base);
    // Subject identity, order, and content each separate the digest.
    let mut renamed = base.clone();
    renamed.intent_records[0].win = WindowId("win-c".to_owned());
    assert_ne!(report_digest_v4(&renamed), witness, "identity separates");
    let mut reordered = base.clone();
    reordered.intent_records.swap(0, 1);
    assert_ne!(report_digest_v4(&reordered), witness, "order separates");
    let mut edited = base.clone();
    edited.intent_records[1].data = "{\"v\":1,\"float\":false,\"stickyPrior\":null}".to_owned();
    assert_ne!(report_digest_v4(&edited), witness, "content separates");
    // An identical clone digests identically.
    assert_eq!(report_digest_v4(&base.clone()), witness);
}

#[test]
fn engine_accepts_opaque_record_and_publishes_empty_writes() {
    // The engine consumes no record authority in this increment: an
    // unsupported-inner-version record still accepts, with no behavior
    // change and no published writes.
    let row = nested_record("report-intent-unsupported-inner-version");
    let report = decode_request(&envelope(serde_json::json!([row]))).expect("decodes");
    let mut engine = connected_engine("gen-1", HostCapabilities::default());
    let reply = match eval_report(&mut engine, &report) {
        WorldOutcome::Accepted(reply) => reply,
        other => panic!("expected accepted, got {other:?}"),
    };
    assert!(reply.intent_desired.is_empty(), "no writes this increment");
    // Empty-record twin: the opaque record changes no behavior versus no
    // records at all (identical published reply on a fresh engine).
    let mut twin = connected_engine("gen-1", HostCapabilities::default());
    let empty = decode_request(&envelope(serde_json::json!([]))).expect("decodes");
    let twin_reply = match eval_report(&mut twin, &empty) {
        WorldOutcome::Accepted(reply) => reply,
        other => panic!("expected accepted, got {other:?}"),
    };
    assert_eq!(reply, twin_reply, "opaque record is behavior-free");
    // The required section publishes empty on the canonical writer,
    // after the presentation and before diagnostics.
    let wire = reply_wire(&reply);
    let presentation_end = wire
        .find("\"presentation\"")
        .expect("presentation publishes");
    let writes = wire
        .find("\"intentDesired\":[]")
        .expect("empty writes publish");
    let diagnostics = wire.find("\"diagnostics\"").expect("diagnostics publish");
    assert!(
        presentation_end < writes && writes < diagnostics,
        "key order presentation < intentDesired < diagnostics, got {wire}"
    );
}

#[test]
fn canonical_save_and_clear_spell_exact_key_order() {
    // The reply fixture's save + null-clear rows spell exactly: save data
    // as an escaped string, clear as an explicit null.
    let save = nested_write("reply-intent-save-clear", 0);
    let clear = nested_write("reply-intent-save-clear", 1);
    assert!(clear["data"].is_null(), "fixture clear is null");
    let save_data = save["data"].as_str().expect("save data string").to_owned();
    assert_eq!(save_data, "{\"v\":1,\"float\":true,\"stickyPrior\":false}");
    let report = decode_request(&envelope(serde_json::json!([]))).expect("decodes");
    let mut engine = connected_engine("gen-1", HostCapabilities::default());
    let mut reply = match eval_report(&mut engine, &report) {
        WorldOutcome::Accepted(reply) => reply,
        other => panic!("expected accepted, got {other:?}"),
    };
    reply.intent_desired = vec![
        IntentDesire {
            win: WindowId("win-a".to_owned()),
            data: Some(
                tiler_core::intent_data::decode_intent_data(&save_data).expect("typed save"),
            ),
        },
        IntentDesire {
            win: WindowId("win-b".to_owned()),
            data: None,
        },
    ];
    let wire = reply_wire(&reply);
    assert!(
        wire.contains(
            "\"intentDesired\":[{\"win\":\"win-a\",\"data\":\"{\\\"v\\\":1,\
             \\\"float\\\":true,\\\"stickyPrior\\\":false}\"},{\"win\":\"win-b\",\"data\":null}]"
        ),
        "exact save/clear bytes, got {wire}"
    );
}

#[test]
fn engine_sticky_save_and_rollback_clear_spell_exact_fixture_bytes() {
    use tiler_core::intent_data::IntentData;
    use tiler_core::world_report::{FrameSetter, StateAttempt, StateProperty, WorldCommand};
    // Genuine engine publication, never a hand-set reply: native sticky ON
    // from tile records the false-prior save, and the refused proof rolls
    // back to the explicit null clear. The combined projection spells the
    // committed save/clear fixture rows byte-exact through the genuine
    // canonical writer.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("bound engine");
    let mut seed = decode_request(&envelope(serde_json::json!([]))).expect("decodes");
    let mut win_b = seed.windows[0].clone();
    win_b.window = WindowId("win-b".to_owned());
    seed.windows.push(win_b);
    let seed_reply = match eval_report(&mut engine, &seed) {
        WorldOutcome::Accepted(reply) => reply,
        other => panic!("expected accepted seed, got {other:?}"),
    };
    assert!(
        seed_reply.intent_desired.is_empty(),
        "seed publishes no writes"
    );
    let mut sticky_a = seed.clone();
    sticky_a.request_id = "req-2".to_owned();
    sticky_a.request_seq = 2;
    sticky_a.observation_seq = 2;
    sticky_a.command_seq = Some(1);
    sticky_a.command = Some(WorldCommand::SetSticky {
        window: tiler_core::directional::WindowSubject::Window(WindowId("win-a".to_owned())),
        value: true,
    });
    let save_reply = match eval_report(&mut engine, &sticky_a) {
        WorldOutcome::Accepted(reply) => reply,
        other => panic!("expected accepted sticky save, got {other:?}"),
    };
    assert_eq!(
        save_reply.intent_desired,
        vec![IntentDesire {
            win: WindowId("win-a".to_owned()),
            data: Some(IntentData::new(Some(true), Some(false))),
        }],
        "sticky ON records the false-prior save"
    );
    let mut sticky_b = seed.clone();
    sticky_b.request_id = "req-3".to_owned();
    sticky_b.request_seq = 3;
    sticky_b.observation_seq = 3;
    sticky_b.command_seq = Some(2);
    sticky_b.command = Some(WorldCommand::SetSticky {
        window: tiler_core::directional::WindowSubject::Window(WindowId("win-b".to_owned())),
        value: true,
    });
    let second_reply = match eval_report(&mut engine, &sticky_b) {
        WorldOutcome::Accepted(reply) => reply,
        other => panic!("expected accepted second save, got {other:?}"),
    };
    assert_eq!(second_reply.intent_desired.len(), 2, "both saves retained");
    // The accepted reply carries the binding revision the refused proof
    // must stamp: read it from genuine engine output, never hardcoded.
    let binding_rev = second_reply.state_revision;
    let mut proof = seed.clone();
    proof.request_id = "req-4".to_owned();
    proof.request_seq = 4;
    proof.observation_seq = 4;
    proof.state_attempts = vec![StateAttempt {
        window: WindowId("win-b".to_owned()),
        property: StateProperty::Sticky,
        target: true,
        revision: binding_rev,
        disposition: FrameSetter::Refused,
        pre: Some(false),
        post: Some(false),
        attempt_ms: 7,
    }];
    let clear_reply = match eval_report(&mut engine, &proof) {
        WorldOutcome::Accepted(reply) => reply,
        other => panic!("expected accepted rollback proof, got {other:?}"),
    };
    assert_eq!(
        clear_reply.intent_desired,
        vec![
            IntentDesire {
                win: WindowId("win-a".to_owned()),
                data: Some(IntentData::new(Some(true), Some(false))),
            },
            IntentDesire {
                win: WindowId("win-b".to_owned()),
                data: None,
            },
        ],
        "refused proof rolls back to the explicit null clear"
    );
    let wire = reply_wire(&clear_reply);
    assert!(
        wire.contains(
            "\"intentDesired\":[{\"win\":\"win-a\",\"data\":\"{\\\"v\\\":1,\
             \\\"float\\\":true,\\\"stickyPrior\\\":false}\"},{\"win\":\"win-b\",\"data\":null}]"
        ),
        "exact save/clear bytes, got {wire}"
    );
    // The committed fixture rows spell the same save and clear.
    let save_row = nested_write("reply-intent-save-clear", 0);
    let clear_row = nested_write("reply-intent-save-clear", 1);
    assert_eq!(save_row["win"], "win-a");
    assert_eq!(
        save_row["data"],
        "{\"v\":1,\"float\":true,\"stickyPrior\":false}"
    );
    assert_eq!(clear_row["win"], "win-b");
    assert!(clear_row["data"].is_null(), "fixture clear is null");
}

#[test]
fn estimates_count_escaped_bytes_and_both_arrays() {
    use tiler_core::intent_data::{IntentData, encode_intent_data};
    // Records lane keeps opaque strings with escapes; desired lane is typed
    // canonical encodings.
    let data = "a\"b\\c\x01\u{e9}d".to_owned();
    let records = vec![IntentRecord {
        win: WindowId("w".to_owned()),
        data: data.clone(),
    }];
    let desired_value = IntentData::new(Some(true), Some(false));
    let writes = vec![
        IntentDesire {
            win: WindowId("w".to_owned()),
            data: Some(desired_value.clone()),
        },
        IntentDesire {
            win: WindowId("x".to_owned()),
            data: None,
        },
    ];
    // Hand-built JSON for the same rows: lengths must match the helpers.
    let escaped = "a\\\"b\\\\c\\u0001\u{e9}d";
    let record_json = format!("{{\"win\":\"w\",\"data\":\"{escaped}\"}}");
    let encoded = encode_intent_data(&desired_value);
    // The canonical encoding rides as an escaped JSON string: each of its
    // six quotes gains a backslash on the wire.
    let escaped_encoded = encoded.replace('"', "\\\"");
    let write_json =
        format!("{{\"win\":\"w\",\"data\":\"{escaped_encoded}\"}},{{\"win\":\"x\",\"data\":null}}");

    let bare_report = decode_request(&envelope(serde_json::json!([]))).expect("decodes");
    let mut report = bare_report.clone();
    report.intent_records = records;
    assert_eq!(
        report_estimate_v4(&report) - report_estimate_v4(&bare_report),
        record_json.len(),
        "report estimate delta matches exact escaped record row bytes"
    );

    let mut engine = connected_engine("gen-1", HostCapabilities::default());
    let mut reply = match eval_report(&mut engine, &report) {
        WorldOutcome::Accepted(reply) => reply,
        other => panic!("expected accepted, got {other:?}"),
    };
    let mut empty_reply = reply.clone();
    empty_reply.intent_desired = Vec::new();
    let empty_wire = reply_wire(&empty_reply);
    reply.intent_desired = writes;
    let wire = reply_wire(&reply);
    assert_eq!(
        wire.len() - empty_wire.len(),
        write_json.len(),
        "canonical reply delta matches exact escaped write rows with their comma"
    );
    // The request estimator grows by exactly the carried rows on the record
    // lane: a maxed-out `intentRecords` section alone exceeds the 4 MiB
    // candidate budget through `report_estimate_v4`. The outbound
    // `intentDesired` lane is bounded by `max_intent_desired_bound` plus
    // the publication commit gate.
    let wire_len = envelope(serde_json::json!([])).len();
    assert!(
        report_estimate_v4(&report) >= wire_len,
        "estimate bounds the wire"
    );
    let mut heavy = report.clone();
    heavy.intent_records = (0..10_000)
        .map(|i| IntentRecord {
            win: WindowId(format!("win-{i}")),
            data: "x".repeat(1024),
        })
        .collect();
    assert!(report_estimate_v4(&heavy) > 4 * 1024 * 1024);
    assert_eq!(WORLD_CONTRACT_VERSION, 4);
}

#[test]
fn outbound_write_rows_share_the_fixed_outer_vocabulary() {
    use tiler_core::intent_data::IntentData;
    // Empty (the engine's steady state this increment) is trivially valid.
    assert_eq!(validate_intent_desired_reason(&[]), None);
    // Save and clear spellings with valid subjects admit. Typed values are
    // always canonically encodable; no byte verdict arises here.
    let writes = vec![
        IntentDesire {
            win: WindowId("win-a".to_owned()),
            data: Some(IntentData::new(Some(true), None)),
        },
        IntentDesire {
            win: WindowId("win-b".to_owned()),
            data: None,
        },
    ];
    assert_eq!(validate_intent_desired_reason(&writes), None);
    // Bad subjects refuse; no bytes are echoed.
    for data in [Some(IntentData::new(Some(true), None)), None] {
        let bad = vec![IntentDesire {
            win: WindowId("bad id!".to_owned()),
            data,
        }];
        assert_eq!(
            validate_intent_desired_reason(&bad),
            Some("window-id-invalid")
        );
    }
    // Duplicates refuse.
    let dup = vec![
        IntentDesire {
            win: WindowId("w".to_owned()),
            data: None,
        },
        IntentDesire {
            win: WindowId("w".to_owned()),
            data: None,
        },
    ];
    assert_eq!(
        validate_intent_desired_reason(&dup),
        Some("duplicate-intent-desire")
    );
    // Section cap: 10000 admits, 10001 refuses; the cap precedes row checks.
    let at_cap: Vec<IntentDesire> = (0..10_000)
        .map(|i| IntentDesire {
            win: WindowId(format!("win-{i}")),
            data: Some(tiler_core::intent_data::IntentData::new(Some(true), None)),
        })
        .collect();
    assert_eq!(at_cap.len(), 10_000);
    assert_eq!(validate_intent_desired_reason(&at_cap), None);
    let mut over_cap = at_cap;
    over_cap.push(IntentDesire {
        win: WindowId("win-last".to_owned()),
        data: None,
    });
    assert_eq!(
        validate_intent_desired_reason(&over_cap),
        Some("section-over-cap")
    );
}

#[test]
fn published_replies_originate_valid_under_the_commit_gate() {
    // The engine emits no writes this increment; the commit gate proves the
    // outbound helper over the real publication (not a fixture copy), and
    // the canonical writer spells the publication while the independent
    // core byte count plus a decoder roundtrip pin it under that
    // precondition.
    let report = decode_request(&envelope(serde_json::json!([]))).expect("decodes");
    let mut engine = connected_engine("gen-1", HostCapabilities::default());
    let reply = match eval_report(&mut engine, &report) {
        WorldOutcome::Accepted(reply) => reply,
        other => panic!("expected accepted, got {other:?}"),
    };
    assert_eq!(validate_intent_desired_reason(&reply.intent_desired), None);
    let wire = reply_wire(&reply);
    // The pre-mutation bound covers the published bytes, including the
    // empty 19-byte `intentDesired` section inside the envelope slack.
    assert!(
        reply_upper_bound_v4(&report, 0, 0, report.screens.len(), 0, 0) >= wire.len(),
        "pre-mutation bound covers the published reply"
    );
}

#[test]
fn full_map_exact_and_bound_sizing() {
    use tiler_core::intent_data::IntentData;
    // Full retained map: three max-width rows (two saves, one explicit
    // clear) spell exact bytes through the genuine writer, the canonical
    // byte count stays exact, and the per-row max bound covers the section.
    let report = decode_request(&envelope(serde_json::json!([]))).expect("decodes");
    let mut engine = connected_engine("gen-1", HostCapabilities::default());
    let mut reply = match eval_report(&mut engine, &report) {
        WorldOutcome::Accepted(reply) => reply,
        other => panic!("expected accepted, got {other:?}"),
    };
    let max_id = "w".repeat(128);
    reply.intent_desired = vec![
        IntentDesire {
            win: WindowId(format!("a{max_id}", max_id = &max_id[1..])),
            data: Some(IntentData::new(Some(false), Some(false))),
        },
        IntentDesire {
            win: WindowId(format!("b{max_id}", max_id = &max_id[1..])),
            data: Some(IntentData::new(Some(false), None)),
        },
        IntentDesire {
            win: WindowId(format!("c{max_id}", max_id = &max_id[1..])),
            data: None,
        },
    ];
    assert_eq!(validate_intent_desired_reason(&reply.intent_desired), None);
    let wire = reply_wire(&reply);
    let mut empty_reply = reply.clone();
    empty_reply.intent_desired = Vec::new();
    let empty_wire = reply_wire(&empty_reply);
    let section_bytes = wire.len().saturating_sub(empty_wire.len());
    assert!(section_bytes <= 1 + max_intent_desired_bound(3, 0));
    assert_eq!(
        max_intent_desired_bound(3, 0),
        3 * MAX_INTENT_DESIRED_ROW_BYTES
    );
    assert_eq!(
        max_intent_desired_bound(3, 3),
        3 * MAX_INTENT_DESIRED_HOME_ROW_BYTES
    );
    assert_eq!(
        max_intent_desired_bound(3, 99),
        3 * MAX_INTENT_DESIRED_HOME_ROW_BYTES
    );
    assert!(
        reply_upper_bound_v4(&report, 0, 0, report.screens.len(), 0, 0)
            .saturating_add(max_intent_desired_bound(3, 0))
            >= wire.len(),
        "pre-mutation plus full-map reserve covers the wire"
    );
}

#[test]
fn worst_case_home_row_matches_home_row_bound() {
    use tiler_core::intent_data::{IntentData, IntentHome, MAX_HOME_IDENTITY_BYTES};
    // Widest homed row: 128-byte window id, widest bool words, ten-digit
    // ordinal, and four 256-byte identity fields of C0 controls (escaping
    // worst case at both JSON layers). The measured single-row wire delta
    // pins the home row bound exactly.
    let report = decode_request(&envelope(serde_json::json!([]))).expect("decodes");
    let mut engine = connected_engine("gen-1", HostCapabilities::default());
    let mut reply = match eval_report(&mut engine, &report) {
        WorldOutcome::Accepted(reply) => reply,
        other => panic!("expected accepted, got {other:?}"),
    };
    let field = "\u{1}".repeat(MAX_HOME_IDENTITY_BYTES);
    let worst = IntentData::new(Some(false), Some(false)).with_home(IntentHome {
        ordinal: u32::MAX,
        manufacturer: Some(field.clone()),
        model: Some(field.clone()),
        serial: Some(field.clone()),
        connector: Some(field),
    });
    let max_id = "w".repeat(128);
    reply.intent_desired = vec![IntentDesire {
        win: WindowId(max_id.clone()),
        data: Some(worst),
    }];
    assert_eq!(validate_intent_desired_reason(&reply.intent_desired), None);
    let wire = reply_wire(&reply);
    let mut empty_reply = reply.clone();
    empty_reply.intent_desired = Vec::new();
    let empty_wire = reply_wire(&empty_reply);
    let row_bytes = wire.len().saturating_sub(empty_wire.len());
    assert_eq!(row_bytes, MAX_INTENT_DESIRED_HOME_ROW_BYTES);
    assert_eq!(
        max_intent_desired_bound(1, 1),
        MAX_INTENT_DESIRED_HOME_ROW_BYTES
    );
}

#[test]
fn duplicate_keys_inside_intent_row_refuse_on_the_literal_wire() {
    // A `serde_json::Value` construction silently keeps the last duplicate,
    // so the witness must be literal wire: the strict transport parser
    // refuses decoded duplicates at every nesting depth.
    let base = envelope(serde_json::json!([]));
    for rows in [
        "[{\"win\":\"win-a\",\"data\":\"x\",\"data\":\"y\"}]",
        "[{\"win\":\"win-a\",\"win\":\"win-b\",\"data\":\"x\"}]",
        // Escaped spelling decodes to the same key, so it duplicates too.
        "[{\"win\":\"win-a\",\"data\":\"x\",\"\\u0064ata\":\"y\"}]",
    ] {
        let wire = base.replace("\"intentRecords\":[]", &format!("\"intentRecords\":{rows}"));
        let error = decode_request(&wire).expect_err("duplicate refuses");
        assert_eq!(error.kind, "malformed", "rows {rows}");
    }
}

#[test]
fn reused_seq_with_only_intent_bytes_changed_reuses_nothing() {
    // Same reqSeq with edited raw intent bytes is not a duplicate: the
    // digest separates every carried byte, so the engine refuses reuse and
    // keeps the prior cached reply and state for the true duplicate.
    let first = decode_request(&envelope(serde_json::json!([
        {"win": "win-a", "data": "{\"v\":1,\"float\":true,\"stickyPrior\":null}"},
    ])))
    .expect("decodes");
    let mut engine = connected_engine("gen-1", HostCapabilities::default());
    let reply = match eval_report(&mut engine, &first) {
        WorldOutcome::Accepted(reply) => reply,
        other => panic!("expected accepted, got {other:?}"),
    };
    let mut edited = first.clone();
    edited.intent_records[0].data = "{\"v\":1,\"float\":false,\"stickyPrior\":null}".to_owned();
    assert_ne!(edited, first);
    match eval_report(&mut engine, &edited) {
        WorldOutcome::Rejected { kind, .. } => assert_eq!(kind, "request-reused"),
        other => panic!("expected request-reused, got {other:?}"),
    }
    // The refused edit committed nothing: the identical original still hits
    // the cached reply byte-for-byte.
    match eval_report(&mut engine, &first) {
        WorldOutcome::Duplicate(cached) => assert_eq!(cached, reply),
        other => panic!("expected duplicate, got {other:?}"),
    }
}

#[test]
fn heavy_intent_report_refuses_oversized_without_mutation() {
    // Typed-direct heavy section (no wire involved): the real protocol
    // admission gate refuses before any convergence or slot work, so a
    // follow-up report still accepts on the unmutated engine.
    let mut base = decode_request(&envelope(serde_json::json!([]))).expect("decodes");
    base.intent_records = (0..10_000)
        .map(|i| IntentRecord {
            win: WindowId(format!("win-{i}")),
            data: "x".repeat(1024),
        })
        .collect();
    assert!(report_estimate_v4(&base) > 4 * 1024 * 1024);
    let mut engine = connected_engine("gen-1", HostCapabilities::default());
    let gate = ProtocolAdmissionGate::new();
    match engine
        .handle_report_with_gate_and_prepare(&base, &[], &gate, |_| {
            Ok::<(), std::convert::Infallible>(())
        })
        .unwrap_or_else(|e| match e {})
        .outcome
    {
        WorldOutcome::Rejected { kind, .. } => assert_eq!(kind, "oversized"),
        other => panic!("expected oversized, got {other:?}"),
    }
    // Untouched engine: the next sequence accepts normally.
    let mut next = decode_request(&envelope(serde_json::json!([]))).expect("decodes");
    next.request_seq = base.request_seq + 1;
    next.observation_seq = base.observation_seq + 1;
    next.request_id = "req-2".to_owned();
    match engine
        .handle_report_with_gate_and_prepare(&next, &[], &gate, |_| {
            Ok::<(), std::convert::Infallible>(())
        })
        .unwrap_or_else(|e| match e {})
        .outcome
    {
        WorldOutcome::Accepted(_) => {}
        other => panic!("expected accepted, got {other:?}"),
    }
}

#[test]
fn reply_upper_bound_adds_exactly_one_save_row() {
    let toggle_report = decode_request(&envelope(serde_json::json!([]))).expect("decodes");
    let mut with_toggle = toggle_report.clone();
    with_toggle.command_seq = Some(2);
    with_toggle.command = Some(tiler_core::world_report::WorldCommand::Operation(
        tiler_core::boundary::CoreCommand::ToggleFloat {
            window: tiler_core::directional::WindowSubject::Window(WindowId("win-a".to_owned())),
            float_rect: None,
        },
    ));
    let bound = max_intent_save_bound_v4(&with_toggle);
    assert!(bound > 0);
    assert_eq!(
        reply_upper_bound_v4(&with_toggle, 0, 1, 1, 0, 0)
            - reply_upper_bound_v4(&toggle_report, 0, 1, 1, 0, 0),
        (report_estimate_v4(&with_toggle) - report_estimate_v4(&toggle_report)) + bound
    );
}

#[test]
fn actual_one_save_reply_fits_protocol_gate_and_upper_bound() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("bound engine");
    let mut seed = decode_request(&envelope(serde_json::json!([]))).expect("decodes");
    let mut win_b = seed.windows[0].clone();
    win_b.window = WindowId("win-b".to_owned());
    seed.windows.push(win_b);
    let gate = ProtocolAdmissionGate::new();
    match engine
        .handle_report_with_gate_and_prepare(&seed, &[], &gate, |_| {
            Ok::<(), std::convert::Infallible>(())
        })
        .unwrap_or_else(|e| match e {})
        .outcome
    {
        WorldOutcome::Accepted(_) => {}
        other => panic!("expected accepted seed, got {other:?}"),
    }

    let mut input = seed.clone();
    input.request_id = "req-2".to_owned();
    input.request_seq = 2;
    input.observation_seq = 2;
    input.command_seq = Some(2);
    input.command = Some(tiler_core::world_report::WorldCommand::Operation(
        tiler_core::boundary::CoreCommand::ToggleFloat {
            window: tiler_core::directional::WindowSubject::Window(WindowId("win-a".to_owned())),
            float_rect: None,
        },
    ));
    let pre_bound = reply_upper_bound_v4(&input, 0, 1, input.screens.len(), 0, 0);
    let reply = match engine
        .handle_report_with_gate_and_prepare(&input, &[], &gate, |_| {
            Ok::<(), std::convert::Infallible>(())
        })
        .unwrap_or_else(|e| match e {})
        .outcome
    {
        WorldOutcome::Accepted(reply) => reply,
        other => panic!("expected accepted toggle, got {other:?}"),
    };
    assert_eq!(reply.intent_desired.len(), 1);
    assert_eq!(reply.intent_desired[0].win.0, "win-a");
    let wire = reply_wire(&reply);
    assert!(
        wire.len() <= pre_bound,
        "exact one-save reply {} fits pre-mutation upper bound {pre_bound}",
        wire.len()
    );
}
