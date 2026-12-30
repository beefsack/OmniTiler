//! Stage-4b cursor policy tests: core-owned focus-follows-cursor and
//! cross-output cursor-warp over normalized report facts.
//!
//! The adapter reports one cursor sample per report plus the two retained
//! behavior settings (both default off); the core owns every focus/warp
//! decision, pausing both under a focused fullscreen game, incomplete
//! inventory, and gesture barriers. Warp is cross-output only (the
//! approved i3/sway preset behavior): same-output focus never warps.

use crate::directional::{OutputId, WindowId};
use crate::geometry::Rect;
use crate::size_hints::WindowSizeHints;
use crate::world_engine::{WorldEngine, WorldOutcome};
use crate::world_report::{
    PresentationRowV4, WORLD_CONTRACT_VERSION, WindowFact, WorldCommand, WorldReplyV4,
    WorldReportV4,
};
use crate::world_v4_support_tests::empty_ingress;

fn rect(x: i32, y: i32, w: i32, h: i32) -> Rect {
    Rect { x, y, w, h }
}

fn screen(output: &str, x: i32) -> crate::world_report::ScreenReport {
    crate::world_report::ScreenReport {
        output: OutputId(output.to_owned()),
        full_rect: Some(rect(x, 0, 800, 600)),
        work_area: Some(rect(x, 0, 800, 560)),
        complete: true,
        scale: 1.0,
        identity: crate::world_report::OutputIdentity::unknown(),
    }
}

fn fact(window: &str, output: &str, x: i32) -> WindowFact {
    WindowFact {
        window: WindowId(window.to_owned()),
        output: Some(OutputId(output.to_owned())),
        rect: Some(rect(x, 0, 40, 90)),
        fullscreen: Some(false),
        maximized: Some(false),
        sticky: Some(false),
        hints: Some(WindowSizeHints::none()),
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
        app_id: None,
        executable: Some("synthetic.exe".to_owned()),
        process_id: Some("foreign-pid".to_owned()),
        class: Some("Synthetic".to_owned()),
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

fn fullscreen_fact(window: &str, output: &str, x: i32) -> WindowFact {
    WindowFact {
        fullscreen: Some(true),
        ..fact(window, output, x)
    }
}

fn minimized_fact(window: &str, output: &str) -> WindowFact {
    WindowFact {
        rect: None,
        minimized: Some(true),
        ..fact(window, output, 0)
    }
}

#[allow(clippy::too_many_arguments)]
fn report(
    request_seq: u64,
    observation_seq: u64,
    windows: Vec<WindowFact>,
    focused: &str,
    cursor: Option<(i32, i32)>,
    cursor_hit: Option<&str>,
    focus_follows_cursor: bool,
    cursor_warp: bool,
    inventory_complete: bool,
    gesture_barrier: bool,
) -> WorldReportV4 {
    command_report(
        request_seq,
        observation_seq,
        windows,
        focused,
        cursor,
        cursor_hit,
        focus_follows_cursor,
        cursor_warp,
        inventory_complete,
        gesture_barrier,
        None,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
fn command_report(
    request_seq: u64,
    observation_seq: u64,
    windows: Vec<WindowFact>,
    focused: &str,
    cursor: Option<(i32, i32)>,
    cursor_hit: Option<&str>,
    _focus_follows_cursor: bool,
    _cursor_warp: bool,
    inventory_complete: bool,
    gesture_barrier: bool,
    command_seq: Option<u64>,
    command: Option<WorldCommand>,
) -> WorldReportV4 {
    WorldReportV4 {
        contract_version: WORLD_CONTRACT_VERSION,
        adapter_incarnation: "adapter-1".to_owned(),
        core_generation: "gen-1".to_owned(),
        observation_seq,
        request_seq,
        request_id: format!("req-{request_seq}"),
        command_seq,
        command,
        screens: vec![screen("out-a", 0), screen("out-b", 800)],
        windows,
        closed: Vec::new(),
        native: Vec::new(),
        held_native: Vec::new(),
        cursor,
        cursor_hit: cursor_hit.map(|hit| WindowId(hit.to_owned())),
        focused_global: focused.to_owned(),
        foreground_known: !focused.is_empty(),
        action_foreground: None,
        action_cached: None,
        action_outputs: Vec::new(),
        primary_output: None,
        held_screens: Vec::new(),
        held_windows: Vec::new(),
        inventory_complete,
        gesture_barrier,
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
        presentation: PresentationRowV4::Valid(empty_ingress()),
        intent_records: Vec::new(),
        renderer_input: None,
        pointer_activity: None,
        warp_spent: None,
    }
}

fn accepted(engine: &mut WorldEngine, report: &WorldReportV4) -> WorldReplyV4 {
    match engine.handle_report(report, &[]).0 {
        WorldOutcome::Accepted(reply) => reply,
        other => panic!("expected accepted, got {other:?}"),
    }
}

/// Two tiled windows on out-a, focused on win-a: the hover rig. The first
/// report bootstraps (quiet); the second carries the cursor/settings under
/// test.
fn rig() -> WorldEngine {
    rig_with_focus_follows(false)
}

fn rig_with_focus_follows(enabled: bool) -> WorldEngine {
    let mut engine = WorldEngine::new_test_bound_with_initial_settings(
        "gen-1",
        "adapter-1",
        crate::connection::HostCapabilities {
            // Fixtures carry native sticky and maximize facts; the cursor
            // lane under test is the native route.
            native_sticky: true,
            maximize: true,
            ..Default::default()
        },
        vec![(
            "focusFollowsCursor".to_owned(),
            crate::connection::RawSettingValue::Bool(enabled),
        )],
    )
    .expect("valid generation");
    accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 100)],
            "win-a",
            Some((10, 10)),
            None,
            false,
            false,
            true,
            false,
        ),
    );
    engine
}

#[test]
fn focus_follows_off_by_default_mints_no_effect() {
    let mut engine = rig();
    // Cursor over win-b while win-a stays focused, both settings off.
    let reply = accepted(
        &mut engine,
        &report(
            2,
            2,
            vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 100)],
            "win-a",
            Some((110, 10)),
            None,
            false,
            false,
            true,
            false,
        ),
    );
    assert_eq!(reply.warp_request, None);
}

#[test]
fn focus_follows_on_mints_hover_effect() {
    let mut engine = rig_with_focus_follows(true);
    let reply = accepted(
        &mut engine,
        &report(
            2,
            2,
            vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 100)],
            "win-a",
            Some((110, 10)),
            Some("win-b"),
            true,
            false,
            true,
            false,
        ),
    );
    let request = reply.focus_request.as_ref().expect("hover request");
    assert_eq!(
        request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-b"
    );
    assert_eq!(request.id, format!("focus-{}", reply.state_revision));
    assert_eq!(request.issued_revision, reply.state_revision);
    assert_eq!(
        request.cause,
        crate::world_report::FocusRequestCause::FocusFollowsCursor
    );
    assert_eq!(request.cmd_seq, None);
    assert_eq!(request.after_shown, None);
    // Hover coupling is same-output here: no warp.
    assert_eq!(reply.warp_request, None);
}

#[test]
fn focus_follows_holds_when_already_focused() {
    let mut engine = rig();
    let reply = accepted(
        &mut engine,
        &report(
            2,
            2,
            vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 100)],
            "win-a",
            Some((10, 10)),
            Some("win-a"),
            true,
            false,
            true,
            false,
        ),
    );
    assert!(reply.focus_request.is_none());
}

#[test]
fn focus_follows_paused_under_focused_fullscreen_game() {
    let mut engine = rig();
    // The focused window reports fullscreen: a game pause. Hover coupling
    // must not steal focus away from (or toward) the game.
    let reply = accepted(
        &mut engine,
        &report(
            2,
            2,
            vec![
                fullscreen_fact("win-a", "out-a", 0),
                fact("win-b", "out-a", 100),
            ],
            "win-a",
            Some((110, 10)),
            Some("win-b"),
            true,
            false,
            true,
            false,
        ),
    );
    assert!(reply.focus_request.is_none());
}

#[test]
fn focus_follows_paused_on_incomplete_inventory() {
    let mut engine = rig();
    let reply = accepted(
        &mut engine,
        &report(
            2,
            2,
            vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 100)],
            "win-a",
            Some((110, 10)),
            Some("win-b"),
            true,
            false,
            false,
            false,
        ),
    );
    assert!(reply.focus_request.is_none());
}

#[test]
fn focus_follows_paused_under_gesture_barrier() {
    let mut engine = rig();
    let reply = accepted(
        &mut engine,
        &report(
            2,
            2,
            vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 100)],
            "win-a",
            Some((110, 10)),
            Some("win-b"),
            true,
            false,
            true,
            true,
        ),
    );
    assert!(reply.focus_request.is_none());
}

#[test]
fn focus_follows_ignores_cursor_outside_every_window() {
    let mut engine = rig();
    // Cursor on empty area (past both frames): no hover target, no effect.
    let reply = accepted(
        &mut engine,
        &report(
            2,
            2,
            vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 100)],
            "win-a",
            Some((500, 500)),
            None,
            true,
            false,
            true,
            false,
        ),
    );
    assert!(reply.focus_request.is_none());
}

/// Two-output rig: win-a on out-a focused, win-b on out-b.
fn cross_rig() -> WorldEngine {
    cross_rig_with_warp(false)
}

fn cross_rig_with_warp(enabled: bool) -> WorldEngine {
    let capabilities = crate::connection::HostCapabilities {
        warp: enabled,
        // Fixtures carry native sticky and maximize facts; the warp lane
        // under test is the native route.
        native_sticky: true,
        maximize: true,
        ..Default::default()
    };
    let mut engine = WorldEngine::new_test_bound_with_initial_settings(
        "gen-1",
        "adapter-1",
        capabilities,
        vec![(
            "cursorWarp".to_owned(),
            crate::connection::RawSettingValue::Bool(enabled),
        )],
    )
    .expect("valid generation");
    accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![fact("win-a", "out-a", 0), fact("win-b", "out-b", 800)],
            "win-a",
            Some((10, 10)),
            None,
            false,
            false,
            true,
            false,
        ),
    );
    engine
}

/// Same-output rig with the warp lane enabled: both windows on out-a, so
/// a cross-window focus never crosses an output.
fn rig_with_warp() -> WorldEngine {
    let mut engine = WorldEngine::new_test_bound_with_initial_settings(
        "gen-1",
        "adapter-1",
        crate::connection::HostCapabilities {
            warp: true,
            native_sticky: true,
            maximize: true,
            ..Default::default()
        },
        vec![(
            "cursorWarp".to_owned(),
            crate::connection::RawSettingValue::Bool(true),
        )],
    )
    .expect("valid generation");
    accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 100)],
            "win-a",
            Some((10, 10)),
            None,
            false,
            false,
            true,
            false,
        ),
    );
    engine
}

/// One cross-output report for the two-output warp rig: `command` names an
/// explicit focus target plus its command sequence (focus stays on win-a
/// otherwise), and the pointer/spend witnesses are stamped explicitly.
fn cross_warp_report(
    seq: u64,
    cursor: (i32, i32),
    pointer: Option<u64>,
    spent: Option<&str>,
    command: Option<(&str, u64)>,
) -> WorldReportV4 {
    let mut report = command_report(
        seq,
        seq,
        vec![fact("win-a", "out-a", 0), fact("win-b", "out-b", 800)],
        "win-a",
        Some(cursor),
        None,
        false,
        true,
        true,
        false,
        command.map(|(_, seq)| seq),
        command.map(|(target, _)| WorldCommand::Focus {
            window: crate::directional::WindowSubject::Window(WindowId(target.to_owned())),
        }),
    );
    report.pointer_activity = pointer;
    report.warp_spent = spent.map(str::to_owned);
    report
}

#[test]
fn warp_off_by_default_publishes_no_point() {
    let mut engine = cross_rig();
    // Explicit cross-output focus with warp off: effect rides, no point.
    let reply = accepted(
        &mut engine,
        &command_report(
            2,
            2,
            vec![fact("win-a", "out-a", 0), fact("win-b", "out-b", 800)],
            "win-a",
            Some((10, 10)),
            None,
            false,
            false,
            true,
            false,
            Some(11),
            Some(WorldCommand::Focus {
                window: crate::directional::WindowSubject::Window(WindowId("win-b".to_owned())),
            }),
        ),
    );
    let request = reply
        .focus_request
        .as_ref()
        .expect("explicit focus request");
    assert_eq!(
        request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-b"
    );
    assert_eq!(request.id, format!("focus-{}", reply.state_revision));
    assert_eq!(request.issued_revision, reply.state_revision);
    assert_eq!(
        request.cause,
        crate::world_report::FocusRequestCause::ExplicitCommand
    );
    assert_eq!(request.cmd_seq, Some(11));
    assert_eq!(reply.warp_request, None);
}

#[test]
fn warp_publishes_cross_output_centre() {
    let mut engine = cross_rig_with_warp(true);
    let mut report = command_report(
        2,
        2,
        vec![fact("win-a", "out-a", 0), fact("win-b", "out-b", 800)],
        "win-a",
        Some((10, 10)),
        None,
        false,
        true,
        true,
        false,
        Some(11),
        Some(WorldCommand::Focus {
            window: crate::directional::WindowSubject::Window(WindowId("win-b".to_owned())),
        }),
    );
    report.pointer_activity = Some(4);
    let reply = accepted(&mut engine, &report);
    let request = reply
        .focus_request
        .as_ref()
        .expect("explicit focus request");
    assert_eq!(
        request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-b"
    );
    assert_eq!(request.id, format!("focus-{}", reply.state_revision));
    assert_eq!(request.issued_revision, reply.state_revision);
    assert_eq!(
        request.cause,
        crate::world_report::FocusRequestCause::ExplicitCommand
    );
    assert_eq!(request.cmd_seq, Some(11));
    // Win-b's desired row carries its effective frame; the warp point is
    // that frame's centre, inside out-b's work area.
    let row = reply
        .windows
        .iter()
        .find(|row| row.lifetime.0 == "win-b")
        .expect("win-b row");
    let frame = row.effective_frame.expect("tiled target has a frame");
    let want = (
        frame.x.saturating_add(frame.w / 2),
        frame.y.saturating_add(frame.h / 2),
    );
    let warp = reply.warp_request.as_ref().expect("retained warp request");
    assert_eq!(warp.id, "warp-0");
    assert_eq!(warp.target.0, "win-b");
    assert_eq!(warp.revision, reply.state_revision);
    assert_eq!(warp.output, row.output);
    assert_eq!(warp.workspace.0, row.workspace);
    assert_eq!(warp.pointer_baseline, Some(4));
    assert_eq!(warp.point, want);
    let area = rect(800, 0, 800, 560);
    let (x, y) = want;
    assert!(x >= area.x && x < area.x + area.w);
    assert!(y >= area.y && y < area.y + area.h);
}

#[test]
fn warp_skips_same_output_focus() {
    let mut engine = rig_with_warp();
    let mut report = command_report(
        2,
        2,
        vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 100)],
        "win-a",
        Some((10, 10)),
        None,
        false,
        true,
        true,
        false,
        Some(11),
        Some(WorldCommand::Focus {
            window: crate::directional::WindowSubject::Window(WindowId("win-b".to_owned())),
        }),
    );
    report.pointer_activity = Some(0);
    let reply = accepted(&mut engine, &report);
    let request = reply
        .focus_request
        .as_ref()
        .expect("explicit focus request");
    assert_eq!(
        request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-b"
    );
    assert_eq!(request.id, format!("focus-{}", reply.state_revision));
    assert_eq!(request.issued_revision, reply.state_revision);
    assert_eq!(
        request.cause,
        crate::world_report::FocusRequestCause::ExplicitCommand
    );
    assert_eq!(request.cmd_seq, Some(11));
    assert_eq!(reply.warp_request, None);
}

#[test]
fn warp_paused_under_focused_fullscreen_game() {
    let mut engine = cross_rig();
    // Even with an explicit cross-output focus effect, a focused
    // fullscreen game pauses the warp point: the cursor must not move.
    let reply = accepted(
        &mut engine,
        &command_report(
            2,
            2,
            vec![
                fullscreen_fact("win-a", "out-a", 0),
                fact("win-b", "out-b", 800),
            ],
            "win-a",
            Some((10, 10)),
            None,
            false,
            true,
            true,
            false,
            Some(11),
            Some(WorldCommand::Focus {
                window: crate::directional::WindowSubject::Window(WindowId("win-b".to_owned())),
            }),
        ),
    );
    assert_eq!(reply.warp_request, None);
}

#[test]
fn warp_needs_a_known_cursor_output() {
    for cursor in [None, Some((5000, 5000))] {
        let mut engine = cross_rig();
        let reply = accepted(
            &mut engine,
            &command_report(
                2,
                2,
                vec![fact("win-a", "out-a", 0), fact("win-b", "out-b", 800)],
                "win-a",
                cursor,
                None,
                false,
                true,
                true,
                false,
                Some(11),
                Some(WorldCommand::Focus {
                    window: crate::directional::WindowSubject::Window(WindowId("win-b".to_owned())),
                }),
            ),
        );
        assert_eq!(reply.warp_request, None, "cursor {cursor:?}");
    }
}

/// Three tiled windows on out-a, win-c exactly overlapping win-b.
fn overlap_rig() -> WorldEngine {
    let mut engine = WorldEngine::new_test_bound_with_initial_settings(
        "gen-1",
        "adapter-1",
        crate::connection::HostCapabilities {
            // Fixtures carry native sticky and maximize facts; the cursor
            // lane under test is the native route.
            native_sticky: true,
            maximize: true,
            ..Default::default()
        },
        vec![(
            "focusFollowsCursor".to_owned(),
            crate::connection::RawSettingValue::Bool(true),
        )],
    )
    .expect("valid generation");
    accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![
                fact("win-a", "out-a", 0),
                fact("win-b", "out-a", 100),
                fact("win-c", "out-a", 100),
            ],
            "win-a",
            Some((10, 10)),
            None,
            false,
            false,
            true,
            false,
        ),
    );
    engine
}

#[test]
fn focus_follows_overlap_uses_topmost_hit() {
    // win-b and win-c overlap exactly; the native hit names the topmost
    // one and the core couples to it without guessing by area or order.
    let mut engine = overlap_rig();
    let reply = accepted(
        &mut engine,
        &report(
            2,
            2,
            vec![
                fact("win-a", "out-a", 0),
                fact("win-b", "out-a", 100),
                fact("win-c", "out-a", 100),
            ],
            "win-a",
            Some((110, 10)),
            Some("win-c"),
            true,
            false,
            true,
            false,
        ),
    );
    let request = reply.focus_request.as_ref().expect("hover request");
    assert_eq!(
        request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-c"
    );
    assert_eq!(request.id, format!("focus-{}", reply.state_revision));
    assert_eq!(request.issued_revision, reply.state_revision);
    assert_eq!(
        request.cause,
        crate::world_report::FocusRequestCause::FocusFollowsCursor
    );
    assert_eq!(request.cmd_seq, None);
    assert_eq!(request.after_shown, None);
}

#[test]
fn focus_follows_absent_hit_mints_nothing() {
    // The cursor sits over an eligible window but the adapter reports no
    // hit (foreign or occluded pixels): no FFC, never a rectangle guess.
    let mut engine = rig();
    let reply = accepted(
        &mut engine,
        &report(
            2,
            2,
            vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 100)],
            "win-a",
            Some((110, 10)),
            None,
            true,
            false,
            true,
            false,
        ),
    );
    assert!(reply.focus_request.is_none());
}

#[test]
fn focus_follows_hit_beats_rectangles() {
    // The hit names win-b while the cursor point sits inside win-a's
    // frame: the native hit decides, not the cursor math. The cursor
    // moved within win-a's frame (boot point was (10, 10)) so the
    // report is a genuine crossing under the crossing-only rule.
    let mut engine = rig_with_focus_follows(true);
    let reply = accepted(
        &mut engine,
        &report(
            2,
            2,
            vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 100)],
            "win-a",
            Some((50, 10)),
            Some("win-b"),
            true,
            false,
            true,
            false,
        ),
    );
    let request = reply.focus_request.as_ref().expect("hover request");
    assert_eq!(
        request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-b"
    );
    assert_eq!(request.id, format!("focus-{}", reply.state_revision));
    assert_eq!(request.issued_revision, reply.state_revision);
    assert_eq!(
        request.cause,
        crate::world_report::FocusRequestCause::FocusFollowsCursor
    );
    assert_eq!(request.cmd_seq, None);
    assert_eq!(request.after_shown, None);
}

#[test]
fn focus_follows_minimized_hit_mints_nothing() {
    // A hit naming a minimized lifetime is not a visible hover target:
    // no FFC, even with a moved cursor and no stronger focus.
    let mut engine = rig();
    let reply = accepted(
        &mut engine,
        &report(
            2,
            2,
            vec![fact("win-a", "out-a", 0), minimized_fact("win-b", "out-a")],
            "win-a",
            Some((110, 10)),
            Some("win-b"),
            true,
            false,
            true,
            false,
        ),
    );
    assert!(reply.focus_request.is_none());
}

#[test]
fn focus_follows_stale_hit_refuses() {
    // A hit naming no reported window (stale or recycled id) refuses the
    // report instead of focusing blindly.
    let mut engine = rig();
    match engine
        .handle_report(
            &report(
                2,
                2,
                vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 100)],
                "win-a",
                Some((110, 10)),
                Some("win-ghost"),
                true,
                false,
                true,
                false,
            ),
            &[],
        )
        .0
    {
        WorldOutcome::Rejected { kind, .. } => assert_eq!(kind, "snapshot-invalid"),
        other => panic!("expected rejection, got {other:?}"),
    }
}

#[test]
fn focus_follows_hit_without_cursor_refuses() {
    // A hit without the cursor position it was resolved from refuses:
    // the two always travel together.
    let mut engine = rig();
    match engine
        .handle_report(
            &report(
                2,
                2,
                vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 100)],
                "win-a",
                None,
                Some("win-b"),
                true,
                false,
                true,
                false,
            ),
            &[],
        )
        .0
    {
        WorldOutcome::Rejected { kind, .. } => assert_eq!(kind, "snapshot-invalid"),
        other => panic!("expected rejection, got {other:?}"),
    }
}

#[test]
fn focus_follows_ignores_noncurrent_view() {
    // After the view on out-b moves away, win-b's fact is a non-current
    // snapshot: hover must not couple to it.
    let mut engine = cross_rig();
    let current = engine.logical_view("out-b").expect("out-b view");
    let other = engine
        .logical_ring("out-b")
        .into_iter()
        .find(|id| id != &current)
        .expect("second workspace on out-b");
    accepted(
        &mut engine,
        &command_report(
            2,
            2,
            vec![fact("win-a", "out-a", 0), fact("win-b", "out-b", 800)],
            "win-a",
            Some((10, 10)),
            Some("win-a"),
            true,
            false,
            true,
            false,
            Some(11),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-b".to_owned()),
                workspace: crate::directional::WorkspaceId(other),
            }),
        ),
    );
    let reply = accepted(
        &mut engine,
        &report(
            3,
            3,
            vec![fact("win-a", "out-a", 0), fact("win-b", "out-b", 800)],
            "win-a",
            Some((810, 10)),
            Some("win-b"),
            true,
            false,
            true,
            false,
        ),
    );
    assert!(reply.focus_request.is_none());
}

#[test]
fn focus_follows_static_cursor_never_resteals() {
    // Hover couples once on movement; a later keyboard command moving
    // focus away must not be undone by the unchanged cursor.
    let mut engine = rig_with_focus_follows(true);
    let coupled = accepted(
        &mut engine,
        &report(
            2,
            2,
            vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 100)],
            "win-a",
            Some((110, 10)),
            Some("win-b"),
            true,
            false,
            true,
            false,
        ),
    );
    let coupled_request = coupled.focus_request.clone().expect("hover request");
    assert_eq!(
        coupled_request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-b"
    );
    assert_eq!(
        coupled_request.id,
        format!("focus-{}", coupled.state_revision)
    );
    assert_eq!(coupled_request.issued_revision, coupled.state_revision);
    assert_eq!(
        coupled_request.cause,
        crate::world_report::FocusRequestCause::FocusFollowsCursor
    );
    assert_eq!(coupled_request.cmd_seq, None);
    assert_eq!(coupled_request.after_shown, None);
    // Adapter applies the coupling: focus arrives on win-b.
    let idle = accepted(
        &mut engine,
        &report(
            3,
            3,
            vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 100)],
            "win-b",
            Some((110, 10)),
            Some("win-b"),
            true,
            false,
            true,
            false,
        ),
    );
    assert!(
        idle.focus_request.is_none(),
        "target equality satisfies the hover: {idle:?}"
    );
    // Keyboard command moves focus back to win-a; the static cursor over
    // win-b must not steal it back, neither now nor on the next
    // observation.
    let commanded = accepted(
        &mut engine,
        &command_report(
            4,
            4,
            vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 100)],
            "win-b",
            Some((110, 10)),
            Some("win-b"),
            true,
            false,
            true,
            false,
            Some(11),
            Some(WorldCommand::Focus {
                window: crate::directional::WindowSubject::Window(WindowId("win-a".to_owned())),
            }),
        ),
    );
    let commanded_request = commanded
        .focus_request
        .clone()
        .expect("explicit focus request");
    assert_eq!(
        commanded_request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-a"
    );
    assert_eq!(
        commanded_request.id,
        format!("focus-{}", commanded.state_revision)
    );
    assert_eq!(commanded_request.issued_revision, commanded.state_revision);
    assert_eq!(
        commanded_request.cause,
        crate::world_report::FocusRequestCause::ExplicitCommand
    );
    assert_eq!(commanded_request.cmd_seq, Some(11));
    let settled = accepted(
        &mut engine,
        &report(
            5,
            5,
            vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 100)],
            "win-a",
            Some((110, 10)),
            Some("win-b"),
            true,
            false,
            true,
            false,
        ),
    );
    assert!(
        settled.focus_request.is_none(),
        "target equality satisfies the explicit grant: {settled:?}"
    );
}

#[test]
fn focus_follows_same_window_motion_after_keyboard_focus_never_reclaims() {
    // Hover couples once on entry. A later native keyboard focus change
    // away from the hovered window must not be undone by moving the
    // pointer inside that same window: only leaving and re-entering
    // (a genuine crossing) authorises hover focus again.
    let mut engine = rig_with_focus_follows(true);
    let windows = || vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 100)];
    // Enter win-b: hover couples.
    let entered = accepted(
        &mut engine,
        &report(
            2,
            2,
            windows(),
            "win-a",
            Some((110, 10)),
            Some("win-b"),
            true,
            false,
            true,
            false,
        ),
    );
    assert_eq!(
        entered
            .focus_request
            .as_ref()
            .expect("entry request")
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-b",
        "entering win-b couples hover focus"
    );
    // Arrival: focus catches up to the hover.
    let arrived = accepted(
        &mut engine,
        &report(
            3,
            3,
            windows(),
            "win-b",
            Some((110, 10)),
            Some("win-b"),
            true,
            false,
            true,
            false,
        ),
    );
    assert!(arrived.focus_request.is_none(), "arrival mints nothing");
    // Native keyboard focus moves to win-a while the pointer stays over
    // win-b; moving inside win-b afterwards must not reclaim it.
    let moved_inside = accepted(
        &mut engine,
        &report(
            4,
            4,
            windows(),
            "win-a",
            Some((120, 10)),
            Some("win-b"),
            true,
            false,
            true,
            false,
        ),
    );
    assert!(
        moved_inside.focus_request.is_none(),
        "same-window motion after a keyboard focus change never reclaims: {moved_inside:?}"
    );
    // Leaving every window clears the hover memory...
    let left = accepted(
        &mut engine,
        &report(
            5,
            5,
            windows(),
            "win-a",
            Some((500, 500)),
            None,
            true,
            false,
            true,
            false,
        ),
    );
    assert!(left.focus_request.is_none(), "departure mints nothing");
    // ...and re-entering win-b is a genuine crossing again.
    let reentered = accepted(
        &mut engine,
        &report(
            6,
            6,
            windows(),
            "win-a",
            Some((130, 10)),
            Some("win-b"),
            true,
            false,
            true,
            false,
        ),
    );
    assert_eq!(
        reentered
            .focus_request
            .as_ref()
            .expect("re-entry request")
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-b",
        "leaving and re-entering re-authorises hover focus"
    );
}

#[test]
fn focus_follows_static_cursor_new_hit_never_mints() {
    // A new hit under a pointer that did not move (content arriving or
    // rearranging under a resting cursor) is not an entry: hover focus
    // needs genuine pointer movement into the window.
    let mut engine = rig_with_focus_follows(true);
    let reply = accepted(
        &mut engine,
        &report(
            2,
            2,
            vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 100)],
            "win-a",
            Some((10, 10)),
            Some("win-b"),
            true,
            false,
            true,
            false,
        ),
    );
    assert!(
        reply.focus_request.is_none(),
        "static cursor over a new hit mints no hover focus: {reply:?}"
    );
}

#[test]
fn focus_follows_entry_on_stronger_candidate_report_never_reclaims() {
    // The pointer enters win-b on a report whose explicit focus
    // candidate wins, so the hover gate never runs for that report.
    // The entry is still the preceding accepted hit: moving inside
    // win-b on the next report is same-window motion, not a fresh
    // entry, and must never reclaim focus from win-a.
    let mut engine = rig_with_focus_follows(true);
    let windows = || vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 100)];
    let entered = accepted(
        &mut engine,
        &command_report(
            2,
            2,
            windows(),
            "win-a",
            Some((110, 10)),
            Some("win-b"),
            true,
            false,
            true,
            false,
            Some(11),
            Some(WorldCommand::Focus {
                window: crate::directional::WindowSubject::Window(WindowId("win-a".to_owned())),
            }),
        ),
    );
    assert_eq!(
        entered
            .focus_request
            .as_ref()
            .expect("explicit request")
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-a",
        "the stronger explicit candidate owns the entry report"
    );
    let moved_inside = accepted(
        &mut engine,
        &report(
            3,
            3,
            windows(),
            "win-a",
            Some((120, 10)),
            Some("win-b"),
            true,
            false,
            true,
            false,
        ),
    );
    assert!(
        moved_inside.focus_request.as_ref().is_none_or(|request| {
            !(request.cause == crate::world_report::FocusRequestCause::FocusFollowsCursor
                && request
                    .target
                    .window_id()
                    .expect("window focus target")
                    .0
                    .clone()
                    == "win-b")
        }),
        "same-window motion after a stronger-candidate entry never reclaims: {moved_inside:?}"
    );
}

#[test]
fn focus_follows_unaccepted_departure_and_return_is_same_window_motion() {
    // Accepted-sampling limit, pinned: the pointer leaves win-b and
    // returns between accepted reports, but no accepted report ever
    // names the departure. The next accepted report at a new point
    // inside win-b is indistinguishable from same-window motion, so
    // it mints nothing. A truthful-hit adapter (GNOME) and a fully
    // truthful KDE hit share this limit; only per-event enter/leave
    // evidence (which core does not consume) could tell them apart.
    let mut engine = rig_with_focus_follows(true);
    let windows = || vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 100)];
    let entered = accepted(
        &mut engine,
        &report(
            2,
            2,
            windows(),
            "win-a",
            Some((110, 10)),
            Some("win-b"),
            true,
            false,
            true,
            false,
        ),
    );
    assert_eq!(
        entered
            .focus_request
            .as_ref()
            .expect("entry request")
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-b",
        "entering win-b couples hover focus"
    );
    let arrived = accepted(
        &mut engine,
        &report(
            3,
            3,
            windows(),
            "win-b",
            Some((110, 10)),
            Some("win-b"),
            true,
            false,
            true,
            false,
        ),
    );
    assert!(arrived.focus_request.is_none(), "arrival mints nothing");
    // Keyboard focus returns to win-a while the pointer rests in win-b.
    let rested = accepted(
        &mut engine,
        &report(
            4,
            4,
            windows(),
            "win-a",
            Some((110, 10)),
            Some("win-b"),
            true,
            false,
            true,
            false,
        ),
    );
    assert!(rested.focus_request.is_none(), "resting never reclaims");
    // Departure to empty space and return happen with no accepted
    // report between: sampled as plain motion inside win-b.
    let returned = accepted(
        &mut engine,
        &report(
            5,
            5,
            windows(),
            "win-a",
            Some((120, 10)),
            Some("win-b"),
            true,
            false,
            true,
            false,
        ),
    );
    assert!(
        returned.focus_request.is_none(),
        "unaccepted departure and return mint nothing: {returned:?}"
    );
}

#[test]
fn focus_follows_seeds_after_fullscreen_missing_sample() {
    // User 2026-12-27: after fullscreen, a window appearing under the
    // pointer is not an entry. No cursor sample is unknown (not an
    // observed departure): the suspended reports carry no point, so
    // the first usable sample on exit only seeds the preceding pair.
    // Leaving and re-entering afterwards is a genuine entry again.
    let mut engine = WorldEngine::new_test_bound_with_initial_settings(
        "gen-1",
        "adapter-1",
        crate::connection::HostCapabilities {
            native_sticky: true,
            maximize: true,
            ..Default::default()
        },
        vec![(
            "focusFollowsCursor".to_owned(),
            crate::connection::RawSettingValue::Bool(true),
        )],
    )
    .expect("valid generation");
    let windows = || {
        vec![
            fact("win-a", "out-a", 0),
            fact("win-b", "out-a", 100),
            fullscreen_fact("win-game", "out-a", 200),
        ]
    };
    accepted(
        &mut engine,
        &report(
            1,
            1,
            windows(),
            "win-a",
            Some((10, 10)),
            Some("win-a"),
            true,
            false,
            true,
            false,
        ),
    );
    // Focused fullscreen game: the adapter suspends cursor facts, so
    // accepted reports carry no sample at all.
    let suspended = accepted(
        &mut engine,
        &report(
            2,
            2,
            windows(),
            "win-game",
            None,
            None,
            true,
            false,
            true,
            false,
        ),
    );
    assert!(
        suspended.focus_request.is_none(),
        "suspension mints nothing: {suspended:?}"
    );
    // Exit (the game window is gone): win-b is under the pointer.
    // First usable sample only seeds - no entry evidence survives
    // the missing-sample gap.
    let after_exit = || vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 100)];
    let exited = accepted(
        &mut engine,
        &report(
            3,
            3,
            after_exit(),
            "win-a",
            Some((110, 10)),
            Some("win-b"),
            true,
            false,
            true,
            false,
        ),
    );
    assert!(
        exited.focus_request.is_none(),
        "first sample after the gap only seeds: {exited:?}"
    );
    let left = accepted(
        &mut engine,
        &report(
            4,
            4,
            after_exit(),
            "win-a",
            Some((400, 20)),
            None,
            true,
            false,
            true,
            false,
        ),
    );
    assert!(left.focus_request.is_none(), "departure mints nothing");
    let reentered = accepted(
        &mut engine,
        &report(
            5,
            5,
            after_exit(),
            "win-a",
            Some((115, 20)),
            Some("win-b"),
            true,
            false,
            true,
            false,
        ),
    );
    assert_eq!(
        reentered
            .focus_request
            .as_ref()
            .expect("re-entry request")
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-b",
        "leave and re-enter after the seed is a genuine entry"
    );
}

#[test]
fn focus_follows_seeds_after_unknown_sample_then_enter_another() {
    // The same one rule with no fullscreen fact involved (grab,
    // disable/enable, boot gaps all present as a missing point): a
    // missing sample is unknown, the next usable sample seeds, and
    // entering a different window afterwards mints normally.
    let mut engine = rig_with_focus_follows(true);
    let windows = || vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 100)];
    let missing = accepted(
        &mut engine,
        &report(
            2,
            2,
            windows(),
            "win-a",
            None,
            None,
            true,
            false,
            true,
            false,
        ),
    );
    assert!(missing.focus_request.is_none(), "no sample mints nothing");
    let seeded = accepted(
        &mut engine,
        &report(
            3,
            3,
            windows(),
            "win-a",
            Some((110, 10)),
            Some("win-b"),
            true,
            false,
            true,
            false,
        ),
    );
    assert!(
        seeded.focus_request.is_none(),
        "first usable sample after an unknown gap only seeds: {seeded:?}"
    );
    let entered = accepted(
        &mut engine,
        &report(
            4,
            4,
            windows(),
            "win-b",
            Some((10, 10)),
            Some("win-a"),
            true,
            false,
            true,
            false,
        ),
    );
    assert_eq!(
        entered
            .focus_request
            .as_ref()
            .expect("entry request")
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-a",
        "entering another window after the seed mints"
    );
}

#[test]
fn focus_follows_enable_transition_seeds_without_entry() {
    // The actual GNOME sequence: point-only reports while the
    // setting is off leave the preceding hit unobserved, so on
    // enable the adapter first rides one null cursor report. The
    // existing missing-sample reappearance seed then makes the
    // next picking report seed-only - a 1px move inside the window
    // under the cursor is not an entry - while a later
    // leave-and-re-enter mints normally.
    let mut engine = rig_with_focus_follows(false);
    let windows = || vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 100)];
    let off = accepted(
        &mut engine,
        &report(
            2,
            2,
            windows(),
            "win-a",
            Some((110, 10)),
            None,
            false,
            false,
            true,
            false,
        ),
    );
    assert!(off.focus_request.is_none(), "setting off mints nothing");
    let generation = engine.core_generation();
    engine
        .handle_settings(&crate::connection::SettingsRequest {
            adapter: "adapter-1".to_owned(),
            generation: generation.to_owned(),
            request: "enable-ffc".to_owned(),
            revision: 1,
            values: vec![(
                "focusFollowsCursor".to_owned(),
                crate::connection::RawSettingValue::Bool(true),
            )],
        })
        .expect("enable accepted");
    // GNOME transition null report: no point, no hit. Accepted, it
    // opens the missing-sample gap the reappearance seed keys on.
    let transition = accepted(
        &mut engine,
        &report(
            3,
            3,
            windows(),
            "win-a",
            None,
            None,
            true,
            false,
            true,
            false,
        ),
    );
    assert!(
        transition.focus_request.is_none(),
        "null transition mints nothing"
    );
    let seeded = accepted(
        &mut engine,
        &report(
            4,
            4,
            windows(),
            "win-a",
            Some((111, 10)),
            Some("win-b"),
            true,
            false,
            true,
            false,
        ),
    );
    assert!(
        seeded.focus_request.is_none(),
        "first picking report after the null only seeds: {seeded:?}"
    );
    let left = accepted(
        &mut engine,
        &report(
            5,
            5,
            windows(),
            "win-a",
            Some((400, 20)),
            None,
            true,
            false,
            true,
            false,
        ),
    );
    assert!(left.focus_request.is_none(), "departure mints nothing");
    let entered = accepted(
        &mut engine,
        &report(
            6,
            6,
            windows(),
            "win-a",
            Some((115, 20)),
            Some("win-b"),
            true,
            false,
            true,
            false,
        ),
    );
    let request = entered.focus_request.as_ref().expect("real entry request");
    assert_eq!(
        request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-b",
        "real entry after the seed mints"
    );
}

#[test]
fn point_only_cursor_routes_switch_and_fresh_placement() {
    // Display routing reads the point alone: a hitless point on out-b
    // routes a numbered switch to out-b and homes a newcomer there
    // under the default cursor-output placement, with FFC off.
    let mut engine = cross_rig();
    let before_b = engine.logical_view("out-b").expect("out-b view");
    let switched = accepted(
        &mut engine,
        &command_report(
            2,
            2,
            vec![fact("win-a", "out-a", 0), fact("win-b", "out-b", 800)],
            "win-a",
            Some((900, 10)),
            None,
            false,
            false,
            true,
            false,
            Some(11),
            Some(WorldCommand::SelectNumbered {
                output: None,
                index: 2,
            }),
        ),
    );
    assert!(
        switched.focus_request.is_none(),
        "point-only switch mints no hover focus: {switched:?}"
    );
    assert_ne!(
        engine
            .logical_view("out-b")
            .expect("out-b view after switch"),
        before_b,
        "numbered switch acted on the cursor output"
    );
    let admitted = accepted(
        &mut engine,
        &report(
            3,
            3,
            vec![
                fact("win-a", "out-a", 0),
                fact("win-b", "out-b", 800),
                fact("win-c", "out-a", 200),
            ],
            "win-a",
            Some((900, 10)),
            None,
            false,
            false,
            true,
            false,
        ),
    );
    let row = admitted
        .windows
        .iter()
        .find(|row| row.lifetime.0 == "win-c")
        .expect("newcomer row");
    assert_eq!(row.output.0, "out-b", "newcomer homed on the cursor output");
}

#[test]
fn focus_follows_yields_to_fresh_admission() {
    // A newcomer on the same report takes the only focus effect; hover
    // coupling stands down even with a moved cursor over another window.
    let mut engine = rig();
    let reply = accepted(
        &mut engine,
        &report(
            2,
            2,
            vec![
                fact("win-a", "out-a", 0),
                fact("win-b", "out-a", 100),
                fact("win-c", "out-a", 200),
            ],
            "win-a",
            Some((110, 10)),
            Some("win-b"),
            true,
            false,
            true,
            false,
        ),
    );
    let request = reply.focus_request.as_ref().expect("admission request");
    assert_eq!(
        request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-c"
    );
    assert_eq!(request.id, format!("focus-{}", reply.state_revision));
    assert_eq!(request.issued_revision, reply.state_revision);
    assert_eq!(
        request.cause,
        crate::world_report::FocusRequestCause::AutomaticAdmission
    );
    assert_eq!(request.cmd_seq, None);
    assert_eq!(request.after_shown, None);
}

#[test]
fn focus_follows_yields_to_explicit_command_focus() {
    // An explicit focus command wins; hover coupling mints nothing
    // alongside it even with a moved cursor over the command target.
    let mut engine = rig();
    let reply = accepted(
        &mut engine,
        &command_report(
            2,
            2,
            vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 100)],
            "win-a",
            Some((110, 10)),
            Some("win-b"),
            true,
            false,
            true,
            false,
            Some(11),
            Some(WorldCommand::Focus {
                window: crate::directional::WindowSubject::Window(WindowId("win-b".to_owned())),
            }),
        ),
    );
    let request = reply
        .focus_request
        .as_ref()
        .expect("explicit focus request");
    assert_eq!(
        request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-b"
    );
    assert_eq!(request.id, format!("focus-{}", reply.state_revision));
    assert_eq!(request.issued_revision, reply.state_revision);
    assert_eq!(
        request.cause,
        crate::world_report::FocusRequestCause::ExplicitCommand
    );
    assert_eq!(request.cmd_seq, Some(11));
}

#[test]
fn warp_follows_single_explicit_grant_not_superseded_admission() {
    // V4 supersession (docs/decisions/commands.md#kde-rapid-input: the adapter
    // applies only the latest publication, superseded unissued targets drop;
    // world_run_v4.rs batch-focus resolution: the first explicit batch Focus
    // supersedes every unissued prior Focus): the newcomer admission Focus for
    // win-c drops under the explicit batch Focus for win-a, so only the
    // explicit grant publishes. The surviving focus stays on the cursor
    // output, so no warp rides the superseded cross-output admission.
    // Map: world_rapid_input_tests::rapid_input_batch_focus_supersedes_admission_focus.
    let mut engine = cross_rig();
    let reply = accepted(
        &mut engine,
        &command_report(
            2,
            2,
            vec![
                fact("win-a", "out-a", 0),
                fact("win-b", "out-b", 800),
                fact("win-c", "out-b", 900),
            ],
            "win-a",
            Some((10, 10)),
            None,
            true,
            true,
            true,
            false,
            Some(11),
            Some(WorldCommand::Focus {
                window: crate::directional::WindowSubject::Window(WindowId("win-a".to_owned())),
            }),
        ),
    );
    let request = reply
        .focus_request
        .as_ref()
        .expect("explicit focus request");
    assert_eq!(
        request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-a"
    );
    assert_eq!(request.id, format!("focus-{}", reply.state_revision));
    assert_eq!(request.issued_revision, reply.state_revision);
    assert_eq!(
        request.cause,
        crate::world_report::FocusRequestCause::ExplicitCommand
    );
    assert_eq!(request.cmd_seq, Some(11));
    assert_eq!(reply.warp_request, None);
}

#[test]
fn focus_follows_withholds_over_different_focused_floating_or_sticky() {
    // Qualifying hover over tiled win-b never steals while native
    // foreground names a different floating (then sticky) window. The
    // veto lifts to a tiled foreground with the pointer unmoved: no
    // queued hover reissues.
    let mut engine = WorldEngine::new_test_bound_with_initial_settings(
        "gen-1",
        "adapter-1",
        crate::connection::HostCapabilities {
            native_sticky: true,
            maximize: true,
            ..Default::default()
        },
        vec![(
            "focusFollowsCursor".to_owned(),
            crate::connection::RawSettingValue::Bool(true),
        )],
    )
    .expect("valid generation");
    let windows = || {
        vec![
            fact("win-a", "out-a", 0),
            WindowFact {
                transient: Some(true),
                ..fact("win-f", "out-a", 300)
            },
            WindowFact {
                sticky: Some(true),
                ..fact("win-s", "out-a", 400)
            },
            fact("win-b", "out-a", 100),
        ]
    };
    accepted(
        &mut engine,
        &report(
            1,
            1,
            windows(),
            "win-a",
            Some((10, 10)),
            None,
            true,
            false,
            true,
            false,
        ),
    );
    // User focuses the float; the pointer moves onto tiled win-b.
    let second = accepted(
        &mut engine,
        &report(
            2,
            2,
            windows(),
            "win-f",
            Some((110, 10)),
            Some("win-b"),
            true,
            false,
            true,
            false,
        ),
    );
    assert!(
        second.focus_request.is_none(),
        "hover never steals over a different focused floating window: {second:?}"
    );
    // The pointer moves (still over win-b) while a sticky window holds
    // the foreground: movement alone never defeats the guard.
    let third = accepted(
        &mut engine,
        &report(
            3,
            3,
            windows(),
            "win-s",
            Some((120, 10)),
            Some("win-b"),
            true,
            false,
            true,
            false,
        ),
    );
    assert!(
        third.focus_request.is_none(),
        "hover never steals over a different focused sticky window: {third:?}"
    );
    // Tiled foreground returns with the pointer unmoved: the withheld
    // hover does not reissue from memory.
    let fourth = accepted(
        &mut engine,
        &report(
            4,
            4,
            windows(),
            "win-a",
            Some((120, 10)),
            Some("win-b"),
            true,
            false,
            true,
            false,
        ),
    );
    assert!(
        fourth.focus_request.is_none(),
        "withheld hover never reissues once the foreground clears: {fourth:?}"
    );
}

#[test]
fn retained_hover_retires_when_foreground_turns_floating() {
    // Retained revalidation for hover: a live hover request retires at
    // publication once the same foreground identity turns floating.
    // Restoring the tile reissues nothing for a static pointer.
    let mut engine = WorldEngine::new_test_bound_with_initial_settings(
        "gen-1",
        "adapter-1",
        crate::connection::HostCapabilities {
            native_sticky: true,
            maximize: true,
            ..Default::default()
        },
        vec![(
            "focusFollowsCursor".to_owned(),
            crate::connection::RawSettingValue::Bool(true),
        )],
    )
    .expect("valid generation");
    let windows = || {
        vec![
            fact("win-a", "out-a", 0),
            WindowFact {
                transient: Some(true),
                ..fact("win-f", "out-a", 300)
            },
            fact("win-b", "out-a", 100),
        ]
    };
    accepted(
        &mut engine,
        &report(
            1,
            1,
            windows(),
            "win-a",
            Some((10, 10)),
            None,
            true,
            false,
            true,
            false,
        ),
    );
    let second = accepted(
        &mut engine,
        &report(
            2,
            2,
            windows(),
            "win-a",
            Some((110, 10)),
            Some("win-b"),
            true,
            false,
            true,
            false,
        ),
    );
    let issued = second.focus_request.as_ref().expect("hover issued");
    assert_eq!(
        issued
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-b"
    );
    assert_eq!(
        issued.cause,
        crate::world_report::FocusRequestCause::FocusFollowsCursor
    );
    let float_windows = || {
        vec![
            WindowFact {
                transient: Some(true),
                ..fact("win-a", "out-a", 0)
            },
            WindowFact {
                transient: Some(true),
                ..fact("win-f", "out-a", 300)
            },
            fact("win-b", "out-a", 100),
        ]
    };
    let third = accepted(
        &mut engine,
        &report(
            3,
            3,
            float_windows(),
            "win-a",
            Some((110, 10)),
            Some("win-b"),
            true,
            false,
            true,
            false,
        ),
    );
    assert!(
        third.focus_request.is_none(),
        "retained hover retires when its foreground turns floating: {third:?}"
    );
    let fourth = accepted(
        &mut engine,
        &report(
            4,
            4,
            windows(),
            "win-a",
            Some((110, 10)),
            Some("win-b"),
            true,
            false,
            true,
            false,
        ),
    );
    assert!(
        fourth.focus_request.is_none(),
        "retired hover never reissues for a static pointer: {fourth:?}"
    );
}

#[test]
fn warp_retains_across_observation_only_reply() {
    let mut engine = cross_rig_with_warp(true);
    let minted = accepted(
        &mut engine,
        &cross_warp_report(2, (10, 10), Some(0), None, Some(("win-b", 11))),
    );
    let first = minted
        .warp_request
        .clone()
        .expect("cross-output warp mints");
    assert_eq!(first.id, "warp-0");
    assert_eq!(first.target.0, "win-b");
    assert_eq!(first.pointer_baseline, Some(0));
    // Observation-only reply: no focus effects, same report facts.
    let retained = accepted(
        &mut engine,
        &cross_warp_report(3, (10, 10), Some(0), None, None),
    );
    assert_eq!(
        retained.warp_request.as_ref(),
        Some(&first),
        "observation-only reply re-emits the identical request"
    );
}

#[test]
fn warp_same_target_decision_keeps_identity() {
    let mut engine = cross_rig_with_warp(true);
    let first = accepted(
        &mut engine,
        &cross_warp_report(2, (10, 10), Some(0), None, Some(("win-b", 11))),
    )
    .warp_request
    .clone()
    .expect("cross-output warp mints");
    // A newer focus decision for the SAME lifetime keeps the request
    // even though the focus row itself is superseded.
    let same = accepted(
        &mut engine,
        &cross_warp_report(3, (10, 10), Some(0), None, Some(("win-b", 12))),
    );
    assert_eq!(
        same.warp_request.as_ref(),
        Some(&first),
        "same-target decision keeps id/revision/point"
    );
}

#[test]
fn warp_newer_other_target_decision_clears_and_remints() {
    let mut engine = cross_rig_with_warp(true);
    let first = accepted(
        &mut engine,
        &cross_warp_report(2, (10, 10), Some(0), None, Some(("win-b", 11))),
    )
    .warp_request
    .clone()
    .expect("cross-output warp mints");
    assert_eq!(first.id, "warp-0");
    // A focus decision for another lifetime (win-a, the cursor output)
    // cancels the pending warp; it cannot re-mint same-output.
    let cleared = accepted(
        &mut engine,
        &cross_warp_report(3, (10, 10), Some(0), None, Some(("win-a", 12))),
    );
    assert_eq!(cleared.warp_request, None);
    // The next cross-output decision mints a fresh id, never reusing.
    let reminted = accepted(
        &mut engine,
        &cross_warp_report(4, (10, 10), Some(0), None, Some(("win-b", 13))),
    );
    let second = reminted.warp_request.expect("re-minted warp");
    assert_ne!(second.id, first.id);
    assert_eq!(second.id, "warp-1");
    assert_eq!(second.target.0, "win-b");
}

#[test]
fn warp_foreground_override_supersession_clears_minted_warp() {
    let mut engine = cross_rig_with_warp(true);
    // Establish a third live same-output lifetime (win-c) before the
    // explicit cross-output focus, so the later foreground change carries
    // no admission candidate of its own.
    let windows = || {
        vec![
            fact("win-a", "out-a", 0),
            fact("win-b", "out-b", 800),
            fact("win-c", "out-a", 100),
        ]
    };
    let mut seed = report(
        2,
        2,
        windows(),
        "win-a",
        Some((10, 10)),
        None,
        false,
        false,
        true,
        false,
    );
    seed.pointer_activity = Some(1);
    accepted(&mut engine, &seed);
    // Explicit cross-output focus mints the warp; the native foreground
    // still echoes win-a, so the request is unresolved.
    let mut focus = command_report(
        3,
        3,
        windows(),
        "win-a",
        Some((10, 10)),
        None,
        false,
        true,
        true,
        false,
        Some(11),
        Some(WorldCommand::Focus {
            window: crate::directional::WindowSubject::Window(WindowId("win-b".to_owned())),
        }),
    );
    focus.pointer_activity = Some(1);
    let minted = accepted(&mut engine, &focus);
    let warp = minted
        .warp_request
        .clone()
        .expect("cross-output warp mints");
    assert_eq!(warp.target.0, "win-b");
    // Native foreground moves to win-c with no own focus effect: the
    // retained request is superseded, and the warp point must not survive
    // an unproven/refused retirement.
    let mut overridden = report(
        4,
        4,
        windows(),
        "win-c",
        Some((10, 10)),
        None,
        false,
        true,
        true,
        false,
    );
    overridden.pointer_activity = Some(1);
    let cleared = accepted(&mut engine, &overridden);
    assert_eq!(
        cleared.warp_request, None,
        "foreground override clears the minted warp"
    );
}

#[test]
fn warp_pointer_activity_equal_keeps_newer_and_unknown_clear() {
    let mut engine = cross_rig_with_warp(true);
    let first = accepted(
        &mut engine,
        &cross_warp_report(2, (10, 10), Some(5), None, Some(("win-b", 11))),
    )
    .warp_request
    .clone()
    .expect("cross-output warp mints");
    assert_eq!(first.pointer_baseline, Some(5));
    let equal = accepted(
        &mut engine,
        &cross_warp_report(3, (10, 10), Some(5), None, None),
    );
    assert_eq!(
        equal.warp_request.as_ref(),
        Some(&first),
        "equal baseline retains"
    );
    // Newer genuine pointer activity with no fresh focus decision cancels
    // before publication and mints nothing.
    let moved = accepted(
        &mut engine,
        &cross_warp_report(4, (10, 10), Some(6), None, None),
    );
    assert_eq!(
        moved.warp_request, None,
        "newer activity without a fresh decision publishes none"
    );
    // Newer activity plus a same-report fresh cross-output decision mints a
    // fresh request at the new baseline (Q2 clears, then the fresh winner
    // mints in the same report).
    let fresh = accepted(
        &mut engine,
        &cross_warp_report(5, (10, 10), Some(6), None, Some(("win-b", 12))),
    )
    .warp_request
    .clone()
    .expect("fresh same-report decision mints after motion");
    assert_eq!(fresh.id, "warp-1");
    assert_ne!(fresh.id, first.id);
    assert_eq!(fresh.pointer_baseline, Some(6));
    // A same-generation report keeps the fresh request, then unknown
    // activity clears it.
    let kept = accepted(
        &mut engine,
        &cross_warp_report(6, (10, 10), Some(6), None, None),
    );
    assert_eq!(
        kept.warp_request.as_ref(),
        Some(&fresh),
        "same baseline keeps"
    );
    let unknown = accepted(
        &mut engine,
        &cross_warp_report(7, (10, 10), None, None, None),
    );
    assert_eq!(unknown.warp_request, None, "unknown witness clears");
}

#[test]
fn warp_target_departure_and_incomplete_inventory_clear() {
    let mut engine = cross_rig_with_warp(true);
    assert!(
        accepted(
            &mut engine,
            &cross_warp_report(2, (10, 10), Some(0), None, Some(("win-b", 11))),
        )
        .warp_request
        .is_some()
    );
    // Incomplete inventory clears the retained request.
    let mut incomplete = cross_warp_report(3, (10, 10), Some(0), None, None);
    incomplete.inventory_complete = false;
    assert_eq!(accepted(&mut engine, &incomplete).warp_request, None);
    // A later complete cross-output decision mints again.
    assert!(
        accepted(
            &mut engine,
            &cross_warp_report(4, (10, 10), Some(0), None, Some(("win-b", 12))),
        )
        .warp_request
        .is_some()
    );
    // Target departure: the destination row is gone from the reply.
    let gone = report(
        5,
        5,
        vec![fact("win-a", "out-a", 0)],
        "win-a",
        Some((10, 10)),
        None,
        false,
        true,
        true,
        false,
    );
    assert_eq!(
        accepted(&mut engine, &gone).warp_request,
        None,
        "departed target clears"
    );
}

#[test]
fn warp_cursor_on_pending_output_clears_and_one_request_shape() {
    fn one_request(reply: &WorldReplyV4) -> Option<&crate::world_report::WarpRequest> {
        reply.warp_request.as_ref()
    }
    let mut engine = cross_rig_with_warp(true);
    let minted = accepted(
        &mut engine,
        &cross_warp_report(2, (10, 10), Some(0), None, Some(("win-b", 11))),
    );
    assert!(one_request(&minted).is_some(), "at most one request row");
    // The cursor now reads on the pending destination output: never
    // publish a same-output warp.
    let moved = accepted(
        &mut engine,
        &cross_warp_report(3, (900, 10), Some(0), None, None),
    );
    assert!(
        one_request(&moved).is_none(),
        "cursor on pending output clears"
    );
}

#[test]
fn warp_capability_false_publishes_none() {
    // The raw cursorWarp setting is on, but the host caps warp false: the
    // setting gate stays closed and no request ever publishes.
    let capabilities = crate::connection::HostCapabilities {
        warp: false,
        native_sticky: true,
        maximize: true,
        ..Default::default()
    };
    let mut engine = WorldEngine::new_test_bound_with_initial_settings(
        "gen-1",
        "adapter-1",
        capabilities,
        vec![(
            "cursorWarp".to_owned(),
            crate::connection::RawSettingValue::Bool(true),
        )],
    )
    .expect("valid generation");
    assert!(!engine.cursor_warp(), "capability off closes the lane");
    accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![fact("win-a", "out-a", 0), fact("win-b", "out-b", 800)],
            "win-a",
            Some((10, 10)),
            None,
            false,
            true,
            true,
            false,
        ),
    );
    let reply = accepted(
        &mut engine,
        &cross_warp_report(2, (10, 10), Some(0), None, Some(("win-b", 11))),
    );
    assert_eq!(reply.warp_request, None, "caps false publishes none");
}

#[test]
fn warp_spend_retires_exact_id_only() {
    let mut engine = cross_rig_with_warp(true);
    let first = accepted(
        &mut engine,
        &cross_warp_report(2, (10, 10), Some(0), None, Some(("win-b", 11))),
    )
    .warp_request
    .clone()
    .expect("cross-output warp mints");
    // A different spent id does nothing.
    let other = accepted(
        &mut engine,
        &cross_warp_report(3, (10, 10), Some(0), Some("warp-999"), None),
    );
    assert_eq!(
        other.warp_request.as_ref(),
        Some(&first),
        "a different spent id never retires"
    );
    // The exact id retires; the next reply carries none.
    let spent = accepted(
        &mut engine,
        &cross_warp_report(4, (10, 10), Some(0), Some(first.id.as_str()), None),
    );
    assert_eq!(spent.warp_request, None, "exact spend retires");
    let after = accepted(
        &mut engine,
        &cross_warp_report(5, (10, 10), Some(0), None, None),
    );
    assert_eq!(after.warp_request, None, "retired id never republishes");
}
