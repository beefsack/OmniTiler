//! Neutral active-v4 shell-surface conformance (W4 Option 2).
//!
//! Shared fixture:
//! `test-fixtures/world-wire/v4-active/scenarios/neutral-shell-surface.json`
//! (new file; the manifest and every pre-existing fixture byte are
//! untouched by this unit). The fixture carries one verbatim base
//! report (the valid `report-observe` shape) plus per-case window
//! overrides and step foreground/sequence stamps; each assembled step
//! report is genuine strict wire, exactly as in the retained-intent
//! producer pattern. Every message is driven through the genuine
//! strict codecs (`decode_handshake_request`, `decode_settings`,
//! `decode_report_v4`, `encode_reply_v4`/`decode_reply_v4`) into a real
//! [`WorldEngine`] bound by the decoded handshake and settings — no
//! mock engine and no parsing-only assertions.
//!
//! Rules under test: `Desktop`/`Dock` kinds exclude membership and
//! suppress the foreground border; a supported `shellSurface` that is
//! known-true or null suppresses only the border (the window stays a
//! controlled tiled member, never held or floated); known-false or
//! declared-unavailable `shellSurface` has no shell effect; an unowned
//! `Dialog` stays an admitted float (public membership `Untouched`,
//! floating, no tile allocation); window class/executable text is
//! never border or admission authority; a window whose `processId`
//! equals the handshake's own identity is still excluded. Ordinary
//! siblings ride every snapshot, and known-false/unavailable/dialog
//! foregrounds prove the positive visible border with a joined witness.
//!
//! Offline only: no adapters, no live work.

use tiler_core::connection::{FactName, SettingsStatus};
use tiler_core::world_engine::WorldEngine;
use tiler_core::world_report::{BorderHideReasonV4, ScopeAuthority, WorldReplyV4};
use tiler_protocol::connection_protocol::{decode_handshake_request, decode_settings};
use tiler_protocol::world_protocol::{
    DecodedReplyV4, WorldOutcome, decode_reply_v4, decode_report_v4, encode_reply_v4,
};

const EXPECTED_CASE_IDS: [&str; 4] = [
    "desktop-dock-exclude-and-shell-border",
    "normal-shell-surface-supported-shared-metadata",
    "normal-shell-surface-unavailable",
    "unowned-dialog-float",
];

fn fixture_path() -> std::path::PathBuf {
    std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../test-fixtures/world-wire/v4-active/scenarios/neutral-shell-surface.json")
}

fn fixture() -> serde_json::Value {
    serde_json::from_str(&std::fs::read_to_string(fixture_path()).expect("fixture reads"))
        .expect("fixture parses")
}

fn as_bool(value: &serde_json::Value, what: &str) -> bool {
    value
        .as_bool()
        .unwrap_or_else(|| panic!("{what} is a bool, got {value}"))
}

fn as_str<'a>(value: &'a serde_json::Value, what: &str) -> &'a str {
    value
        .as_str()
        .unwrap_or_else(|| panic!("{what} is a string, got {value}"))
}

fn field<'a>(value: &'a serde_json::Value, key: &str) -> &'a serde_json::Value {
    value
        .get(key)
        .unwrap_or_else(|| panic!("missing field {key} in {value}"))
}

fn handshake_wire(doc: &serde_json::Value, case: &serde_json::Value) -> String {
    let key = as_str(field(case, "handshake"), "handshake");
    field(field(doc, "handshakes"), key).to_string()
}

/// Assemble one step's genuine report wire: the verbatim base report
/// with the case's window overrides applied to the template window,
/// sequence stamps, and the step foreground stamped into `focused`
/// and the presentation foreground/witness/pager lanes.
fn assembled_step_wire(
    doc: &serde_json::Value,
    case: &serde_json::Value,
    step: &serde_json::Value,
) -> String {
    let step_id = as_str(field(step, "id"), "step id");
    let seq = as_str(field(step, "seq"), "seq");
    let foreground = as_str(field(step, "foreground"), "foreground");
    let mut value = field(doc, "baseReport").clone();
    let base_windows = field(&value, "windows")
        .as_array()
        .expect("base windows array");
    assert_eq!(
        base_windows.len(),
        1,
        "base report carries one template window"
    );
    let template = base_windows[0].clone();
    let frame = field(field(&value, "presentation"), "frame").clone();

    let overrides = field(case, "windows")
        .as_array()
        .unwrap_or_else(|| panic!("{step_id} case windows array"));
    assert!(!overrides.is_empty(), "{step_id}: case windows present");
    let mut windows = Vec::with_capacity(overrides.len());
    for entry in overrides {
        let mut win = template.clone();
        for (key, override_value) in entry
            .as_object()
            .unwrap_or_else(|| panic!("{step_id} window override object"))
        {
            win[key] = override_value.clone();
        }
        windows.push(win);
    }
    value["windows"] = serde_json::Value::Array(windows);
    value["obs"] = serde_json::json!(seq);
    value["reqSeq"] = serde_json::json!(seq);
    value["req"] = serde_json::json!(format!("request-{seq}"));
    value["focused"] = serde_json::json!(foreground);
    let presentation = field(&value, "presentation")
        .as_object()
        .expect("base presentation object")
        .clone();
    let mut presentation = serde_json::Value::Object(presentation);
    presentation["foreground"] = serde_json::json!(foreground);
    presentation["pagerOrder"] = serde_json::json!([foreground]);
    presentation["pagerFrames"] = serde_json::json!([{"win": foreground, "live": frame}]);
    presentation["witness"] = serde_json::json!({
        "win": foreground,
        "obs": seq,
        "frame": frame,
        "foreground": foreground,
    });
    value["presentation"] = presentation;
    value.to_string()
}

fn expected_border_reason(value: &serde_json::Value) -> Option<BorderHideReasonV4> {
    match value {
        serde_json::Value::Null => None,
        serde_json::Value::String(token) if token == "shell" => Some(BorderHideReasonV4::Shell),
        other => panic!("closed border-reason vocabulary, got {other}"),
    }
}

fn expected_subject(value: &serde_json::Value) -> Option<&str> {
    match value {
        serde_json::Value::Null => None,
        serde_json::Value::String(win) => Some(win.as_str()),
        other => panic!("border subject is a string or null, got {other}"),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExpectedAuthority {
    Controlled,
    Untouched,
    NotControlled,
}

fn expected_authority(value: &serde_json::Value) -> ExpectedAuthority {
    match as_str(value, "authority") {
        "controlled" => ExpectedAuthority::Controlled,
        "untouched" => ExpectedAuthority::Untouched,
        "not-controlled" => ExpectedAuthority::NotControlled,
        other => panic!("closed authority vocabulary, got {other}"),
    }
}

/// Strict reply codec round-trip: the genuine engine product encodes
/// canonically and decodes back to the identical typed reply.
fn reply_wire_round_trips(reply: &WorldReplyV4, step: &str) {
    let decoded = DecodedReplyV4 {
        roster_plan: None,
        reply: reply.clone(),
    };
    let wire =
        encode_reply_v4(&decoded).unwrap_or_else(|error| panic!("{step} reply encodes: {error:?}"));
    assert_eq!(
        decode_reply_v4(&wire).unwrap_or_else(|error| panic!("{step} reply decodes: {error:?}")),
        decoded,
        "{step} wire round-trips to the identical typed reply"
    );
}

fn drive_step(
    engine: &mut WorldEngine,
    report_wire: &str,
    step: &str,
) -> (tiler_core::world_report::WorldReportV4, WorldReplyV4) {
    let decoded = decode_report_v4(report_wire)
        .unwrap_or_else(|error| panic!("{step} report decodes strictly: {error:?}"));
    let gate = tiler_protocol::world_admission::ProtocolAdmissionGate::new();
    let reply = match engine
        .handle_report_with_gate_and_prepare(&decoded.report, &[], &gate, |_| {
            Ok::<(), std::convert::Infallible>(())
        })
        .unwrap_or_else(|e| match e {})
        .outcome
    {
        WorldOutcome::Accepted(reply) => reply,
        other => panic!("{step}: expected accepted, got {other:?}"),
    };
    reply_wire_round_trips(&reply, step);
    (decoded.report, reply)
}

fn assert_step_expectations(
    case_id: &str,
    step_id: &str,
    report: &tiler_core::world_report::WorldReportV4,
    reply: &WorldReplyV4,
    expect: &serde_json::Value,
) {
    let where_ = format!("{case_id}/{step_id}");

    // The snapshot is never empty: at least one controlled row rides
    // alongside any excluded window, so absence of control is a verdict
    // about that window, not an empty reply.
    assert!(
        reply
            .windows
            .iter()
            .any(|row| row.membership_authority == ScopeAuthority::Controlled),
        "{where_}: snapshot carries a controlled sibling"
    );

    let windows = expect
        .get("windows")
        .and_then(serde_json::Value::as_object)
        .unwrap_or_else(|| panic!("{where_} expect.windows object"));
    for (win, want) in windows {
        // Fixture coherence: every expected window rides the report.
        assert!(
            report.windows.iter().any(|fact| fact.window.0 == *win),
            "{where_}: {win} rides the strict report"
        );
        let authority = expected_authority(field(want, "authority"));
        let floating = as_bool(field(want, "floating"), "floating");
        let allocated = as_bool(field(want, "allocated"), "allocated");
        let rows: Vec<_> = reply
            .windows
            .iter()
            .filter(|row| row.lifetime.0 == *win)
            .collect();
        match authority {
            ExpectedAuthority::Controlled | ExpectedAuthority::Untouched => {
                let want_authority = if authority == ExpectedAuthority::Controlled {
                    ScopeAuthority::Controlled
                } else {
                    ScopeAuthority::Untouched
                };
                assert_eq!(rows.len(), 1, "{where_}: {win} publishes one row");
                let row = rows[0];
                assert_eq!(
                    row.membership_authority, want_authority,
                    "{where_}: {win} authority, got {:?}",
                    row.membership_authority
                );
                assert_eq!(row.floating, floating, "{where_}: {win} floating");
                assert_eq!(
                    row.allocation.is_some(),
                    allocated,
                    "{where_}: {win} allocated"
                );
            }
            ExpectedAuthority::NotControlled => {
                assert!(
                    !rows
                        .iter()
                        .any(|row| row.membership_authority == ScopeAuthority::Controlled),
                    "{where_}: {win} never controlled, got {rows:?}"
                );
                for row in &rows {
                    assert_eq!(row.floating, floating, "{where_}: {win} floating");
                    assert_eq!(
                        row.allocation.is_some(),
                        allocated,
                        "{where_}: {win} allocated"
                    );
                }
            }
        }
    }

    let border = field(expect, "border");
    let visible = as_bool(field(border, "visible"), "border.visible");
    assert_eq!(
        reply.presentation.border.visible, visible,
        "{where_} border"
    );
    assert_eq!(
        reply.presentation.border.reason,
        expected_border_reason(field(border, "reason")),
        "{where_} border reason"
    );
    assert_eq!(
        reply
            .presentation
            .border
            .subject
            .as_ref()
            .map(|id| id.0.as_str()),
        expected_subject(field(border, "subject")),
        "{where_} border subject"
    );
    if visible {
        // Positive border: a real anchored descriptor, not just a flag.
        assert!(
            reply.presentation.border.witness.is_some(),
            "{where_}: visible border carries the joined witness"
        );
        assert!(
            reply.presentation.border.width.is_some(),
            "{where_}: visible border carries a width"
        );
    }
}

#[test]
fn neutral_shell_surface_cases_drive_real_engine() {
    let doc = fixture();
    assert_eq!(
        as_str(field(&doc, "format"), "format"),
        "world-wire-v4-neutral-shell-conformance"
    );
    let generation = as_str(field(&doc, "generation"), "generation").to_owned();
    let settings =
        decode_settings(&field(&doc, "settings").to_string()).expect("settings decode strictly");

    let cases = field(&doc, "cases").as_array().expect("cases array");
    let case_ids: Vec<&str> = cases
        .iter()
        .map(|case| as_str(field(case, "id"), "case id"))
        .collect();
    assert_eq!(case_ids, EXPECTED_CASE_IDS, "closed case census");

    for case in cases {
        let case_id = as_str(field(case, "id"), "case id");
        let unavailable = as_bool(
            field(case, "shellSurfaceUnavailable"),
            "shellSurfaceUnavailable",
        );
        let handshake = decode_handshake_request(&handshake_wire(&doc, case))
            .unwrap_or_else(|error| panic!("{case_id} handshake decodes strictly: {error:?}"));
        assert_eq!(
            handshake
                .capabilities
                .unavailable_facts
                .contains(&FactName::ShellSurface),
            unavailable,
            "{case_id}: decoded handshake declares shellSurface availability"
        );

        let mut engine = WorldEngine::new(&generation).expect("generation seeds");
        let handshake_reply = engine.handshake(&handshake);
        assert_eq!(handshake_reply.kind, None, "{case_id}: handshake accepted");
        assert_eq!(
            handshake_reply.generation.as_deref(),
            Some(generation.as_str()),
            "{case_id}: handshake binds the fixture generation"
        );
        let settings_reply = engine
            .handle_settings(&settings)
            .unwrap_or_else(|| panic!("{case_id} settings admitted"));
        assert_eq!(
            settings_reply.status,
            SettingsStatus::Accepted,
            "{case_id}: settings accepted"
        );
        assert!(
            settings_reply.diagnostics.is_empty(),
            "{case_id}: settings carry no diagnostics: {:?}",
            settings_reply.diagnostics
        );

        let steps = field(case, "steps")
            .as_array()
            .unwrap_or_else(|| panic!("{case_id} steps array"));
        assert!(!steps.is_empty(), "{case_id}: steps present");
        for step in steps {
            let step_id = as_str(field(step, "id"), "step id");
            let label = format!("{case_id}/{step_id}");
            let report_wire = assembled_step_wire(&doc, case, step);
            let (report, reply) = drive_step(&mut engine, &report_wire, &label);
            assert_step_expectations(case_id, step_id, &report, &reply, field(step, "expect"));
        }
    }
}

/// The class/executable authority guard, stated directly on typed
/// facts: the shared-metadata pair carries identical class, executable,
/// title, app and process identity and differs only in `shellSurface`.
/// Only the known-true surface loses its border (asserted in the case
/// driver above); neither window is excluded or floated by resemblance.
#[test]
fn shared_metadata_pair_differs_only_by_shell_surface() {
    let doc = fixture();
    let cases = field(&doc, "cases").as_array().expect("cases array");
    let case = |id: &str| {
        cases
            .iter()
            .find(|case| field(case, "id").as_str() == Some(id))
            .unwrap_or_else(|| panic!("case {id} present"))
    };
    let first_report = |case: &serde_json::Value| {
        let step = field(case, "steps")
            .as_array()
            .expect("steps")
            .first()
            .expect("first step");
        let wire = assembled_step_wire(&doc, case, step);
        decode_report_v4(&wire)
            .expect("report decodes strictly")
            .report
    };
    let fact = |report: &tiler_core::world_report::WorldReportV4, win: &str| {
        report
            .windows
            .iter()
            .find(|fact| fact.window.0 == win)
            .unwrap_or_else(|| panic!("{win} rides the report"))
            .clone()
    };

    let shared = first_report(case("normal-shell-surface-supported-shared-metadata"));
    let shelled = fact(&shared, "win-shared-true");
    let unshelled = fact(&shared, "win-shared-false");
    assert_eq!(shelled.class, unshelled.class, "identical class metadata");
    assert_eq!(
        shelled.executable, unshelled.executable,
        "identical executable metadata"
    );
    assert_eq!(shelled.title, unshelled.title, "identical title metadata");
    assert_eq!(shelled.app_id, unshelled.app_id, "identical app metadata");
    assert_eq!(
        shelled.process_id, unshelled.process_id,
        "identical process metadata"
    );
    assert_eq!(
        shelled.window_type, unshelled.window_type,
        "identical kind metadata"
    );
    assert_eq!(shelled.shell_surface, Some(true), "contrasting shell fact");
    assert_eq!(
        unshelled.shell_surface,
        Some(false),
        "contrasting shell fact"
    );

    // Declared-unavailable route: the decoded handshake lists
    // `shellSurface` and every window row carries the null the
    // declaration requires.
    let unavailable_case = case("normal-shell-surface-unavailable");
    let handshake = decode_handshake_request(&handshake_wire(&doc, unavailable_case))
        .expect("handshake decodes strictly");
    assert!(
        handshake
            .capabilities
            .unavailable_facts
            .contains(&FactName::ShellSurface),
        "shellSurface declared unavailable"
    );
    let unavailable = first_report(unavailable_case);
    assert!(
        unavailable
            .windows
            .iter()
            .all(|fact| fact.shell_surface.is_none()),
        "unavailable facts ride null"
    );

    // Own-process exclusion rides the decoded handshake identity: the
    // own window's processId is exactly the handshake's own pid.
    let desktop_case = case("desktop-dock-exclude-and-shell-border");
    let own_handshake = decode_handshake_request(&handshake_wire(&doc, desktop_case))
        .expect("handshake decodes strictly");
    let own_pid = own_handshake
        .application_identity
        .process_id
        .clone()
        .expect("handshake carries an own pid");
    let desktop_report = first_report(desktop_case);
    let own_fact = fact(&desktop_report, "win-own");
    assert_eq!(
        own_fact.process_id.as_deref(),
        Some(own_pid.as_str()),
        "own window carries the handshake pid"
    );
}
