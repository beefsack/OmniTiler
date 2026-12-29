#![forbid(unsafe_code)]
//! Admission-focus detached-sibling regressions, driven through the
//! real host -> core report/command sequence. No internal state is
//! hand-staged.

use tiler_core::connection::HostCapabilities;
use tiler_core::directional::{OutputId, WindowId};
use tiler_core::geometry::Rect;
use tiler_core::ids::DetachedSurfaceId;
use tiler_core::size_hints::WindowSizeHints;
use tiler_core::world_engine::WorldEngine;
use tiler_core::world_report::{
    DetachedRef, FocusRequestCause, HeldWindowRow, NativeObservation, NativeOccupancy,
    NativeWorkspaceFact, PresentationIngressV4, PresentationRowV4, ScreenReport, WindowFact,
    WorldCommand, WorldReplyV4, WorldReportV4,
};

fn rect(x: i32, y: i32, w: i32, h: i32) -> Rect {
    Rect { x, y, w, h }
}

fn screen(output: &str, x: i32, w: i32, h: i32) -> ScreenReport {
    ScreenReport {
        output: OutputId(output.to_owned()),
        full_rect: Some(rect(x, 0, w, h)),
        work_area: Some(rect(x, 0, w, h)),
        complete: true,
        scale: 1.0,
        identity: tiler_core::world_report::OutputIdentity::unknown(),
    }
}

fn fact(window: &str, output: &str, frame: Rect) -> WindowFact {
    WindowFact {
        window: WindowId(window.to_owned()),
        output: Some(OutputId(output.to_owned())),
        rect: Some(frame),
        fullscreen: Some(false),
        maximized: Some(false),
        sticky: Some(false),
        hints: Some(WindowSizeHints::none()),
        minimized: Some(false),
        native_workspace: NativeWorkspaceFact::Omitted,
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
        app_id: None,
        executable: Some("synthetic.exe".to_owned()),
        process_id: Some("foreign-pid".to_owned()),
        class: Some("Synthetic".to_owned()),
        title: None,
        window_type: Some(tiler_core::world_report::WindowType::Normal),
        activation_policy: Some(tiler_core::world_report::ActivationPolicy::Regular),
        layer: Some(0),
        shell_surface: Some(false),
        fullscreen_owner: None,
        fullscreen_exitable: None,
        suppression_available: None,
        visibility: tiler_core::world_report::VisibilityFact {
            visible: Some(true),
            suppression_owned: None,
        },
        detached_surface: None,
        home_seed: None,
    }
}

#[allow(clippy::too_many_arguments)]
fn report(
    seq: u64,
    screens: Vec<ScreenReport>,
    windows: Vec<WindowFact>,
    native: Vec<NativeObservation>,
    held_windows: Vec<HeldWindowRow>,
    focused: &str,
    command_seq: Option<u64>,
    command: Option<WorldCommand>,
) -> WorldReportV4 {
    WorldReportV4 {
        contract_version: tiler_core::world_report::WORLD_CONTRACT_VERSION,
        adapter_incarnation: "adapter-1".to_owned(),
        core_generation: "gen-1".to_owned(),
        observation_seq: seq,
        request_seq: seq,
        request_id: format!("req-{seq}"),
        command_seq,
        command,
        screens,
        held_screens: Vec::new(),
        windows,
        held_windows,
        closed: Vec::new(),
        native,
        held_native: Vec::new(),
        cursor: None,
        cursor_hit: None,
        focused_global: focused.to_owned(),
        foreground_known: !focused.is_empty(),
        action_foreground: None,
        action_cached: None,
        action_outputs: Vec::new(),
        primary_output: None,
        inventory_complete: true,
        gesture_barrier: false,
        gesture: None,
        monotonic_ms: 0,
        frames: Vec::new(),
        member_attempts: Vec::new(),
        view_attempts: Vec::new(),
        creation_attempts: Vec::new(),
        held_attempts: Vec::new(),
        state_attempts: Vec::new(),
        visibility_attempts: Vec::new(),
        focus_changes: None,
        focus_feedback: Vec::new(),
        presentation: PresentationRowV4::Valid(PresentationIngressV4::default()),
        intent_records: Vec::new(),
        renderer_input: None,
        pointer_activity: None,
        warp_spent: None,
    }
}

#[path = "support/allow_gate.rs"]
mod allow_gate;
use allow_gate::TestGate;

fn eval_report(
    engine: &mut WorldEngine,
    report: &WorldReportV4,
) -> (
    tiler_core::world_engine::WorldOutcome,
    Vec<tiler_core::world_report::BatchDisposition>,
) {
    let run = engine
        .handle_report_with_gate_and_prepare(report, &[], &TestGate, |_| {
            Ok::<(), std::convert::Infallible>(())
        })
        .unwrap_or_else(|e| match e {});
    (run.outcome, run.dispositions)
}

fn accepted(engine: &mut WorldEngine, report: &WorldReportV4) -> WorldReplyV4 {
    match eval_report(engine, report).0 {
        tiler_core::world_engine::WorldOutcome::Accepted(reply) => reply,
        other => panic!("expected accepted, got {other:?}"),
    }
}

fn native_row(output: &str, current: &str) -> NativeObservation {
    NativeObservation {
        output: OutputId(output.to_owned()),
        native_order: vec![current.to_owned()],
        current_native: Some(current.to_owned()),
        occupancy: vec![NativeOccupancy {
            native: current.to_owned(),
            count: None,
        }],
        current_known: true,
        detached_current: None,
    }
}

fn detached_row(output: &str, surface: &DetachedRef) -> NativeObservation {
    NativeObservation {
        output: OutputId(output.to_owned()),
        native_order: vec!["native-1".to_owned()],
        current_native: None,
        occupancy: vec![NativeOccupancy {
            native: "native-1".to_owned(),
            count: None,
        }],
        current_known: true,
        detached_current: Some(surface.clone()),
    }
}

fn detached_engine() -> WorldEngine {
    WorldEngine::new_test_bound_with_capabilities(
        "gen-1",
        "adapter-1",
        HostCapabilities {
            host_owned: true,
            detached_fullscreen_view: true,
            fullscreen: true,
            native_sticky: true,
            maximize: true,
            ..HostCapabilities::default()
        },
    )
    .expect("host-owned detached-fullscreen engine")
}

fn detached_surface() -> DetachedRef {
    DetachedRef {
        output: OutputId("out-a".to_owned()),
        surface: DetachedSurfaceId::parse("surface-fs").expect("surface id"),
    }
}

fn resident_then_detached(
    engine: &mut WorldEngine,
    screens: &[ScreenReport],
    surface: &DetachedRef,
    detached_native: &[NativeObservation],
) -> WindowFact {
    let resident = host_native_fact("win-fs", "out-a", rect(0, 0, 400, 560), "native-1");
    let _ = accepted(
        engine,
        &report(
            1,
            screens.to_vec(),
            vec![resident],
            vec![native_row("out-a", "native-1")],
            vec![],
            "",
            None,
            None,
        ),
    );
    let detached = WindowFact {
        fullscreen: Some(true),
        native_workspace: NativeWorkspaceFact::Null,
        detached_surface: Some(surface.clone()),
        ..fact("win-fs", "out-a", rect(0, 0, 800, 600))
    };
    let _ = accepted(
        engine,
        &report(
            2,
            screens.to_vec(),
            vec![detached.clone()],
            detached_native.to_vec(),
            vec![],
            "",
            None,
            None,
        ),
    );
    detached
}

fn host_native_fact(window: &str, output: &str, frame: Rect, native: &str) -> WindowFact {
    WindowFact {
        fullscreen_exitable: Some(true),
        native_workspace: NativeWorkspaceFact::Value(native.to_owned()),
        ..fact(window, output, frame)
    }
}

/// Admission focus must mirror `validate_pending_focus`'s
/// detached-fullscreen sibling exemption. A fullscreen window whose
/// fact is detached (retained logical home on this workspace, shown on
/// another Space) does not fence a newcomer's automatic admission
/// focus in its retained home domain.
#[test]
fn admission_focus_exempts_detached_fullscreen_sibling() {
    let mut engine = WorldEngine::new_test_bound_with_capabilities(
        "gen-1",
        "adapter-1",
        HostCapabilities {
            host_owned: true,
            detached_fullscreen_view: true,
            fullscreen: true,
            native_sticky: true,
            maximize: true,
            ..HostCapabilities::default()
        },
    )
    .expect("host-owned detached-fullscreen engine");
    let screens = vec![screen("out-a", 0, 800, 600)];
    let native = vec![native_row("out-a", "native-1")];
    let surface = DetachedRef {
        output: OutputId("out-a".to_owned()),
        surface: DetachedSurfaceId::parse("surface-fs").expect("surface id"),
    };

    // win-fs starts as an ordinary resident of native-1's workspace.
    let resident = host_native_fact("win-fs", "out-a", rect(0, 0, 400, 560), "native-1");
    let _ = accepted(
        &mut engine,
        &report(
            1,
            screens.clone(),
            vec![resident],
            native.clone(),
            vec![],
            "",
            None,
            None,
        ),
    );

    // win-fs goes fullscreen on a detached surface: detached fact, no
    // native workspace, retained home unchanged.
    let detached = WindowFact {
        fullscreen: Some(true),
        native_workspace: NativeWorkspaceFact::Null,
        detached_surface: Some(surface),
        ..fact("win-fs", "out-a", rect(0, 0, 800, 600))
    };
    let _ = accepted(
        &mut engine,
        &report(
            2,
            screens.clone(),
            vec![detached.clone()],
            native.clone(),
            vec![],
            "",
            None,
            None,
        ),
    );

    // A newcomer opens on the same (shown) workspace. Its admission
    // focus must not be fenced by the detached fullscreen sibling.
    let newcomer = host_native_fact("win-new", "out-a", rect(0, 0, 400, 560), "native-1");
    let reply = accepted(
        &mut engine,
        &report(
            3,
            screens,
            vec![detached, newcomer],
            native,
            vec![],
            "",
            None,
            None,
        ),
    );
    let request = reply
        .focus_request
        .expect("admission focus must not be withheld by a detached fullscreen sibling");
    assert_eq!(
        request.target,
        tiler_core::world_report::FocusTarget::Window(WindowId("win-new".to_owned()))
    );
    assert_eq!(request.cause, FocusRequestCause::AutomaticAdmission);
}

/// When the display is currently showing the detached fullscreen
/// surface, the retained home workspace is hidden behind it: a
/// newcomer there must not steal admission focus (REQ-INS-07b). The
/// exemption from commit 2205c743 applies only while the detached
/// surface is not what the display shows, as in the test above.
#[test]
fn admission_focus_withheld_while_detached_surface_displayed() {
    let mut engine = detached_engine();
    let screens = vec![screen("out-a", 0, 800, 600)];
    let surface = detached_surface();
    let shown = vec![detached_row("out-a", &surface)];
    let detached = resident_then_detached(&mut engine, &screens, &surface, &shown);

    let newcomer = host_native_fact("win-new", "out-a", rect(0, 0, 400, 560), "native-1");
    let reply = accepted(
        &mut engine,
        &report(
            3,
            screens,
            vec![detached, newcomer],
            shown,
            vec![],
            "",
            None,
            None,
        ),
    );
    assert!(
        reply.focus_request.is_none(),
        "newcomer behind the displayed detached surface must not take admission focus, got {:?}",
        reply.focus_request
    );
}

/// Same-report command case: the detached fullscreen window is the
/// focused window and a newcomer opens in the same report as a
/// current-focus command. Admission must not mint (and record) focus
/// for the newcomer before the command resolves its subject.
#[test]
fn admission_focus_withheld_for_same_report_current_focus_command() {
    let mut engine = detached_engine();
    let screens = vec![screen("out-a", 0, 800, 600)];
    let surface = detached_surface();
    let shown = vec![detached_row("out-a", &surface)];
    let detached = resident_then_detached(&mut engine, &screens, &surface, &shown);

    let newcomer = host_native_fact("win-new", "out-a", rect(0, 0, 400, 560), "native-1");
    let (outcome, settlements) = eval_report(
        &mut engine,
        &report(
            3,
            screens,
            vec![detached, newcomer],
            shown,
            vec![],
            "win-fs",
            Some(11),
            Some(WorldCommand::Focus {
                window: tiler_core::directional::WindowSubject::CurrentFocus,
            }),
        ),
    );
    let reply = match outcome {
        tiler_core::world_engine::WorldOutcome::Accepted(reply) => reply,
        other => panic!("expected accepted, got {other:?}"),
    };
    let _ = settlements;
    assert_eq!(
        reply.focus_request.as_ref().map(|r| r.target.clone()),
        Some(tiler_core::world_report::FocusTarget::Window(WindowId(
            "win-fs".to_owned()
        ))),
        "the current-focus command must act on the focused detached window, not the newcomer"
    );
}

/// Two-display scene: `win-fs` resident then detached fullscreen on
/// out-a (its surface displayed there), `win-b` resident on out-b.
/// Returns the engine and the facts/natives for the next report.
fn two_display_detached_scene() -> (
    WorldEngine,
    Vec<ScreenReport>,
    WindowFact,
    WindowFact,
    Vec<NativeObservation>,
) {
    let mut engine = detached_engine();
    let screens = vec![screen("out-a", 0, 800, 600), screen("out-b", 800, 800, 600)];
    let surface = detached_surface();
    let win_b = host_native_fact("win-b", "out-b", rect(800, 0, 400, 560), "native-2");
    let resident = host_native_fact("win-fs", "out-a", rect(0, 0, 400, 560), "native-1");
    let _ = accepted(
        &mut engine,
        &report(
            1,
            screens.clone(),
            vec![resident, win_b.clone()],
            vec![
                native_row("out-a", "native-1"),
                native_row("out-b", "native-2"),
            ],
            vec![],
            "",
            None,
            None,
        ),
    );
    let detached = WindowFact {
        fullscreen: Some(true),
        native_workspace: NativeWorkspaceFact::Null,
        detached_surface: Some(surface.clone()),
        ..fact("win-fs", "out-a", rect(0, 0, 800, 600))
    };
    let shown = vec![
        detached_row("out-a", &surface),
        native_row("out-b", "native-2"),
    ];
    let _ = accepted(
        &mut engine,
        &report(
            2,
            screens.clone(),
            vec![detached.clone(), win_b.clone()],
            shown.clone(),
            vec![],
            "",
            None,
            None,
        ),
    );
    (engine, screens, detached, win_b, shown)
}

/// Other-display locality leg (confirming current behaviour): while
/// out-a displays the detached fullscreen surface, a newcomer on
/// out-b still takes admission focus. The detached surface inactivates
/// only its own output's domain and the sibling fence is per-domain,
/// so the other display is unaffected when no fullscreen window is
/// focused.
#[test]
fn admission_focus_granted_on_other_display_while_detached_surface_displayed_elsewhere() {
    let (mut engine, screens, detached, win_b, shown) = two_display_detached_scene();
    let newcomer = host_native_fact("win-new-b", "out-b", rect(800, 0, 400, 560), "native-2");
    let reply = accepted(
        &mut engine,
        &report(
            3,
            screens,
            vec![detached, win_b, newcomer],
            shown,
            vec![],
            "",
            None,
            None,
        ),
    );
    let request = reply.focus_request.expect(
        "admission on the other display must not be fenced by the detached surface elsewhere",
    );
    assert_eq!(
        request.target,
        tiler_core::world_report::FocusTarget::Window(WindowId("win-new-b".to_owned()))
    );
    assert_eq!(request.cause, FocusRequestCause::AutomaticAdmission);
}

/// Other-display game-pause leg: the detached fullscreen window on
/// out-a is the focused window, and a newcomer opens on out-b in the
/// same report as a current-focus command. The focused-fullscreen
/// pause is global, so admission on out-b must spend without minting:
/// minting would record the newcomer as the logical cursor before the
/// command resolves its subject, and the command would then act on
/// the newcomer instead of the focused fullscreen window.
#[test]
fn admission_focus_withheld_on_other_display_while_fullscreen_focused() {
    let (mut engine, screens, detached, win_b, shown) = two_display_detached_scene();
    let newcomer = host_native_fact("win-new-b", "out-b", rect(800, 0, 400, 560), "native-2");
    let (outcome, _settlements) = eval_report(
        &mut engine,
        &report(
            3,
            screens,
            vec![detached, win_b, newcomer],
            shown,
            vec![],
            "win-fs",
            Some(11),
            Some(WorldCommand::Focus {
                window: tiler_core::directional::WindowSubject::CurrentFocus,
            }),
        ),
    );
    let reply = match outcome {
        tiler_core::world_engine::WorldOutcome::Accepted(reply) => reply,
        other => panic!("expected accepted, got {other:?}"),
    };
    assert_eq!(
        reply.focus_request.as_ref().map(|r| r.target.clone()),
        Some(tiler_core::world_report::FocusTarget::Window(WindowId(
            "win-fs".to_owned()
        ))),
        "the current-focus command must act on the focused fullscreen window, not the other-display newcomer"
    );
}
