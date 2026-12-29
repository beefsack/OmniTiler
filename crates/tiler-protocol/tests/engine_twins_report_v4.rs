//! Staged v4 report twins (unit 6): evidence for
//! [`validate_report_v4_reason`](tiler_core::world_report_v4_checks::validate_report_v4_reason),
//! [`grade_conflicting_windows_v4`](tiler_core::world_report_v4_checks::grade_conflicting_windows_v4),
//! [`report_digest_v4`](tiler_core::world_report_v4_checks::report_digest_v4),
//! and [`report_estimate_v4`](tiler_protocol::world_admission_sizing::report_estimate_v4)
//! over the `test-fixtures/world-wire/v4` WorldReport fixtures.
//! Offline only: no adapters, no live work, no engine.

use tiler_core::connection::{FactName, RawSettingValue};
use tiler_core::directional::{OutputId, WindowId};
use tiler_core::geometry::Rect;
use tiler_core::ids::NativeWorkspaceId;
use tiler_core::world_report::{
    ArrivalBracket, ArrivalLocation, AuthorityScope, FocusFeedback, HeldScreenRow,
    PresentationRowV4, RowDiagnostic, RowDiagnosticKind, RowDiagnosticLane, VisibilityFact,
    VisibilityReason, VisibilitySample, WorkspaceRef, WorldCommand, WorldReportV4,
};
use tiler_core::world_report_v4_checks::{
    grade_conflicting_windows_v4, report_digest_v4, validate_report_v4_reason,
};
use tiler_protocol::world_admission_sizing::{
    report_estimate_v4, report_estimate_v4_with_residual,
};
use tiler_protocol::world_protocol::{decode_report_v4, encode_report_v4};

fn fixture_root() -> std::path::PathBuf {
    std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../test-fixtures/world-wire/v4-active")
}

#[derive(serde::Deserialize)]
struct Manifest {
    fixtures: Vec<ManifestFixture>,
}

#[derive(serde::Deserialize)]
struct ManifestFixture {
    id: String,
    file: String,
    family: String,
    expectation: String,
}

fn world_fixtures() -> Vec<ManifestFixture> {
    let root = fixture_root();
    let manifest: Manifest = serde_json::from_str(
        &std::fs::read_to_string(root.join("manifest.json")).expect("v4 manifest reads"),
    )
    .expect("v4 manifest parses");
    manifest
        .fixtures
        .into_iter()
        .filter(|fixture| fixture.family == "WorldReport")
        .collect()
}

fn fixture_text(file: &str) -> String {
    std::fs::read_to_string(fixture_root().join(file)).expect("fixture reads")
}

fn decode_ok(file: &str) -> WorldReportV4 {
    decode_report_v4(&fixture_text(file))
        .expect("fixture decodes")
        .report
}

fn accepted_reports() -> Vec<(String, WorldReportV4)> {
    world_fixtures()
        .into_iter()
        .filter(|fixture| {
            fixture.expectation == "valid-wire" || fixture.expectation == "accepted-held-row"
        })
        .map(|fixture| {
            let report = decode_ok(&fixture.file);
            (fixture.id, report)
        })
        .collect()
}

/// Every accepted wire report passes the v4 gate, digests stably, encodes
/// within the sizing bound, and grades to no change under the permissive
/// capability set.
#[test]
fn v4_twins_accept_all_wire_reports() {
    for fixture in world_fixtures() {
        if fixture.expectation != "valid-wire" && fixture.expectation != "accepted-held-row" {
            continue;
        }
        let decoded = decode_report_v4(&fixture_text(&fixture.file)).expect("fixture decodes");
        assert_eq!(
            validate_report_v4_reason(&decoded.report),
            None,
            "{}",
            fixture.id
        );
        assert_eq!(
            report_digest_v4(&decoded.report),
            report_digest_v4(&decoded.report),
            "digest stable {}",
            fixture.id
        );
        let wire = encode_report_v4(&decoded).expect("fixture encodes");
        let estimate =
            report_estimate_v4_with_residual(&decoded.report, decoded.residual.as_deref());
        assert!(
            estimate >= wire.len(),
            "estimate covers wire {} ({} vs {})",
            fixture.id,
            estimate,
            wire.len()
        );
        assert!(
            grade_conflicting_windows_v4(&decoded.report, &[], true, true).is_none(),
            "permissive grade keeps {}",
            fixture.id
        );
    }
}

fn parse_caps(file: &str) -> (Vec<FactName>, bool, bool) {
    let value: serde_json::Value =
        serde_json::from_str(&fixture_text(file)).expect("handshake parses");
    let caps = &value["capabilities"];
    let unavailable = caps["unavailableFacts"]
        .as_array()
        .expect("unavailableFacts array")
        .iter()
        .map(|name| {
            FactName::parse(name.as_str().expect("fact name string")).expect("known fact name")
        })
        .collect();
    (
        unavailable,
        caps["nativeSticky"].as_bool().expect("nativeSticky bool"),
        caps["maximize"].as_bool().expect("maximize bool"),
    )
}

/// The three handshake-context conflicts grade exactly one window row into
/// `held_windows` with a scoped `ConflictingFact` diagnostic; the graded
/// report validates clean.
#[test]
fn v4_grade_moves_capability_conflicts_to_held() {
    let cases = [
        (
            "messages/invalid-unavailable-fact-contradiction.json",
            "messages/handshake-unavailable-facts.json",
        ),
        (
            "messages/invalid-executable-unavailable-value.json",
            "messages/handshake-unavailable-facts.json",
        ),
        (
            "messages/invalid-sticky-projected-fact.json",
            "messages/handshake-sticky-native-free.json",
        ),
    ];
    for (report_file, handshake_file) in cases {
        let report = decode_ok(report_file);
        assert!(report.held_windows.is_empty(), "{report_file}");
        let (unavailable, native_sticky, maximize) = parse_caps(handshake_file);
        let graded = grade_conflicting_windows_v4(&report, &unavailable, native_sticky, maximize)
            .expect("conflict grades");
        assert_eq!(graded.held_windows.len(), 1, "{report_file}");
        let held = &graded.held_windows[0];
        assert_eq!(
            held.kind,
            RowDiagnosticKind::ConflictingFact,
            "{report_file}"
        );
        let diagnostic = held.diagnostic.as_ref().expect("scoped diagnostic");
        assert_eq!(
            diagnostic.kind,
            RowDiagnosticKind::ConflictingFact,
            "{report_file}"
        );
        assert_eq!(
            diagnostic.id.as_deref(),
            Some(held.window.0.as_str()),
            "{report_file}"
        );
        assert_eq!(
            graded.windows.len() + 1,
            report.windows.len(),
            "{report_file}"
        );
        assert_eq!(validate_report_v4_reason(&graded), None, "{report_file}");
    }
}

/// Mutating a decoded report trips each v4 validation family with its fixed
/// token.
#[test]
fn v4_validate_rejects_mutated_reports() {
    let mut version = decode_ok("messages/report-observe.json");
    version.contract_version = 3;
    assert_eq!(
        validate_report_v4_reason(&version),
        Some("version-mismatch")
    );

    let mut over_cap = decode_ok("messages/report-observe.json");
    over_cap
        .closed
        .extend((0..10_001).map(|i| WindowId(format!("win-over-cap-{i}"))));
    assert_eq!(
        validate_report_v4_reason(&over_cap),
        Some("section-over-cap")
    );

    let mut unpaired = decode_ok("messages/report-renderer-window.json");
    unpaired.command = None;
    unpaired.command_seq = None;
    assert_eq!(
        validate_report_v4_reason(&unpaired),
        Some("command-pair-invalid")
    );

    let mut bad_ordinal = decode_ok("messages/invalid-frame-missing-op.json");
    assert_eq!(bad_ordinal.held_attempts.len(), 1);
    bad_ordinal.held_attempts[0].ordinal = usize::MAX;
    assert_eq!(
        validate_report_v4_reason(&bad_ordinal),
        Some("held-ordinal-invalid")
    );

    let (_, mut pager) = accepted_reports()
        .into_iter()
        .find(|(_, report)| matches!(report.presentation, PresentationRowV4::Valid(_)))
        .expect("valid presentation fixture");
    let PresentationRowV4::Valid(ref mut ingress) = pager.presentation else {
        unreachable!();
    };
    ingress
        .pager_order
        .extend((0..1025).map(|i| WindowId(format!("win-pager-{i}"))));
    assert_eq!(
        validate_report_v4_reason(&pager),
        Some("presentation-order-over-cap")
    );

    let mut dup_native = decode_ok("messages/invalid-native-order-known.json");
    assert_eq!(dup_native.held_native.len(), 1);
    dup_native
        .held_native
        .push(dup_native.held_native[0].clone());
    assert_eq!(
        validate_report_v4_reason(&dup_native),
        Some("duplicate-native")
    );
}

/// Flipping one field in each lane family changes the digest.
#[test]
fn v4_digest_sees_each_lane_family() {
    let reports = accepted_reports();
    fn find_with(
        reports: &[(String, WorldReportV4)],
        pick: impl Fn(&WorldReportV4) -> bool,
    ) -> WorldReportV4 {
        reports
            .iter()
            .find(|entry| pick(&entry.1))
            .expect("lane fixture")
            .1
            .clone()
    }
    let find = |pick: &dyn Fn(&WorldReportV4) -> bool| find_with(&reports, pick);

    let mut screen = find(&|report| !report.screens.is_empty());
    let before = report_digest_v4(&screen);
    screen.screens[0].scale += 1.0;
    assert_ne!(report_digest_v4(&screen), before, "screen");

    let mut window = find(&|report| !report.windows.is_empty());
    let before = report_digest_v4(&window);
    let minimized = window.windows[0].minimized.unwrap_or(false);
    window.windows[0].minimized = Some(!minimized);
    assert_ne!(report_digest_v4(&window), before, "window");

    let mut native = find(&|report| !report.native.is_empty());
    let before = report_digest_v4(&native);
    if native.native[0].current_native.is_some() {
        native.native[0].current_native = None;
    } else {
        native.native[0].current_native = Some("native-digest-probe".to_owned());
    }
    assert_ne!(report_digest_v4(&native), before, "native");

    let mut held_native = find(&|report| !report.held_native.is_empty());
    let before = report_digest_v4(&held_native);
    held_native.held_native[0].ordinal = held_native.held_native[0].ordinal.wrapping_add(1);
    assert_ne!(report_digest_v4(&held_native), before, "held_native");

    let mut attempt = find(&|report| !report.frames.is_empty());
    let before = report_digest_v4(&attempt);
    attempt.frames[0].attempt_id = attempt.frames[0].attempt_id.wrapping_add(1);
    assert_ne!(report_digest_v4(&attempt), before, "attempt");

    let mut held_attempt = find(&|report| !report.held_attempts.is_empty());
    let before = report_digest_v4(&held_attempt);
    held_attempt.held_attempts[0].ordinal = held_attempt.held_attempts[0].ordinal.wrapping_add(1);
    assert_ne!(report_digest_v4(&held_attempt), before, "held_attempts");

    let mut presentation =
        find(&|report| matches!(report.presentation, PresentationRowV4::Valid(_)));
    let before = report_digest_v4(&presentation);
    let PresentationRowV4::Valid(ref mut ingress) = presentation.presentation else {
        unreachable!();
    };
    ingress.chord_held = !ingress.chord_held;
    assert_ne!(report_digest_v4(&presentation), before, "presentation");

    let mut renderer = find(&|report| report.renderer_input.is_some());
    let before = report_digest_v4(&renderer);
    renderer.renderer_input.as_mut().expect("renderer").rev += 1;
    assert_ne!(report_digest_v4(&renderer), before, "renderer_input");
}

/// Prevalidation sizing stays total on non-finite typed and held scalars and
/// counts surrounding held structure without collapsing.
#[test]
fn v4_estimate_nonfinite_total_and_held_structure_delta() {
    use tiler_protocol::world_report_residual::WorldReportResidual;

    let mut report = decode_ok("messages/report-observe.json");
    report.screens[0].scale = f64::NAN;
    report.held_screens.push(HeldScreenRow {
        output: OutputId("out-held".to_owned()),
        ordinal: 1,
        diagnostic: RowDiagnostic {
            scope: AuthorityScope::Output(OutputId("out-held".to_owned())),
            row: RowDiagnosticLane::Screen,
            id: Some("out-held".to_owned()),
            kind: RowDiagnosticKind::InvalidFact,
        },
    });
    let residual = WorldReportResidual {
        held_screen_fields: vec![(
            1,
            vec![("scale".to_owned(), RawSettingValue::Number(f64::INFINITY))],
        )],
        ..Default::default()
    };
    assert!(report_estimate_v4_with_residual(&report, Some(&residual)) > 0);
    assert_eq!(
        validate_report_v4_reason(&report),
        Some("screen-scale-invalid")
    );

    let big = "s".repeat(1000);
    let nested = RawSettingValue::Object(vec![
        ("big".to_owned(), RawSettingValue::String(big.clone())),
        ("bad".to_owned(), RawSettingValue::Number(f64::NAN)),
    ]);
    let mut structure = decode_ok("messages/report-observe.json");
    let before = report_estimate_v4(&structure);
    structure.held_screens.push(HeldScreenRow {
        output: OutputId("out-held".to_owned()),
        ordinal: 1,
        diagnostic: RowDiagnostic {
            scope: AuthorityScope::Output(OutputId("out-held".to_owned())),
            row: RowDiagnosticLane::Screen,
            id: Some("out-held".to_owned()),
            kind: RowDiagnosticKind::InvalidFact,
        },
    });
    let structure_residual = WorldReportResidual {
        held_screen_fields: vec![(1, vec![("extra".to_owned(), nested)])],
        ..Default::default()
    };
    let expected_delta = serde_json::to_string(&serde_json::json!({
        "extra": {
            "big": big,
            "bad": null,
        }
    }))
    .expect("json")
    .len();
    assert_eq!(
        report_estimate_v4_with_residual(&structure, Some(&structure_residual)) - before,
        expected_delta
    );

    // Mixed held screen + held window + held native + held attempt + held presentation
    // charges residual.estimate_bytes once.
    let mut mixed = structure.clone();
    mixed.presentation = tiler_core::world_report::PresentationRowV4::Held(
        tiler_core::world_report::HeldPresentationRow {
            kind: RowDiagnosticKind::InvalidFact,
            diagnostic: None,
        },
    );
    let mixed_residual = WorldReportResidual {
        held_screen_fields: structure_residual.held_screen_fields.clone(),
        held_window_fields: vec![(
            0,
            vec![(
                "title".to_owned(),
                RawSettingValue::String("held-title".to_owned()),
            )],
        )],
        held_native_fields: vec![(
            0,
            vec![(
                "out".to_owned(),
                RawSettingValue::String("out-held".to_owned()),
            )],
        )],
        held_attempt_fields: vec![(
            tiler_core::world_report::AttemptLaneV4::Member,
            0,
            vec![(
                "op".to_owned(),
                RawSettingValue::String("op-held".to_owned()),
            )],
        )],
        roster_feedback: None,
        held_presentation_fields: Some(vec![(
            "witness".to_owned(),
            RawSettingValue::String("bad-const".to_owned()),
        )]),
    };
    let expected_pres_delta = serde_json::to_string(&serde_json::json!({
        "witness": "bad-const"
    }))
    .expect("json")
    .len();
    let expected_win_delta = serde_json::to_string(&serde_json::json!({
        "title": "held-title"
    }))
    .expect("json")
    .len();
    let expected_native_delta = serde_json::to_string(&serde_json::json!({
        "out": "out-held"
    }))
    .expect("json")
    .len();
    let expected_attempt_delta = serde_json::to_string(&serde_json::json!({
        "op": "op-held"
    }))
    .expect("json")
    .len();
    assert_eq!(
        report_estimate_v4_with_residual(&mixed, Some(&mixed_residual))
            - report_estimate_v4(&mixed),
        expected_delta
            + expected_win_delta
            + expected_native_delta
            + expected_attempt_delta
            + expected_pres_delta
    );
}

/// Focus-feedback sizing delta matches the checked canonical wire encoder
/// across both output and native arrival arms.
#[test]
fn v4_estimate_delta_matches_encoded_focus_feedback() {
    let null_sample = |obs| VisibilitySample {
        obs,
        lifetime_matched: None,
        visibility: VisibilityFact {
            visible: None,
            suppression_owned: None,
        },
        minimized: None,
        host_hidden: None,
    };
    let row_out = FocusFeedback {
        id: "fb-1".to_owned(),
        target: Some(WindowId("win-a".to_owned())),
        revision: 7,
        disposition: tiler_core::world_report::FocusDisposition::Called {
            setter: tiler_core::world_report::FrameSetter::Accepted,
            reason: VisibilityReason::Empty,
        },
        pre: Some(WindowId("win-f".to_owned())),
        post: None,
        foreground_proven: true,
        arrival: vec![ArrivalBracket {
            window: WindowId("win-a".to_owned()),
            obs: 3,
            before: VisibilitySample {
                obs: 3,
                lifetime_matched: Some(true),
                visibility: VisibilityFact {
                    visible: Some(true),
                    suppression_owned: None,
                },
                minimized: Some(false),
                host_hidden: None,
            },
            location: ArrivalLocation::Output {
                out: Some(OutputId("out-a".to_owned())),
            },
            frame: Some(Rect {
                x: 0,
                y: 0,
                w: 40,
                h: 90,
            }),
            after: VisibilitySample {
                obs: 3,
                lifetime_matched: None,
                visibility: VisibilityFact {
                    visible: None,
                    suppression_owned: None,
                },
                minimized: None,
                host_hidden: Some(true),
            },
        }],
        attempt_ms: 9,
    };
    let bracket_native_home = ArrivalBracket {
        window: WindowId("win-b".to_owned()),
        obs: 44,
        before: null_sample(44),
        location: ArrivalLocation::Native {
            home: Some(WorkspaceRef::Native {
                output: OutputId("out-a".to_owned()),
                workspace: NativeWorkspaceId::parse("ws-1").expect("native workspace"),
            }),
        },
        frame: None,
        after: null_sample(44),
    };
    let mut bracket_native_null = bracket_native_home.clone();
    bracket_native_null.window = WindowId("win-c".to_owned());
    bracket_native_null.obs = 5;
    bracket_native_null.location = ArrivalLocation::Native { home: None };
    let row_native = FocusFeedback {
        id: "fb-2".to_owned(),
        target: Some(WindowId("win-b".to_owned())),
        revision: 12345,
        disposition: tiler_core::world_report::FocusDisposition::NotCalled {
            reason: tiler_core::world_report::FocusNoCallReason::Unreadable,
        },
        pre: None,
        post: Some(WindowId("win-g".to_owned())),
        foreground_proven: false,
        arrival: vec![bracket_native_home, bracket_native_null],
        attempt_ms: 100,
    };

    let bare = decode_report_v4(&fixture_text("messages/report-empty.json")).expect("bare decodes");
    let wire_bare = encode_report_v4(&bare).expect("bare encodes");

    let mut with_out = bare.clone();
    with_out.report.focus_feedback = vec![row_out.clone()];
    let wire_out = encode_report_v4(&with_out).expect("with_out encodes");
    assert_eq!(
        report_estimate_v4(&with_out.report) - report_estimate_v4(&bare.report),
        wire_out.len() - wire_bare.len()
    );

    let mut with_both = bare.clone();
    with_both.report.focus_feedback = vec![row_out, row_native];
    let wire_both = encode_report_v4(&with_both).expect("with_both encodes");
    assert_eq!(
        report_estimate_v4(&with_both.report) - report_estimate_v4(&with_out.report),
        wire_both.len() - wire_out.len()
    );
}

/// Toggle-maximize command sizing delta covers the checked canonical wire delta.
#[test]
fn v4_estimate_delta_covers_toggle_maximize_command() {
    let bare = decode_report_v4(&fixture_text("messages/report-empty.json")).expect("bare decodes");
    let wire_bare = encode_report_v4(&bare).expect("bare encodes");

    let mut with_cmd = bare.clone();
    with_cmd.report.command_seq = Some(6);
    with_cmd.report.command = Some(WorldCommand::ToggleMaximize {
        window: tiler_core::directional::WindowSubject::Window(WindowId("win-a".to_owned())),
    });
    let wire_cmd = encode_report_v4(&with_cmd).expect("with_cmd encodes");

    assert!(
        report_estimate_v4(&with_cmd.report) - report_estimate_v4(&bare.report)
            >= wire_cmd.len() - wire_bare.len()
    );
}

#[test]
fn typed_admission_caps_action_outputs_at_max_world_screens() {
    use tiler_core::world_engine::{WorldEngine, WorldOutcome};
    use tiler_protocol::connection_protocol::{decode_handshake_request, decode_settings};
    use tiler_protocol::world_admission::handle_report_checked;

    let cap = tiler_core::world_report::MAX_WORLD_SCREENS;
    let mut engine = WorldEngine::new("generation-a").expect("engine");
    engine.handshake(
        &decode_handshake_request(&fixture_text("messages/handshake-emulated.json"))
            .expect("handshake"),
    );
    engine
        .handle_settings(
            &decode_settings(&fixture_text("messages/settings-defaults.json")).expect("settings"),
        )
        .expect("apply settings");

    let mut at_cap = decode_ok("messages/report-observe.json");
    at_cap.action_outputs = (0..cap).map(|i| OutputId(format!("out-{i}"))).collect();
    let accepted = handle_report_checked(&mut engine, &at_cap, &[]);
    assert!(
        matches!(accepted.outcome, WorldOutcome::Accepted(_)),
        "actionOutputs at cap should be accepted, got {:?}",
        accepted.outcome
    );

    let mut over_cap = at_cap;
    over_cap.observation_seq += 1;
    over_cap.request_seq += 1;
    over_cap.request_id = "request-b".to_owned();
    over_cap.action_outputs.push(OutputId(format!("out-{cap}")));
    let rejected = handle_report_checked(&mut engine, &over_cap, &[]);
    assert_eq!(
        rejected.outcome,
        WorldOutcome::Rejected {
            kind: "snapshot-invalid",
            message: "section-over-cap",
        }
    );
}
