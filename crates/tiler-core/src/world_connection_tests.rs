use crate::connection::*;
use crate::directional::{OutputId, WindowId};
use crate::geometry::Rect;
use crate::world_engine::{WorldEngine, WorldOutcome};
use crate::world_report::{
    PresentationIngressV4, PresentationRowV4, RowDiagnosticLane, ScopeAuthority, ScreenReport,
    WindowFact, WorldCommand, WorldReportV4,
};
use crate::world_report_v4_checks::{
    grade_conflicting_windows_v4 as grade_conflicting_windows,
    grade_invalid_windows_v4 as grade_invalid_windows,
    validate_report_v4_reason as validate_report_reason,
};

fn report(seq: u64, complete: bool) -> WorldReportV4 {
    WorldReportV4 {
        contract_version: crate::world_report::WORLD_CONTRACT_VERSION,
        adapter_incarnation: "adapter-1".into(),
        core_generation: "gen-1".into(),
        observation_seq: seq,
        request_seq: seq,
        request_id: format!("report-{seq}"),
        command_seq: None,
        command: None,
        screens: vec![ScreenReport {
            output: OutputId("out-1".into()),
            full_rect: Some(Rect {
                x: 0,
                y: 0,
                w: 800,
                h: 600,
            }),
            work_area: Some(Rect {
                x: 0,
                y: 0,
                w: 800,
                h: 560,
            }),
            complete,
            scale: 1.0,
            identity: crate::world_report::OutputIdentity::unknown(),
        }],
        windows: Vec::new(),
        // v4 carries no view-echo lane; the legacy empty echo here was inert
        // (identity/membership proof rides the window facts).
        closed: Vec::new(),
        native: Vec::new(),
        held_native: Vec::new(),
        cursor: None,
        cursor_hit: None,
        focused_global: String::new(),
        foreground_known: false,
        action_foreground: None,
        action_cached: None,
        action_outputs: vec![OutputId("out-1".into())],
        primary_output: None,
        held_screens: Vec::new(),
        held_windows: Vec::new(),
        inventory_complete: complete,
        gesture_barrier: false,
        gesture: None,
        monotonic_ms: seq,
        frames: Vec::new(),
        member_attempts: Vec::new(),
        view_attempts: Vec::new(),
        creation_attempts: Vec::new(),
        state_attempts: Vec::new(),
        visibility_attempts: Vec::new(),
        focus_changes: None,
        focus_feedback: Vec::new(),
        presentation: PresentationRowV4::Valid(PresentationIngressV4::default()),
        held_attempts: Vec::new(),
        renderer_input: None,

        intent_records: Vec::new(),
        pointer_activity: None,
        warp_spent: None,
    }
}

fn handshake(adapter: &str) -> HandshakeRequest {
    HandshakeRequest {
        adapter: adapter.into(),
        request: "handshake-1".into(),
        application_identity: ApplicationIdentity {
            app_id: Some("example.app".into()),
            executable: Some("example".into()),
            process_id: Some("pid-own-1".into()),
        },
        capabilities: HostCapabilities {
            host_owned: true,
            equal_count: true,
            shared_native_roster: false,
            birth_clear: true,
            native_selector_scope: NativeSelectorScope::AllOutputs,
            window_suppression: true,
            state_neutral_suppression: false,
            level_triggered_visibility: false,
            maximize: true,
            fullscreen: true,
            native_sticky: true,
            above: true,
            warp: false,
            tiled_float_transfer: true,
            unavailable_facts: Vec::new(),
            detached_fullscreen_view: false,
            native_dynamic_roster: false,
            non_overlay_pager: false,
            clear_focus: false,
            attached_modal_dialogs: false,
        },
    }
}

#[test]
fn handshake_fixes_connection_facts_and_rehandshake_starts_fresh_generation() {
    let mut engine = WorldEngine::new("gen-1").unwrap();
    let request = handshake("adapter-1");
    let reply = engine.handshake(&request);
    assert!(!reply.ready);
    assert_eq!(reply.kind, None);
    assert_eq!(engine.capabilities(), Some(&request.capabilities));
    assert_eq!(
        engine.application_identity(),
        Some(&request.application_identity)
    );

    let again = engine.handshake(&handshake("adapter-2"));
    assert_ne!(reply.generation, again.generation);
    assert_eq!(engine.state_revision(), 0);
    assert_eq!(
        engine.capabilities(),
        Some(&handshake("adapter-2").capabilities)
    );
    assert_eq!(
        engine.application_identity(),
        Some(&handshake("adapter-2").application_identity)
    );
}

#[test]
fn settings_envelope_is_fenced_before_settings_state_mutation() {
    let mut engine = WorldEngine::new("gen-1").unwrap();
    let bound = handshake("adapter-1");
    let generation = engine.handshake(&bound).generation.unwrap();
    let mut request = SettingsRequest {
        adapter: bound.adapter,
        generation: generation.clone(),
        request: "settings-1".into(),
        revision: 1,
        values: Vec::new(),
    };
    request.adapter = "adapter-2".into();
    assert!(engine.handle_settings(&request).is_none());
    assert_eq!(
        engine.settings().requested[crate::settings_catalog::FIELD_INNER_GAP],
        crate::settings_state::EffectiveSetting::Int(8)
    );

    request.adapter = "adapter-1".into();
    let reply = engine.handle_settings(&request).unwrap();
    assert_eq!(reply.status, SettingsStatus::Accepted);
    assert_eq!(reply.diagnostics.len(), 18);
}

#[test]
fn reports_wait_for_initial_settings_and_ready_latches_across_gaps() {
    let mut engine = WorldEngine::new("gen-1").unwrap();
    let first_handshake = handshake("adapter-1");
    let generation = engine.handshake(&first_handshake).generation.unwrap();
    let initial = report(1, true);
    let WorldOutcome::Accepted(bootstrap) = engine.handle_report(&initial, &[]).0 else {
        panic!("valid pre-settings report should receive a bootstrap reply");
    };
    assert_eq!(bootstrap.request_id, initial.request_id);
    assert_eq!(bootstrap.based_on_observation_seq, initial.observation_seq);
    assert!(!bootstrap.ready);
    assert!(bootstrap.scopes.is_empty());
    assert!(bootstrap.workspaces.is_empty());
    assert!(!bootstrap.command_consumed);
    assert_eq!(engine.state_revision(), 0);
    assert!(!engine.is_ready());

    let settings = engine
        .handle_settings(&SettingsRequest {
            adapter: first_handshake.adapter,
            generation,
            request: "settings-1".into(),
            revision: 1,
            values: Vec::new(),
        })
        .unwrap();
    assert_eq!(settings.status, SettingsStatus::Accepted);
    assert!(!settings.diagnostics.is_empty());

    let WorldOutcome::Accepted(ready) = engine.handle_report(&initial, &[]).0 else {
        panic!("same pre-settings report should process normally after settings");
    };
    assert!(ready.ready);
    assert!(engine.is_ready());

    let WorldOutcome::Accepted(incomplete) = engine.handle_report(&report(2, false), &[]).0 else {
        panic!("incomplete first report should receive a bootstrap reply");
    };
    assert!(incomplete.ready);
    assert!(engine.is_ready());

    let WorldOutcome::Accepted(gapped) = engine.handle_report(&report(3, false), &[]).0 else {
        panic!("later incomplete report should be accepted after readiness latches");
    };
    assert!(gapped.ready);
    assert!(engine.is_ready());

    let next = engine.handshake(&handshake("adapter-2"));
    assert!(!next.ready);
    assert!(!engine.is_ready());
}

#[test]
fn incomplete_first_report_after_settings_does_not_authorize_effects_or_readiness() {
    let mut engine = WorldEngine::new("gen-1").unwrap();
    let bound = handshake("adapter-1");
    let generation = engine.handshake(&bound).generation.unwrap();
    engine
        .handle_settings(&SettingsRequest {
            adapter: bound.adapter,
            generation,
            request: "settings-1".into(),
            revision: 1,
            values: Vec::new(),
        })
        .unwrap();

    let incomplete_report = report(1, false);
    let WorldOutcome::Accepted(bootstrap) = engine.handle_report(&incomplete_report, &[]).0 else {
        panic!("incomplete first report should receive a bootstrap reply");
    };
    assert_eq!(bootstrap.request_id, incomplete_report.request_id);
    assert_eq!(bootstrap.based_on_observation_seq, 1);
    assert!(!bootstrap.ready);
    assert!(bootstrap.scopes.is_empty());
    assert!(bootstrap.workspaces.is_empty());
    assert_eq!(engine.state_revision(), 0);
    assert!(!engine.is_ready());

    let WorldOutcome::Accepted(ready) = engine.handle_report(&report(2, true), &[]).0 else {
        panic!("first usable complete report should process normally");
    };
    assert!(ready.ready);
    assert!(engine.is_ready());
}

#[test]
fn foreign_and_malformed_reports_reject_before_not_ready_bootstrap() {
    let mut engine = WorldEngine::new("gen-1").unwrap();
    let bound = handshake("adapter-1");
    engine.handshake(&bound);
    // Foreign adapter incarnation rejects before any bootstrap reply.
    let mut foreign_adapter = report(1, true);
    foreign_adapter.adapter_incarnation = "adapter-2".into();
    assert!(
        matches!(
            engine.handle_report(&foreign_adapter, &[]).0,
            WorldOutcome::Rejected { .. }
        ),
        "foreign adapter must reject, never bootstrap"
    );
    // Foreign generation rejects before any bootstrap reply.
    let mut foreign_generation = report(1, true);
    foreign_generation.core_generation = "gen-2".into();
    assert!(
        matches!(
            engine.handle_report(&foreign_generation, &[]).0,
            WorldOutcome::Rejected { .. }
        ),
        "foreign generation must reject, never bootstrap"
    );
    // Malformed command pair (sequence without a command) rejects before
    // any bootstrap reply.
    let mut unpaired = report(1, true);
    unpaired.command_seq = Some(7);
    assert!(
        matches!(
            engine.handle_report(&unpaired, &[]).0,
            WorldOutcome::Rejected { .. }
        ),
        "unpaired command sequence must reject, never bootstrap"
    );
    assert!(!engine.is_ready());
    assert_eq!(engine.state_revision(), 0);
}

#[test]
fn pre_settings_command_sequence_is_not_consumed_or_retained() {
    let mut engine = WorldEngine::new("gen-1").unwrap();
    let bound = handshake("adapter-1");
    let generation = engine.handshake(&bound).generation.unwrap();
    let mut commanded = report(1, true);
    commanded.command_seq = Some(7);
    commanded.command = Some(WorldCommand::Focus {
        window: crate::directional::WindowSubject::CurrentFocus,
    });
    let WorldOutcome::Accepted(bootstrap) = engine.handle_report(&commanded, &[]).0 else {
        panic!("valid pre-settings commanded report should receive a bootstrap reply");
    };
    assert!(!bootstrap.ready);
    assert!(!bootstrap.command_consumed);
    assert!(!engine.is_ready());

    engine
        .handle_settings(&SettingsRequest {
            adapter: bound.adapter,
            generation,
            request: "settings-1".into(),
            revision: 1,
            values: Vec::new(),
        })
        .unwrap();

    // The same sequence after accepted settings executes instead of
    // replaying a consumed command.
    let WorldOutcome::Accepted(executed) = engine.handle_report(&commanded, &[]).0 else {
        panic!("same command sequence after settings must execute");
    };
    assert!(executed.ready);
    assert!(!executed.command_consumed);

    // A fresh report reusing the now-consumed sequence reconciles only.
    let mut replay = report(2, true);
    replay.command_seq = Some(7);
    replay.command = Some(WorldCommand::Focus {
        window: crate::directional::WindowSubject::CurrentFocus,
    });
    let WorldOutcome::CommandConsumed(consumed) = engine.handle_report(&replay, &[]).0 else {
        panic!("reused command sequence must report consumed");
    };
    assert!(consumed.command_consumed);
    assert!(consumed.ready);
}

fn typed_handshake(identity: ApplicationIdentity, caps: HostCapabilities) -> HandshakeRequest {
    HandshakeRequest {
        adapter: "adapter-1".into(),
        request: "handshake-1".into(),
        application_identity: identity,
        capabilities: caps,
    }
}

#[test]
fn handshake_refuses_ill_formed_identity_text_without_binding() {
    // Grammar gate mirrors the strict wire codec: empty, NUL-bearing, or
    // overbound appId/executable text, non-opaque processId spellings, and
    // the window-only absent token as own identity refuse before any
    // generation is minted or state mutates.
    let overlong_text = "x".repeat(4097);
    let overlong_pid = "x".repeat(129);
    let bad_identities = [
        ApplicationIdentity {
            app_id: Some(String::new()),
            executable: Some("example".into()),
            process_id: Some("pid-own-1".into()),
        },
        ApplicationIdentity {
            app_id: Some("has\0nul".into()),
            executable: Some("example".into()),
            process_id: Some("pid-own-1".into()),
        },
        ApplicationIdentity {
            app_id: Some(overlong_text.clone()),
            executable: Some("example".into()),
            process_id: Some("pid-own-1".into()),
        },
        ApplicationIdentity {
            app_id: None,
            executable: Some(String::new()),
            process_id: Some("pid-own-1".into()),
        },
        ApplicationIdentity {
            app_id: None,
            executable: Some("has\0nul".into()),
            process_id: Some("pid-own-1".into()),
        },
        ApplicationIdentity {
            app_id: None,
            executable: Some(overlong_text.clone()),
            process_id: Some("pid-own-1".into()),
        },
        ApplicationIdentity {
            app_id: None,
            executable: Some("example".into()),
            process_id: Some(String::new()),
        },
        ApplicationIdentity {
            app_id: None,
            executable: Some("example".into()),
            process_id: Some("has space".into()),
        },
        ApplicationIdentity {
            app_id: None,
            executable: Some("example".into()),
            process_id: Some(overlong_pid),
        },
        ApplicationIdentity {
            app_id: None,
            executable: Some("example".into()),
            process_id: Some(ABSENT_PROCESS_ID.into()),
        },
    ];
    for identity in bad_identities {
        let mut engine = WorldEngine::new("gen-1").unwrap();
        let reply = engine.handshake(&typed_handshake(identity, HostCapabilities::default()));
        assert_eq!(reply.kind, Some(ProtocolKind::Malformed));
        assert!(
            reply.generation.is_none(),
            "no generation on grammar refusal"
        );
        assert_eq!(engine.capabilities(), None, "no state on grammar refusal");
        assert_eq!(engine.application_identity(), None);
        assert_eq!(engine.state_revision(), 0);
    }
}

#[test]
fn handshake_binds_split_identity_availability_consistent_with_caps() {
    // Supported executable with unavailable process binds when the process
    // value is null and listed, and vice versa.
    let mut engine = WorldEngine::new("gen-1").unwrap();
    let exe_only = engine.handshake(&typed_handshake(
        ApplicationIdentity {
            app_id: None,
            executable: Some("example".into()),
            process_id: None,
        },
        HostCapabilities {
            unavailable_facts: vec![FactName::ProcessId],
            ..Default::default()
        },
    ));
    assert_eq!(exe_only.kind, None);
    assert!(exe_only.generation.is_some());
    let mut engine = WorldEngine::new("gen-1").unwrap();
    let pid_only = engine.handshake(&typed_handshake(
        ApplicationIdentity {
            app_id: None,
            executable: None,
            process_id: Some("pid-own-1".into()),
        },
        HostCapabilities {
            unavailable_facts: vec![FactName::Executable],
            ..Default::default()
        },
    ));
    assert_eq!(pid_only.kind, None);
    assert!(pid_only.generation.is_some());
}

#[test]
fn test_bound_helper_passes_caller_capabilities_through_unmodified() {
    // The helper must never rewrite the caller's unavailableFacts: the
    // synthetic test identity follows the exact given caps instead.
    let cases = [
        HostCapabilities::default(),
        HostCapabilities::without_native_identity(),
        HostCapabilities {
            unavailable_facts: vec![FactName::Executable],
            ..Default::default()
        },
        HostCapabilities {
            unavailable_facts: vec![FactName::ProcessId],
            ..Default::default()
        },
    ];
    for caps in cases {
        let engine = WorldEngine::new_test_bound_with_initial_settings(
            "gen-1",
            "adapter-1",
            caps.clone(),
            Vec::new(),
        )
        .expect("helper binds with exact caller caps");
        assert_eq!(
            engine.capabilities(),
            Some(&caps),
            "helper must not extend caller unavailableFacts"
        );
    }
}

#[test]
fn fixed_largest_selection_despite_removed_anchor_fallback_values() {
    for removed_value in ["no-search", "closest-splittable-relative"] {
        let mut engine = WorldEngine::new_test_bound_with_initial_settings(
            "gen-1",
            "adapter-1",
            HostCapabilities {
                native_sticky: true,
                maximize: true,
                ..HostCapabilities::default()
            },
            vec![
                (
                    "anchorFallback".to_owned(),
                    RawSettingValue::String(removed_value.to_owned()),
                ),
                ("outer".to_owned(), RawSettingValue::Number(0.0)),
                ("gap".to_owned(), RawSettingValue::Number(4.0)),
            ],
        )
        .expect("bound engine");

        let min_hints = Some(crate::size_hints::WindowSizeHints {
            min_w: Some(50),
            min_h: Some(30),
            ..crate::size_hints::WindowSizeHints::none()
        });
        let make_win = |id: &str| {
            let mut f = identity_fact(
                id,
                None,
                Some("synthetic.exe"),
                Some("foreign-pid"),
                "Synthetic",
            );
            f.hints = min_hints;
            f
        };
        let mut r1 = report(1, true);
        r1.screens[0].full_rect = Some(Rect {
            x: 0,
            y: 0,
            w: 200,
            h: 120,
        });
        r1.screens[0].work_area = Some(Rect {
            x: 0,
            y: 0,
            w: 200,
            h: 120,
        });
        r1.windows = vec![make_win("win-a"), make_win("win-b"), make_win("win-c")];
        r1.focused_global = "win-c".to_owned();
        r1.foreground_known = true;
        accepted_reply(&mut engine, &r1);

        let mut r2 = r1.clone();
        r2.observation_seq = 2;
        r2.request_seq = 2;
        r2.request_id = "report-2".to_owned();
        r2.windows.push(make_win("win-d"));
        let reply = accepted_reply(&mut engine, &r2);
        let d_row = reply
            .windows
            .iter()
            .find(|row| row.lifetime.0 == "win-d")
            .expect("win-d desire");
        assert!(
            !d_row.floating,
            "removed anchorFallback={removed_value} must still use fixed largest-splittable fallback and tile win-d: {d_row:?}"
        );
    }
}

#[test]
fn fixed_float_exhaustion_despite_removed_no_space_result_values() {
    for removed_value in ["float", "allow-overlap"] {
        let mut engine = WorldEngine::new_test_bound_with_initial_settings(
            "gen-1",
            "adapter-1",
            HostCapabilities {
                native_sticky: true,
                maximize: true,
                ..HostCapabilities::default()
            },
            vec![
                (
                    "noSpaceResult".to_owned(),
                    RawSettingValue::String(removed_value.to_owned()),
                ),
                ("outer".to_owned(), RawSettingValue::Number(0.0)),
                ("gap".to_owned(), RawSettingValue::Number(10.0)),
            ],
        )
        .expect("bound engine");

        let make_win = |id: &str| {
            identity_fact(
                id,
                None,
                Some("synthetic.exe"),
                Some("foreign-pid"),
                "Synthetic",
            )
        };
        let mut r1 = report(1, true);
        r1.screens[0].full_rect = Some(Rect {
            x: 0,
            y: 0,
            w: 22,
            h: 9,
        });
        r1.screens[0].work_area = Some(Rect {
            x: 0,
            y: 0,
            w: 22,
            h: 9,
        });
        r1.windows = vec![make_win("win-a"), make_win("win-b")];
        r1.focused_global = "win-b".to_owned();
        r1.foreground_known = true;
        accepted_reply(&mut engine, &r1);

        let mut r2 = r1.clone();
        r2.observation_seq = 2;
        r2.request_seq = 2;
        r2.request_id = "report-2".to_owned();
        r2.windows.push(make_win("win-c"));
        let reply = accepted_reply(&mut engine, &r2);
        let c_row = reply
            .windows
            .iter()
            .find(|row| row.lifetime.0 == "win-c")
            .expect("win-c desire");
        assert!(
            c_row.floating,
            "removed noSpaceResult={removed_value} must float win-c on exhaustion: {c_row:?}"
        );
    }
}

#[test]
fn repair_floats_newest_victim_despite_removed_no_space_result_allow_overlap() {
    let mut engine = WorldEngine::new_test_bound_with_initial_settings(
        "gen-1",
        "adapter-1",
        HostCapabilities {
            native_sticky: true,
            maximize: true,
            ..HostCapabilities::default()
        },
        vec![
            (
                "noSpaceResult".to_owned(),
                RawSettingValue::String("allow-overlap".to_owned()),
            ),
            ("outer".to_owned(), RawSettingValue::Number(0.0)),
            ("gap".to_owned(), RawSettingValue::Number(10.0)),
        ],
    )
    .expect("bound engine");

    let make_win = |id: &str| {
        identity_fact(
            id,
            None,
            Some("synthetic.exe"),
            Some("foreign-pid"),
            "Synthetic",
        )
    };
    let mut r1 = report(1, true);
    r1.screens[0].full_rect = Some(Rect {
        x: 0,
        y: 0,
        w: 22,
        h: 9,
    });
    r1.screens[0].work_area = Some(Rect {
        x: 0,
        y: 0,
        w: 22,
        h: 9,
    });
    r1.windows = vec![make_win("win-a"), make_win("win-b")];
    r1.focused_global = "win-b".to_owned();
    r1.foreground_known = true;
    let reply1 = accepted_reply(&mut engine, &r1);
    assert!(reply1.windows.iter().all(|w| !w.floating));

    let mut r2 = r1.clone();
    r2.observation_seq = 2;
    r2.request_seq = 2;
    r2.request_id = "report-2".to_owned();
    r2.screens[0].full_rect = Some(Rect {
        x: 0,
        y: 0,
        w: 10,
        h: 9,
    });
    r2.screens[0].work_area = Some(Rect {
        x: 0,
        y: 0,
        w: 10,
        h: 9,
    });
    let reply2 = accepted_reply(&mut engine, &r2);
    let a_row = reply2
        .windows
        .iter()
        .find(|row| row.lifetime.0 == "win-a")
        .expect("win-a desire");
    let b_row = reply2
        .windows
        .iter()
        .find(|row| row.lifetime.0 == "win-b")
        .expect("win-b desire");
    assert!(!a_row.floating, "older win-a must stay tiled: {a_row:?}");
    assert!(
        b_row.floating,
        "newest victim win-b must float on shrinking repair: {b_row:?}"
    );
}

fn accepted_reply(
    engine: &mut WorldEngine,
    report: &WorldReportV4,
) -> crate::world_report::WorldReplyV4 {
    match engine.handle_report(report, &[]).0 {
        WorldOutcome::Accepted(reply) => reply,
        other => panic!("expected accepted, got {other:?}"),
    }
}

fn identity_report(seq: u64, windows: Vec<WindowFact>) -> WorldReportV4 {
    let mut base = report(seq, true);
    base.windows = windows;
    base
}

fn identity_fact(
    window: &str,
    app_id: Option<&str>,
    executable: Option<&str>,
    process_id: Option<&str>,
    class: &str,
) -> WindowFact {
    WindowFact {
        window: WindowId(window.to_owned()),
        output: Some(OutputId("out-1".into())),
        rect: Some(Rect {
            x: 0,
            y: 0,
            w: 40,
            h: 90,
        }),
        fullscreen: Some(false),
        maximized: Some(false),
        sticky: Some(false),
        hints: Some(crate::size_hints::WindowSizeHints::none()),
        minimized: Some(false),
        native_workspace: crate::world_report::NativeWorkspaceFact::Omitted,
        host_hidden: Some(false),
        privileged: Some(false),
        managed: Some(true),
        accepts_input: Some(true),
        activation_inhibited: Some(false),
        tool_window: Some(false),
        owned: Some(false),
        transient: Some(false),
        modal: Some(false),
        resizable: Some(true),
        above: Some(false),
        below: Some(false),
        owner: None,
        parent: None,
        role: None,
        app_id: app_id.map(|value| value.to_owned()),
        executable: executable.map(|value| value.to_owned()),
        process_id: process_id.map(|value| value.to_owned()),
        class: Some(class.to_owned()),
        title: None,
        window_type: Some(crate::world_report::WindowType::Normal),
        activation_policy: Some(crate::world_report::ActivationPolicy::Regular),
        layer: Some(0),
        shell_surface: Some(false),
        fullscreen_owner: None,
        fullscreen_exitable: None,
        suppression_available: None,
        visibility: crate::world_report::VisibilityFact {
            visible: Some(true),
            suppression_owned: None,
        },
        detached_surface: None,
        home_seed: None,
    }
}

fn controlled_lifetimes(reply: &crate::world_report::WorldReplyV4) -> Vec<String> {
    reply
        .windows
        .iter()
        .filter(|row| {
            row.membership_authority == ScopeAuthority::Controlled
                && row.frame_authority == ScopeAuthority::Controlled
        })
        .map(|row| row.lifetime.0.clone())
        .collect()
}

fn transfer_targets(reply: &crate::world_report::WorldReplyV4) -> Vec<String> {
    reply
        .transfers
        .iter()
        .filter_map(|target| match &target.kind {
            crate::world_report::TransferKind::Window(window) => Some(window.0.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn own_process_identity_excludes_while_same_output_sibling_stays_controlled() {
    // Real-engine own-process equality (`test-own-pid` from the test-bound
    // handshake): the own row authorizes no membership, frame, transfer,
    // or effect path, while the healthy same-output sibling stays fully
    // controlled.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let reply = accepted_reply(
        &mut engine,
        &identity_report(
            1,
            vec![
                identity_fact(
                    "win-own",
                    None,
                    Some("test-own-executable"),
                    Some("test-own-pid"),
                    "Synthetic",
                ),
                identity_fact(
                    "win-healthy",
                    None,
                    Some("test-own-executable"),
                    Some("foreign-pid-9"),
                    "Synthetic",
                ),
            ],
        ),
    );
    assert!(reply.ready);
    let controlled = controlled_lifetimes(&reply);
    assert!(
        controlled.contains(&"win-healthy".to_owned()),
        "same-output sibling stays controlled: {controlled:?}"
    );
    assert!(
        !reply.windows.iter().any(|row| row.lifetime.0 == "win-own"),
        "own row authorizes no window desire: {:?}",
        reply.windows
    );
    assert!(
        !transfer_targets(&reply).contains(&"win-own".to_owned()),
        "own row authorizes no transfer: {:?}",
        reply.transfers
    );
    let members = engine.logical_members_all();
    assert!(
        members.iter().any(|member| member.0 == "win-healthy"),
        "sibling homed: {members:?}"
    );
    assert!(
        !members.iter().any(|member| member.0 == "win-own"),
        "own row never homed: {members:?}"
    );
}

#[test]
fn foreign_same_executable_and_settings_surface_tile_ordinarily() {
    // Process identity is never inferred from executable/appId/class:
    // foreign processes sharing the own executable (or carrying a
    // settings-bundle app id) follow ordinary tile membership.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let reply = accepted_reply(
        &mut engine,
        &identity_report(
            1,
            vec![
                identity_fact(
                    "win-same-exe",
                    None,
                    Some("test-own-executable"),
                    Some("foreign-pid-1"),
                    "Synthetic",
                ),
                identity_fact(
                    "win-settings",
                    Some("settings-app"),
                    Some("test-own-executable"),
                    Some("foreign-pid-7"),
                    "SettingsWindow",
                ),
            ],
        ),
    );
    let controlled = controlled_lifetimes(&reply);
    assert!(
        controlled.contains(&"win-same-exe".to_owned()),
        "same-exe foreign process tiles ordinarily: {controlled:?}"
    );
    assert!(
        controlled.contains(&"win-settings".to_owned()),
        "settings surface tiles ordinarily: {controlled:?}"
    );
    let members = engine.logical_members_all();
    assert!(members.iter().any(|member| member.0 == "win-same-exe"));
    assert!(members.iter().any(|member| member.0 == "win-settings"));
}

#[test]
fn supported_null_process_holds_only_dependent_row_while_unavailable_admits() {
    // Supported-but-null processId holds only the dependent row (own
    // exclusion undecidable); the same-output healthy sibling stays
    // controlled. Declaring processId unavailable admits the same row.
    let null_row = || {
        identity_fact(
            "win-null",
            None,
            Some("test-own-executable"),
            None,
            "Synthetic",
        )
    };
    let healthy_row = || {
        identity_fact(
            "win-healthy",
            None,
            Some("test-own-executable"),
            Some("foreign-pid-9"),
            "Synthetic",
        )
    };

    let mut supported = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let held = accepted_reply(
        &mut supported,
        &identity_report(1, vec![null_row(), healthy_row()]),
    );
    let controlled = controlled_lifetimes(&held);
    assert!(
        controlled.contains(&"win-healthy".to_owned()),
        "healthy sibling stays controlled past a held row: {controlled:?}"
    );
    assert!(
        !held.windows.iter().any(|row| row.lifetime.0 == "win-null"),
        "supported-null process holds the dependent row: {:?}",
        held.windows
    );
    assert!(
        held.diagnostics
            .iter()
            .all(|diagnostic| diagnostic.id.as_deref() != Some("win-null")),
        "held row mints no spurious diagnostic: {:?}",
        held.diagnostics
    );
    let members = supported.logical_members_all();
    assert!(members.iter().any(|member| member.0 == "win-healthy"));
    assert!(
        members.iter().any(|member| member.0 == "win-null"),
        "held row keeps its retained home (never an inferred close): {members:?}"
    );

    let mut unavailable = WorldEngine::new_test_bound_with_capabilities(
        "gen-1",
        "adapter-1",
        HostCapabilities {
            unavailable_facts: vec![FactName::ProcessId],
            // Fixtures carry native sticky and maximize facts; only
            // processId is unavailable in this lane.
            native_sticky: true,
            maximize: true,
            ..Default::default()
        },
    )
    .expect("generation");
    // An unavailable fact must be carried as null: repeating the foreign
    // pid here would be a conflicting-fact hold, not an admission.
    let unavailable_healthy = || {
        identity_fact(
            "win-healthy",
            None,
            Some("test-own-executable"),
            None,
            "Synthetic",
        )
    };
    let admitted = accepted_reply(
        &mut unavailable,
        &identity_report(1, vec![null_row(), unavailable_healthy()]),
    );
    let controlled = controlled_lifetimes(&admitted);
    assert!(
        controlled.contains(&"win-null".to_owned()),
        "unavailable processId admits the null row: {controlled:?}"
    );
    assert!(
        controlled.contains(&"win-healthy".to_owned()),
        "sibling stays controlled: {controlled:?}"
    );
    assert!(
        !admitted
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.row == RowDiagnosticLane::Window
                && diagnostic.id.as_deref() == Some("win-null")),
        "no window hold once unavailable: {:?}",
        admitted.diagnostics
    );
}

#[test]
fn absent_process_token_is_known_not_own_and_never_holds() {
    // The window-only absent token is not a process identity: against a
    // known own process it is known-not-own, so the row tiles ordinarily
    // instead of excluding as own or holding as unreadable. Known equality
    // still excludes in the same report.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let reply = accepted_reply(
        &mut engine,
        &identity_report(
            1,
            vec![
                identity_fact(
                    "win-absent",
                    None,
                    Some("test-own-executable"),
                    Some(ABSENT_PROCESS_ID),
                    "Synthetic",
                ),
                identity_fact(
                    "win-own",
                    None,
                    Some("test-own-executable"),
                    Some("test-own-pid"),
                    "Synthetic",
                ),
            ],
        ),
    );
    assert!(reply.ready);
    let controlled = controlled_lifetimes(&reply);
    assert!(
        controlled.contains(&"win-absent".to_owned()),
        "absent token is known not own and never holds: {controlled:?}"
    );
    assert!(
        !reply
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.row == RowDiagnosticLane::Window
                && diagnostic.id.as_deref() == Some("win-absent")),
        "absent token mints no hold diagnostic: {:?}",
        reply.diagnostics
    );
    assert!(
        !reply.windows.iter().any(|row| row.lifetime.0 == "win-own"),
        "known own equality still excludes: {:?}",
        reply.windows
    );
    let members = engine.logical_members_all();
    assert!(
        members.iter().any(|member| member.0 == "win-absent"),
        "absent token row is homed: {members:?}"
    );
    assert!(
        !members.iter().any(|member| member.0 == "win-own"),
        "own row is never homed: {members:?}"
    );
}

#[test]
fn unavailable_process_id_still_requires_null_for_absent_token() {
    use crate::world_report::RowDiagnosticKind;
    // The absent token is a non-null captured value like any other: a
    // connection declaring ProcessId unavailable rejects it as a
    // conflicting fact (null is the only admissible unavailability
    // spelling). Grading is unchanged; this locks the token in that rule.
    let token_row = identity_fact(
        "win-absent",
        None,
        Some("test-own-executable"),
        Some(ABSENT_PROCESS_ID),
        "Synthetic",
    );
    let mut base = report(1, true);
    base.windows = vec![token_row];
    let graded = grade_conflicting_windows(&base, &[FactName::ProcessId], true, true)
        .expect("absent token contradicts unavailable processId");
    assert!(graded.windows.is_empty());
    assert_eq!(graded.held_windows.len(), 1);
    let held = &graded.held_windows[0];
    assert_eq!(held.window.0, "win-absent");
    assert_eq!(held.kind, RowDiagnosticKind::ConflictingFact);
    let diagnostic = held.diagnostic.as_ref().expect("scoped diagnostic");
    assert_eq!(diagnostic.kind, RowDiagnosticKind::ConflictingFact);
    assert_eq!(diagnostic.row, RowDiagnosticLane::Window);
}

#[test]
fn output_none_known_retains_home_without_new_authority() {
    // Known lifetime observed with `out: null` keeps its retained home;
    // the row carries no output authority and mints no new homing.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let first = accepted_reply(
        &mut engine,
        &identity_report(
            1,
            vec![
                identity_fact(
                    "win-known",
                    None,
                    Some("test-own-executable"),
                    Some("foreign-pid-9"),
                    "Synthetic",
                ),
                identity_fact(
                    "win-sibling",
                    None,
                    Some("test-own-executable"),
                    Some("foreign-pid-10"),
                    "Synthetic",
                ),
            ],
        ),
    );
    assert!(first.ready);
    let mut second = identity_report(2, Vec::new());
    let mut known_none = identity_fact(
        "win-known",
        None,
        Some("test-own-executable"),
        Some("foreign-pid-9"),
        "Synthetic",
    );
    known_none.output = None;
    let sibling = identity_fact(
        "win-sibling",
        None,
        Some("test-own-executable"),
        Some("foreign-pid-10"),
        "Synthetic",
    );
    second.windows = vec![known_none, sibling];
    let reply = accepted_reply(&mut engine, &second);
    assert!(reply.ready);
    let members = engine.logical_members_all();
    assert!(
        members.iter().any(|member| member.0 == "win-known"),
        "output-less known keeps retained home: {members:?}"
    );
    assert!(
        members.iter().any(|member| member.0 == "win-sibling"),
        "sibling stays homed: {members:?}"
    );
    let controlled = controlled_lifetimes(&reply);
    assert!(
        controlled.contains(&"win-sibling".to_owned()),
        "sibling stays controlled: {controlled:?}"
    );
}

#[test]
fn output_none_new_unhomed_authorizes_nothing() {
    // A brand-new lifetime with `out: null` has no retained home: it homes
    // nowhere, authorizes no desire, and retains raw evidence only.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let mut unhomed = identity_fact(
        "win-new",
        None,
        Some("test-own-executable"),
        Some("foreign-pid-9"),
        "Synthetic",
    );
    unhomed.output = None;
    let sibling = identity_fact(
        "win-healthy",
        None,
        Some("test-own-executable"),
        Some("foreign-pid-10"),
        "Synthetic",
    );
    let reply = accepted_reply(&mut engine, &identity_report(1, vec![unhomed, sibling]));
    assert!(reply.ready);
    assert!(
        !reply.windows.iter().any(|row| row.lifetime.0 == "win-new"),
        "unhomed output-less authorizes no desire: {:?}",
        reply.windows
    );
    assert!(
        controlled_lifetimes(&reply).contains(&"win-healthy".to_owned()),
        "sibling stays controlled"
    );
    let members = engine.logical_members_all();
    assert!(
        !members.iter().any(|member| member.0 == "win-new"),
        "unhomed output-less never guesses a home: {members:?}"
    );
    assert!(members.iter().any(|member| member.0 == "win-healthy"));
}

#[test]
fn held_invalid_and_conflicting_keep_kind_parity() {
    use crate::world_report::RowDiagnosticKind;
    // Overbound text grades to an InvalidFact hold with no fabricated scope.
    let mut overbound = identity_fact(
        "win-over",
        None,
        Some("test-own-executable"),
        Some("foreign-pid-9"),
        "Synthetic",
    );
    overbound.title = Some("x".repeat(crate::world_report::MAX_METADATA_TEXT_BYTES + 1));
    let mut base = report(1, true);
    base.windows = vec![overbound];
    let graded = grade_invalid_windows(&base).expect("overbound grades");
    assert_eq!(graded.windows.len(), 0);
    assert_eq!(graded.held_windows.len(), 1);
    let held = &graded.held_windows[0];
    assert_eq!(held.kind, RowDiagnosticKind::InvalidFact);
    assert_eq!(held.output, Some(OutputId("out-1".into())));
    let diagnostic = held.diagnostic.as_ref().expect("scoped diagnostic");
    assert_eq!(diagnostic.kind, RowDiagnosticKind::InvalidFact);
    assert_eq!(diagnostic.row, RowDiagnosticLane::Window);
    // A listed-unavailable fact grades to a ConflictingFact hold, same
    // shape but distinct kind.
    let mut conflict = identity_fact(
        "win-conflict",
        None,
        Some("test-own-executable"),
        Some("foreign-pid-9"),
        "Synthetic",
    );
    conflict.privileged = Some(true);
    let mut base = report(2, true);
    base.windows = vec![conflict];
    let graded = grade_conflicting_windows(&base, &[FactName::Privileged], true, true)
        .expect("conflict grades");
    assert_eq!(graded.windows.len(), 0);
    assert_eq!(graded.held_windows.len(), 1);
    let held = &graded.held_windows[0];
    assert_eq!(held.kind, RowDiagnosticKind::ConflictingFact);
    let diagnostic = held.diagnostic.as_ref().expect("scoped diagnostic");
    assert_eq!(diagnostic.kind, RowDiagnosticKind::ConflictingFact);
    assert_eq!(diagnostic.row, RowDiagnosticLane::Window);
}

#[test]
fn masked_owner_with_overbound_refuses_typed() {
    // (grade/validate twins via the file-scope v4 aliases.)
    // Overbound text must not mask a bad owner reference in the same row.
    let mut masked = identity_fact(
        "win-masked",
        None,
        Some("test-own-executable"),
        Some("foreign-pid-9"),
        "Synthetic",
    );
    masked.title = Some("x".repeat(crate::world_report::MAX_METADATA_TEXT_BYTES + 1));
    masked.owner = Some(WindowId("has space".into()));
    let mut base = report(1, true);
    base.windows = vec![masked];
    assert!(
        matches!(
            validate_report_reason(&base),
            Some("window-id-invalid" | "window-metadata-invalid")
        ),
        "masked row reports: {:?}",
        validate_report_reason(&base)
    );
    assert!(
        grade_invalid_windows(&base).is_none(),
        "masked owner refuses, never holds"
    );
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    assert!(
        matches!(
            engine.handle_report(&base, &[]).0,
            WorldOutcome::Rejected { .. }
        ),
        "engine refuses masked owner"
    );
}

#[test]
fn ordinary_maximized_null_without_maximize_stays_controlled() {
    // Unsupported half keeps explicit `maximize: false`: the null fact is
    // the contract-valid absent value on that route.
    let mut engine = WorldEngine::new_test_bound_with_capabilities(
        "gen-1",
        "adapter-1",
        HostCapabilities {
            native_sticky: true,
            maximize: false,
            ..Default::default()
        },
    )
    .expect("generation");
    let mut unknown = identity_fact(
        "win-unknown",
        None,
        Some("test-own-executable"),
        Some("foreign-pid-9"),
        "Synthetic",
    );
    unknown.maximized = None;
    let mut healthy = identity_fact(
        "win-healthy",
        None,
        Some("test-own-executable"),
        Some("foreign-pid-10"),
        "Synthetic",
    );
    // The unsupported half exercises null handling throughout: a non-null
    // native claim grades conflicting there, so the sibling stays null too.
    healthy.maximized = None;
    let reply = accepted_reply(&mut engine, &identity_report(1, vec![unknown, healthy]));
    assert!(reply.ready);
    let row_unknown = reply
        .windows
        .iter()
        .find(|row| row.lifetime.0 == "win-unknown")
        .expect("unknown row present");
    assert_eq!(
        row_unknown.membership_authority,
        ScopeAuthority::Controlled,
        "unsupported null keeps membership: {row_unknown:?}"
    );
    assert_eq!(
        row_unknown.frame_authority,
        ScopeAuthority::Controlled,
        "unsupported null is the contract-valid absent value (world contract): {row_unknown:?}"
    );
    assert!(
        row_unknown.allocation.is_some(),
        "membership keeps allocation: {row_unknown:?}"
    );
    assert!(
        !row_unknown.state.iter().any(|t| t.automatic_clear),
        "no clear on unknown: {row_unknown:?}"
    );
    let row_healthy = reply
        .windows
        .iter()
        .find(|row| row.lifetime.0 == "win-healthy")
        .expect("sibling row present");
    assert_eq!(row_healthy.membership_authority, ScopeAuthority::Controlled);
    assert_eq!(row_healthy.frame_authority, ScopeAuthority::Controlled);
    assert!(!row_healthy.state.iter().any(|t| t.automatic_clear));
    assert!(
        reply
            .scopes
            .iter()
            .all(|scope| scope.authority == ScopeAuthority::Controlled),
        "no broad revocation: {:?}",
        reply.scopes
    );
    assert!(
        !engine
            .world
            .settlement
            .retained_states
            .values()
            .any(|b| b.clear_meta().is_some()),
        "no retained clear"
    );

    // Supported capability: same null holds the dependent domain, still no
    // unsafe geometry and no clear; the other output stays controlled.
    let mut supported = WorldEngine::new_test_bound_with_capabilities(
        "gen-1",
        "adapter-1",
        HostCapabilities {
            maximize: true,
            // Fixtures carry native sticky facts; the maximize lane under
            // test is the native route.
            native_sticky: true,
            ..Default::default()
        },
    )
    .expect("generation");
    let mut unknown2 = identity_fact(
        "win-unknown",
        None,
        Some("test-own-executable"),
        Some("foreign-pid-9"),
        "Synthetic",
    );
    unknown2.maximized = None;
    unknown2.output = Some(OutputId("out-1".into()));
    let mut healthy2 = identity_fact(
        "win-healthy",
        None,
        Some("test-own-executable"),
        Some("foreign-pid-10"),
        "Synthetic",
    );
    healthy2.output = Some(OutputId("out-2".into()));
    let mut base = report(1, true);
    base.screens.push(crate::world_report::ScreenReport {
        output: OutputId("out-2".into()),
        full_rect: Some(Rect {
            x: 800,
            y: 0,
            w: 800,
            h: 600,
        }),
        work_area: Some(Rect {
            x: 800,
            y: 0,
            w: 800,
            h: 560,
        }),
        complete: true,
        scale: 1.0,
        identity: crate::world_report::OutputIdentity::unknown(),
    });
    base.action_outputs = vec![OutputId("out-1".into()), OutputId("out-2".into())];
    base.windows = vec![unknown2, healthy2];
    let held = accepted_reply(&mut supported, &base);
    assert!(
        !held
            .windows
            .iter()
            .any(|row| row.lifetime.0 == "win-unknown"
                && row.membership_authority == ScopeAuthority::Controlled
                && row.frame_authority == ScopeAuthority::Controlled),
        "supported null authorizes no controlled geometry: {:?}",
        held.windows
    );
    assert!(
        held.windows
            .iter()
            .all(|row| !row.state.iter().any(|t| t.automatic_clear)),
        "supported null authorizes no clear: {:?}",
        held.windows
    );
}

#[test]
fn generation_group_allocator_burns_across_trials_and_resets_only_on_rehandshake() {
    use crate::directional::{Node, NodeId, WorkspaceId};
    use crate::session::DomainKey;
    use std::collections::BTreeSet;

    fn collect_groups(node: &Node, out: &mut BTreeSet<NodeId>) {
        if let Node::Group { id, children, .. } = node {
            out.insert(id.clone());
            for child in children {
                collect_groups(child, out);
            }
        }
    }

    fn engine_groups(engine: &WorldEngine) -> BTreeSet<NodeId> {
        let mut out = BTreeSet::new();
        for ws in engine.logical_ring("out-1") {
            let key = DomainKey {
                output: OutputId("out-1".into()),
                workspace: WorkspaceId(ws),
            };
            if let Some(tree) = engine.world.layout().tree(&key) {
                collect_groups(tree, &mut out);
            }
        }
        out
    }

    let mut engine = WorldEngine::new("gen-1").unwrap();
    let mut first = handshake("adapter-1");
    first.capabilities.host_owned = false;
    first.capabilities.equal_count = false;
    let gen1 = engine.handshake(&first).generation.expect("gen-1");
    engine
        .handle_settings(&SettingsRequest {
            adapter: first.adapter.clone(),
            generation: gen1.clone(),
            request: "settings-1".into(),
            revision: 1,
            values: Vec::new(),
        })
        .expect("settings accepted");

    let mut r1 = report(1, true);
    r1.core_generation = gen1.clone();
    r1.windows = vec![
        identity_fact(
            "win-a",
            None,
            Some("example"),
            Some("foreign-1"),
            "Synthetic",
        ),
        identity_fact(
            "win-b",
            None,
            Some("example"),
            Some("foreign-2"),
            "Synthetic",
        ),
    ];
    r1.focused_global = "win-b".into();
    r1.foreground_known = true;
    accepted_reply(&mut engine, &r1);
    let groups_after_r1 = engine_groups(&engine);
    assert_eq!(groups_after_r1, BTreeSet::from([NodeId("grp-0".into())]));

    // Repeated settings on the same binding never reset the counter.
    let repeat_settings = engine
        .handle_settings(&SettingsRequest {
            adapter: first.adapter.clone(),
            generation: gen1.clone(),
            request: "settings-2".into(),
            revision: 2,
            values: Vec::new(),
        })
        .expect("repeat settings accepted");
    assert_eq!(repeat_settings.status, SettingsStatus::Accepted);

    // Discarded staged clone burns serials on the generation-shared counter.
    let mut staged = engine.clone();
    let mut r2 = r1.clone();
    r2.observation_seq = 2;
    r2.request_seq = 2;
    r2.request_id = "report-2".into();
    r2.windows.push(identity_fact(
        "win-c",
        None,
        Some("example"),
        Some("foreign-3"),
        "Synthetic",
    ));
    accepted_reply(&mut staged, &r2);
    let staged_groups = engine_groups(&staged);
    assert!(staged_groups.contains(&NodeId("grp-1".into())));
    drop(staged);

    // Refused re-handshake (malformed identity) preserves generation and burned serials.
    let mut bad_hs = handshake("adapter-2");
    bad_hs.application_identity.app_id = Some(String::new());
    let bad_reply = engine.handshake(&bad_hs);
    assert_eq!(bad_reply.kind, Some(ProtocolKind::Malformed));
    assert_eq!(engine.core_generation(), gen1);

    // Live follow-up report continues past the burned staged serial (mints grp-2, not grp-1).
    let mut r2_live = r2.clone();
    r2_live.core_generation = gen1.clone();
    accepted_reply(&mut engine, &r2_live);
    let live_groups = engine_groups(&engine);
    assert!(!live_groups.contains(&NodeId("grp-1".into())));
    assert!(live_groups.contains(&NodeId("grp-2".into())));

    // Valid re-handshake mints a distinct core generation and restarts at grp-0.
    let mut second = handshake("adapter-2");
    second.capabilities.host_owned = false;
    second.capabilities.equal_count = false;
    let gen2 = engine
        .handshake(&second)
        .generation
        .expect("fresh generation");
    assert_ne!(gen2, gen1);
    assert_eq!(engine.core_generation(), gen2);
    engine
        .handle_settings(&SettingsRequest {
            adapter: second.adapter,
            generation: gen2.clone(),
            request: "settings-3".into(),
            revision: 1,
            values: Vec::new(),
        })
        .expect("gen2 settings accepted");
    let mut r_new = r1;
    r_new.adapter_incarnation = "adapter-2".into();
    r_new.core_generation = gen2;
    accepted_reply(&mut engine, &r_new);
    assert_eq!(
        engine_groups(&engine),
        BTreeSet::from([NodeId("grp-0".into())])
    );
}

#[test]
fn rebind_from_max_64_byte_seed_mints_bounded_fresh_generation_and_rejects_spent() {
    let max_seed = "g".repeat(crate::ids::MAX_GENERATION_LEN);
    let mut engine = WorldEngine::new(&max_seed).expect("64-byte seed accepted");
    let hs1 = handshake("adapter-1");
    let r_hs1 = engine.handshake(&hs1);
    assert_eq!(r_hs1.kind, None);
    let gen1 = r_hs1.generation.expect("initial generation");
    assert_eq!(gen1, max_seed);

    let hs2 = handshake("adapter-2");
    let r_hs2 = engine.handshake(&hs2);
    assert_eq!(r_hs2.kind, None);
    let gen2 = r_hs2.generation.expect("bounded rebind 1");
    assert!(gen2.len() <= crate::ids::MAX_GENERATION_LEN);
    assert!(gen2.starts_with("rebind-"));
    assert_ne!(gen2, gen1);

    let hs3 = handshake("adapter-3");
    let r_hs3 = engine.handshake(&hs3);
    assert_eq!(r_hs3.kind, None);
    let gen3 = r_hs3.generation.expect("bounded rebind 2");
    assert!(gen3.len() <= crate::ids::MAX_GENERATION_LEN);
    assert!(gen3.starts_with("rebind-"));
    assert_ne!(gen3, gen2);
    assert_ne!(gen3, gen1);

    // Spent generations (initial 64-byte seed and prior rebind) are rejected.
    engine
        .handle_settings(&SettingsRequest {
            adapter: "adapter-3".into(),
            generation: gen3.clone(),
            request: "settings-gen3".into(),
            revision: 1,
            values: Vec::new(),
        })
        .expect("gen3 settings accepted");
    for spent in [&gen1, &gen2] {
        let mut stale = report(1, true);
        stale.adapter_incarnation = hs3.adapter.clone();
        stale.core_generation = spent.clone();
        stale.windows = vec![identity_fact(
            "win-a",
            None,
            Some("example"),
            Some("foreign-1"),
            "Synthetic",
        )];
        match engine.handle_report(&stale, &[]).0 {
            WorldOutcome::Rejected { kind, .. } => {
                assert_eq!(kind, "generation-mismatch");
            }
            other => panic!("expected rejected stale generation, got {other:?}"),
        }
    }
}

#[test]
fn try_handle_settings_error_leaves_state_readiness_and_layout_knobs_untouched() {
    let mut engine = WorldEngine::new("gen-prep").expect("engine");
    let hs = engine.handshake(&HandshakeRequest {
        adapter: "adapter-prep".into(),
        request: "hs-1".into(),
        application_identity: ApplicationIdentity {
            app_id: None,
            executable: Some("/usr/bin/kwin".into()),
            process_id: Some("pid-1".into()),
        },
        capabilities: HostCapabilities::default(),
    });
    let generation = hs.generation.expect("bound generation");

    let rev0_req = SettingsRequest {
        adapter: "adapter-prep".into(),
        generation: generation.clone(),
        request: "set-0".into(),
        revision: 0,
        values: vec![
            (
                "predicate".into(),
                RawSettingValue::String("either-axis-fixed".into()),
            ),
            (
                "freshPlacement".into(),
                RawSettingValue::String("focused-output-last-focused".into()),
            ),
            ("gap".into(), RawSettingValue::Number(19.0)),
        ],
    };
    let err = engine
        .try_handle_settings(&rev0_req, |reply| {
            assert_eq!(reply.status, SettingsStatus::Accepted);
            Err::<(), _>("oversized")
        })
        .expect_err("closure error aborts adoption");
    assert_eq!(err, "oversized");

    assert!(!engine.connection.initial_settings_accepted);
    assert_eq!(
        engine.world.layout.fixed_size_predicate(),
        crate::size_hints::FixedSizePredicate::BothAxes
    );
    assert_eq!(
        engine.settings().fresh_placement,
        crate::cursor_targeting::FreshPlacement::CursorOutputMru
    );

    let fit0 = SettingsRequest {
        adapter: "adapter-prep".into(),
        generation: generation.clone(),
        request: "set-0-fit".into(),
        revision: 0,
        values: vec![("gap".into(), RawSettingValue::Number(8.0))],
    };
    let reply0 = engine
        .try_handle_settings(&fit0, |reply| Ok::<_, ()>(reply.clone()))
        .expect("fitting rev 0")
        .expect("bound engine");
    assert_eq!(reply0.status, SettingsStatus::Accepted);
    assert!(engine.connection.initial_settings_accepted);

    let rev1_req = SettingsRequest {
        adapter: "adapter-prep".into(),
        generation,
        request: "set-1".into(),
        revision: 1,
        values: vec![
            ("gap".into(), RawSettingValue::Number(24.0)),
            (
                "mode".into(),
                RawSettingValue::String("global-unique".into()),
            ),
            (
                "predicate".into(),
                RawSettingValue::String("either-axis-fixed".into()),
            ),
            (
                "freshPlacement".into(),
                RawSettingValue::String("focused-output-last-focused".into()),
            ),
        ],
    };
    let err1 = engine
        .try_handle_settings(&rev1_req, |reply| {
            assert_eq!(reply.status, SettingsStatus::Accepted);
            Err::<(), _>("oversized")
        })
        .expect_err("rev 1 closure error aborts adoption");
    assert_eq!(err1, "oversized");

    assert_eq!(
        engine.world.layout.fixed_size_predicate(),
        crate::size_hints::FixedSizePredicate::BothAxes
    );
    assert_eq!(
        engine.settings().fresh_placement,
        crate::cursor_targeting::FreshPlacement::CursorOutputMru
    );

    let reply1 = engine
        .try_handle_settings(&rev1_req, |reply| Ok::<_, ()>(reply.clone()))
        .expect("rev 1 still open after aborted attempt")
        .expect("bound engine");
    assert_eq!(reply1.status, SettingsStatus::Accepted);
    assert!(
        reply1
            .diagnostics
            .iter()
            .any(|d| d.key == "mode" && d.kind == SettingsDiagnosticKind::RestartRequired)
    );
    assert_eq!(
        engine.world.layout.fixed_size_predicate(),
        crate::size_hints::FixedSizePredicate::EitherAxis
    );
    assert_eq!(
        engine.settings().fresh_placement,
        crate::cursor_targeting::FreshPlacement::FocusedOutputMru
    );
}
