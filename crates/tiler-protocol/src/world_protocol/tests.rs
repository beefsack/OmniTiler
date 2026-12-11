use super::*;

#[test]
fn u64_decimal_rejects_floats_and_formats() {
    assert_eq!(parse_u64_decimal("0"), Some(0));
    assert_eq!(parse_u64_decimal("7"), Some(7));
    assert_eq!(parse_u64_decimal(&u64::MAX.to_string()), Some(u64::MAX));
    assert_eq!(parse_u64_decimal(""), None);
    assert_eq!(parse_u64_decimal("007"), None);
    assert_eq!(parse_u64_decimal("-1"), None);
    assert_eq!(parse_u64_decimal("+1"), None);
    assert_eq!(parse_u64_decimal(" 1"), None);
    assert_eq!(parse_u64_decimal("18446744073709551616"), None);
    assert_eq!(parse_u64_decimal("99999999999999999999"), None);
}

#[test]
fn error_body_is_bounded_without_payload() {
    let body = encode_error("generation-mismatch", "message", "gen-1");
    assert!(body.len() < 512);
    let parsed: serde_json::Value = serde_json::from_str(&body).expect("valid JSON");
    assert_eq!(parsed["outcome"], "rejected");
    assert_eq!(parsed["gen"], "gen-1");
}

#[test]
fn switch_settled_v4_writer_emits_exact_bytes() {
    use tiler_core::directional::WindowId;
    use tiler_core::world_report::{BorderPresentationV4, SwitchEvent, SwitchFocus, SwitchOutcome};
    let settled = vec![
        SwitchEvent {
            output: tiler_core::directional::OutputId("HDMI-1".to_owned()),
            operation_id: "op-3".to_owned(),
            outcome: SwitchOutcome::Complete,
            failed: Vec::new(),
            focus: SwitchFocus::Proven,
            fallback: false,
        },
        SwitchEvent {
            output: tiler_core::directional::OutputId("o".repeat(128)),
            operation_id: format!("op-{}", u64::MAX),
            outcome: SwitchOutcome::CompletedWithFailures,
            failed: vec![WindowId("w".repeat(128))],
            focus: SwitchFocus::Unproven,
            fallback: true,
        },
    ];
    let reply = tiler_core::world_report::WorldReplyV4 {
        contract_version: tiler_core::world_report::WORLD_CONTRACT_VERSION_V4,
        adapter_incarnation: "adapter-1".to_owned(),
        core_generation: "gen-1".to_owned(),
        request_id: "req-1".to_owned(),
        based_on_observation_seq: 4,
        state_revision: 9,
        ready: true,
        command_consumed: false,
        scopes: Vec::new(),
        workspaces: Vec::new(),
        outputs: Vec::new(),
        windows: Vec::new(),
        transfers: Vec::new(),
        focus_request: None,
        drag_preview: None,
        gesture_settled: None,
        operation_settled: Vec::new(),
        native_creations: Vec::new(),
        warp_request: None,
        presentation: tiler_core::world_report::WorldPresentationV4 {
            foreground: String::new(),
            rev: 0,
            suspended_output: None,
            border: BorderPresentationV4 {
                visible: false,
                reason: None,
                subject: None,
                outsets: None,
                width: None,
                radius: None,
                witness: None,
            },
            underlay: tiler_core::world_presentation::PresentationUnderlay::default(),
            pager: Vec::new(),
        },
        intent_desired: Vec::new(),
        switch_settled: settled.clone(),
        diagnostics: Vec::new(),
    };
    let decoded = DecodedReplyV4 {
        reply,
        roster_plan: None,
    };
    let wire = encode_reply_v4(&decoded).expect("reply encodes");
    assert_eq!(
        wire.len(),
        count_reply_v4(&decoded.reply).expect("writer counts event reply"),
        "protocol writer count is exact over the event reply"
    );
    assert_eq!(
        decode_reply_v4(&wire).expect("reply round-trips"),
        decoded,
        "wire round-trips to the identical typed reply and metadata"
    );
    assert!(wire.contains("\"switchSettled\":[{"));
    assert!(wire.contains("\"outcome\":\"complete\""));
    assert!(wire.contains("\"outcome\":\"completed-with-failures\""));
    let start = wire
        .find(",\"switchSettled\":[")
        .expect("switchSettled section");
    let end = start
        + wire[start..]
            .find(",\"diagnostics\":")
            .expect("diagnostics boundary");
    let section = &wire[start..end];
    assert_eq!(
        section.len(),
        crate::world_reply_write::count_switch_settled_section_bytes(&settled),
        "switchSettled section count matches emitted bytes"
    );
    assert!(
        section.len() <= crate::world_admission_sizing::max_switch_settle_reserve(settled.len(), 1),
        "switchSettled section {} bounded by reserve",
        section.len()
    );
}

/// Minimal v4 report envelope carrying one candidate command, mirroring
/// the broker probe skeleton. Decode is shape-only: inventory-free, so
/// any well-formed command spelling decodes here.
fn rapid_report_with_command(command_json: &str) -> String {
    format!(
        "{{\"v\":4,\"adapter\":\"adapter-1\",\"gen\":\"gen-1\",\"obs\":\"1\",\
              \"reqSeq\":\"1\",\"req\":\"req-1\",\"monotonicMs\":\"1\",\"cmdSeq\":\"1\",\
              \"command\":{command_json},\"screens\":[],\"windows\":[],\"closed\":[],\
              \"native\":[],\"focused\":\"\",\"foregroundKnown\":false,\"focusChanges\":null,\
              \"complete\":true,\"gesture\":false,\
              \"cursor\":null,\"pointerActivity\":null,\"warpSpent\":null,\"actionForeground\":null,\"actionCached\":null,\
              \"actionOutputs\":[],\
              \"presentation\":{{\"foreground\":\"\",\"minimized\":null,\
              \"maximized\":null,\"fullscreen\":null,\"hostHidden\":null,\
              \"hiddenWorkspace\":null,\"frame\":null,\"chordHeld\":false,\
              \"moveWindow\":\"\",\"pagerOrder\":[],\"pagerFrames\":[],\
              \"witness\":null,\"foregroundOut\":null}},\
              \"intentRecords\":[],\"propertyAttempts\":[],\"focusFeedback\":[],\
              \"rendererInput\":null}}"
    )
}

fn assert_current_focus_subject_accepted(op: &str, command_json: &str) {
    let decoded = decode_report_v4(&rapid_report_with_command(command_json));
    let decoded = decoded.unwrap_or_else(|error| {
            panic!(
                "op {op} must accept win:{{\"currentFocus\":true}} as the execution-time core-focus subject; got {error:?}"
            )
        });
    assert!(
        decoded
            .report
            .command
            .as_ref()
            .is_some_and(tiler_core::world_report::is_current_focus_command),
        "op {op} current-focus subject must decode to CurrentFocus"
    );
    // The implicit spelling round-trips through the canonical encode
    // with the closed marker and decodes back to CurrentFocus.
    let reencoded = encode_report_v4(&decoded).expect("implicit command encodes");
    assert!(
        reencoded.contains("\"win\":{\"currentFocus\":true}"),
        "op {op} implicit encode must carry the current-focus subject"
    );
    let reparsed: serde_json::Value =
        serde_json::from_str(&reencoded).expect("canonical encode is JSON");
    let command_value = reparsed
        .get("command")
        .expect("encoded report carries the command");
    let round_tripped =
        decode_command_value_v4(command_value).expect("current-focus subject re-decodes");
    assert!(
        tiler_core::world_report::is_current_focus_command(&round_tripped),
        "op {op} round trip must preserve CurrentFocus"
    );
}

#[test]
fn rapid_input_current_focus_subject_focus_and_directional_send() {
    assert_current_focus_subject_accepted("focus", r#"{"op":"focus","win":{"currentFocus":true}}"#);
    assert_current_focus_subject_accepted(
        "send",
        r#"{"op":"send","win":{"currentFocus":true},"out":"out-a","ws":"ws-1","follow":false}"#,
    );
    assert_current_focus_subject_accepted(
        "send-relative",
        r#"{"op":"send-relative","win":{"currentFocus":true},"source":{"implicit":"home-then-action"},"delta":1,"follow":false}"#,
    );
    assert_current_focus_subject_accepted(
        "send-numbered",
        r#"{"op":"send-numbered","win":{"currentFocus":true},"source":{"explicit":"out-a"},"index":2,"follow":true}"#,
    );
    assert_current_focus_subject_accepted(
        "focus-directional",
        r#"{"op":"focus-directional","win":{"currentFocus":true},"direction":"right"}"#,
    );
    assert_current_focus_subject_accepted(
        "move-directional",
        r#"{"op":"move-directional","win":{"currentFocus":true},"direction":"left","sameAxis":"group-with-neighbor"}"#,
    );
    assert_current_focus_subject_accepted(
        "send-directional",
        r#"{"op":"send-directional","win":{"currentFocus":true},"direction":"left","follow":false}"#,
    );
}

#[test]
fn rapid_input_current_focus_subject_resize_and_orientation() {
    assert_current_focus_subject_accepted(
        "resize",
        r#"{"op":"resize","win":{"currentFocus":true},"direction":"left","mode":"horizontal","press":1}"#,
    );
    assert_current_focus_subject_accepted(
        "toggle-orientation",
        r#"{"op":"toggle-orientation","win":{"currentFocus":true}}"#,
    );
    assert_current_focus_subject_accepted(
        "toggle-float",
        r#"{"op":"toggle-float","win":{"currentFocus":true},"rect":null}"#,
    );
}

#[test]
fn rapid_input_current_focus_subject_state_toggles() {
    assert_current_focus_subject_accepted(
        "toggle-maximize",
        r#"{"op":"toggle-maximize","win":{"currentFocus":true}}"#,
    );
    assert_current_focus_subject_accepted(
        "set-fullscreen",
        r#"{"op":"set-fullscreen","win":{"currentFocus":true},"value":true}"#,
    );
    assert_current_focus_subject_accepted(
        "toggle-fullscreen",
        r#"{"op":"toggle-fullscreen","win":{"currentFocus":true}}"#,
    );
    assert_current_focus_subject_accepted(
        "set-sticky",
        r#"{"op":"set-sticky","win":{"currentFocus":true},"value":true}"#,
    );
    assert_current_focus_subject_accepted(
        "toggle-sticky",
        r#"{"op":"toggle-sticky","win":{"currentFocus":true}}"#,
    );
}

#[test]
fn rapid_input_current_focus_marker_malformed_refuses() {
    // The closed marker is exactly one key `currentFocus` with boolean
    // true: extra keys, false/null/wrong-type values, an empty object,
    // or a wrong-case key all refuse; null and missing subjects refuse
    // exactly as before (the historical null reject is preserved).
    for (label, command_json) in [
        (
            "false value",
            r#"{"op":"toggle-maximize","win":{"currentFocus":false}}"#,
        ),
        (
            "null value",
            r#"{"op":"toggle-maximize","win":{"currentFocus":null}}"#,
        ),
        ("missing key", r#"{"op":"toggle-maximize","win":{}}"#),
        (
            "extra key",
            r#"{"op":"toggle-maximize","win":{"currentFocus":true,"extra":1}}"#,
        ),
        (
            "string value",
            r#"{"op":"toggle-maximize","win":{"currentFocus":"true"}}"#,
        ),
        (
            "number value",
            r#"{"op":"toggle-maximize","win":{"currentFocus":1}}"#,
        ),
        (
            "wrong-case key",
            r#"{"op":"toggle-maximize","win":{"currentfocus":true}}"#,
        ),
        ("null subject", r#"{"op":"toggle-maximize","win":null}"#),
        (
            "null focus-directional subject",
            r#"{"op":"focus-directional","win":null,"direction":"right"}"#,
        ),
    ] {
        assert!(
            decode_report_v4(&rapid_report_with_command(command_json)).is_err(),
            "{label} marker shape stays refused"
        );
    }
    // Windowless payloads never ride the marker: a windowless op with a
    // marker-shaped win refuses.
    assert!(
        decode_report_v4(&rapid_report_with_command(
            r#"{"op":"migrate-directional","win":{"currentFocus":true},"direction":"left"}"#,
        ))
        .is_err(),
        "marker on a windowless command stays refused"
    );
}

#[test]
fn rapid_input_explicit_subjects_keep_meaning() {
    // Explicit strings still decode to by-id subjects; the empty
    // focus-directional win keeps its genuine no-focus meaning; missing,
    // null, or empty subjects on other commands stay refused.
    let explicit = decode_request(&rapid_report_with_command(
        r#"{"op":"toggle-maximize","win":"win-a"}"#,
    ))
    .expect("explicit win still decodes");
    assert!(matches!(
        explicit.command,
        Some(tiler_core::world_report::WorldCommand::ToggleMaximize { .. })
    ));
    let no_focus = decode_request(&rapid_report_with_command(
        r#"{"op":"focus-directional","win":"","direction":"right"}"#,
    ))
    .expect("empty focus-directional win still decodes");
    assert!(matches!(
        no_focus.command,
        Some(tiler_core::world_report::WorldCommand::FocusDirectional { .. })
    ));
    assert!(
        decode_request(&rapid_report_with_command(
            r#"{"op":"focus-directional","direction":"right"}"#,
        ))
        .is_err(),
        "missing win stays refused"
    );
    assert!(
        decode_request(&rapid_report_with_command(
            r#"{"op":"focus-directional","win":null,"direction":"right"}"#,
        ))
        .is_err(),
        "null focus-directional win stays refused"
    );
    assert!(
        decode_request(&rapid_report_with_command(
            r#"{"op":"toggle-maximize","win":null}"#,
        ))
        .is_err(),
        "null win outside focus-directional stays refused"
    );
    assert!(
        decode_request(&rapid_report_with_command(
            r#"{"op":"toggle-maximize","win":""}"#,
        ))
        .is_err(),
        "empty win outside focus-directional stays refused"
    );
}
