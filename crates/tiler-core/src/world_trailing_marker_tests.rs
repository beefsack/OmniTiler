//! Direct-state trailing-marker coverage: shared-union suppression,
//! occupied-tail suppression, bound/visible-tail marking, parity-final
//! marking, and the fail-closed gates, all over hand-built engine state
//! (mapping, staged homing/facts, views, native map) plus a minimal
//! report. No production or lifecycle paths run here.

use crate::directional::{OutputId, WindowId, WorkspaceId};
use crate::geometry::Rect;
use crate::session::DomainKey;
use crate::size_hints::WindowSizeHints;
use crate::workspace_scope::WorkspaceMode;
use crate::world_engine::WorldEngine;
use crate::world_report::{
    PresentationIngressV4, PresentationRowV4, ScreenReport, WORLD_CONTRACT_VERSION, WindowFact,
    WorldReportV4,
};

fn rect(x: i32, y: i32, w: i32, h: i32) -> Rect {
    Rect { x, y, w, h }
}

fn screen(output: &str, x: i32) -> ScreenReport {
    ScreenReport {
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

fn report(
    _mode: WorkspaceMode,
    screens: Vec<ScreenReport>,
    complete: bool,
    _equal_count: bool,
) -> WorldReportV4 {
    WorldReportV4 {
        contract_version: WORLD_CONTRACT_VERSION,
        adapter_incarnation: "adapter-1".to_owned(),
        core_generation: "gen-1".to_owned(),
        observation_seq: 1,
        request_seq: 1,
        request_id: "req-1".to_owned(),
        command_seq: None,
        command: None,
        screens,
        held_screens: Vec::new(),
        windows: Vec::new(),
        held_windows: Vec::new(),
        closed: vec![],
        native: vec![],
        held_native: Vec::new(),
        cursor: None,
        cursor_hit: None,
        focused_global: String::new(),
        foreground_known: false,
        action_foreground: None,
        action_cached: None,
        action_outputs: Vec::new(),
        primary_output: None,
        inventory_complete: complete,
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
        presentation: PresentationRowV4::Valid(PresentationIngressV4 {
            foreground: String::new(),
            foreground_minimized: Some(false),
            foreground_maximized: Some(false),
            foreground_fullscreen: Some(false),
            foreground_host_hidden: Some(false),
            foreground_hidden_workspace: Some(false),
            foreground_frame: None,
            chord_held: false,
            move_window: String::new(),
            pager_order: Vec::new(),
            pager_frames: Vec::new(),
            witness: None,
            foreground_out: None,
        }),

        intent_records: Vec::new(),
        renderer_input: None,
        pointer_activity: None,
        warp_spent: None,
    }
}

fn engine_with(rings: &[(&str, Vec<&str>)], host_owned: bool) -> WorldEngine {
    engine_with_mode(rings, WorkspaceMode::PerOutputLocal, false, host_owned)
}

fn engine_with_mode(
    rings: &[(&str, Vec<&str>)],
    mode: WorkspaceMode,
    equal_count: bool,
    host_owned: bool,
) -> WorldEngine {
    let capabilities = crate::connection::HostCapabilities {
        host_owned,
        equal_count,
        ..Default::default()
    };
    let mode_token = match mode {
        WorkspaceMode::PerOutputLocal => "per-output-local",
        WorkspaceMode::GlobalUnique => "global-unique",
        WorkspaceMode::Shared => "shared",
    };
    let mut engine = WorldEngine::new_test_bound_with_initial_settings(
        "gen-1",
        "adapter-1",
        capabilities,
        vec![(
            "mode".to_owned(),
            crate::connection::RawSettingValue::String(mode_token.to_owned()),
        )],
    )
    .expect("generation");
    for (output, ids) in rings {
        engine.world.workspace.mapping.insert(
            (*output).to_owned(),
            ids.iter().map(|id| (*id).to_owned()).collect(),
        );
    }
    engine
}

fn home(engine: &mut WorldEngine, window: &str, output: &str, workspace: &str) {
    let window_id = WindowId(window.to_owned());
    engine
        .world
        .staged
        .facts
        .insert(window_id.clone(), fact(window, output, 0));
    engine.world.staged.homing.insert(
        window_id,
        DomainKey {
            output: OutputId(output.to_owned()),
            workspace: WorkspaceId(workspace.to_owned()),
        },
    );
}

fn stage_report_gates(engine: &mut WorldEngine, report: &WorldReportV4) {
    // The marker reads inventory/screen gates from the staged observation:
    // mirror the hand-built report lanes into staged capture.
    std::sync::Arc::make_mut(&mut engine.world.staged.observation).inventory_complete =
        report.inventory_complete;
    engine.world.staged.screens = report.screens.clone();
}

fn plan_marks(engine: &mut WorldEngine, output: &str) -> Vec<(String, bool)> {
    engine
        .tx(|tx| tx.plan_workspaces(&[]))
        .into_iter()
        .filter(|row| row.output.0 == output)
        .map(|row| (row.id.clone(), row.trailing))
        .collect()
}

fn pager_marks(engine: &WorldEngine, output: &str) -> Vec<(String, bool)> {
    engine
        .tx_ro(|tx| tx.presentation_for_publish_v4())
        .pager
        .iter()
        .find(|screen| screen.output == output)
        .map(|screen| {
            screen
                .workspaces
                .iter()
                .map(|workspace| (workspace.id.clone(), workspace.trailing))
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn shared_union_occupied_elsewhere_suppresses_both_outputs() {
    let mut engine = engine_with_mode(
        &[("out-a", vec!["w1", "w2"]), ("out-b", vec!["w1", "w2"])],
        WorkspaceMode::Shared,
        false,
        false,
    );
    home(&mut engine, "win", "out-b", "w2");
    let report = report(
        WorkspaceMode::Shared,
        vec![screen("out-a", 0), screen("out-b", 800)],
        true,
        false,
    );
    stage_report_gates(&mut engine, &report);
    assert_eq!(engine.tx_ro(|tx| tx.trailing_marked_id("out-a")), None);
    assert_eq!(engine.tx_ro(|tx| tx.trailing_marked_id("out-b")), None);
    assert!(
        plan_marks(&mut engine, "out-a")
            .iter()
            .all(|(_, marked)| !marked)
    );
    assert!(
        plan_marks(&mut engine, "out-b")
            .iter()
            .all(|(_, marked)| !marked)
    );
    assert!(
        pager_marks(&engine, "out-a")
            .iter()
            .all(|(_, marked)| !marked)
    );
    assert!(
        pager_marks(&engine, "out-b")
            .iter()
            .all(|(_, marked)| !marked)
    );
}

#[test]
fn occupied_tail_marks_nothing() {
    let mut engine = engine_with(&[("o", vec!["w1", "w2"])], false);
    home(&mut engine, "win", "o", "w2");
    let report = report(
        WorkspaceMode::PerOutputLocal,
        vec![screen("o", 0)],
        true,
        false,
    );
    stage_report_gates(&mut engine, &report);
    assert_eq!(engine.tx_ro(|tx| tx.trailing_marked_id("o")), None);
    assert!(
        plan_marks(&mut engine, "o")
            .iter()
            .all(|(_, marked)| !marked)
    );
    assert!(pager_marks(&engine, "o").iter().all(|(_, marked)| !marked));
}

#[test]
fn bound_visible_tail_still_marks() {
    let mut engine = engine_with(&[("o", vec!["w1", "w2"])], true);
    engine
        .world
        .workspace
        .views
        .insert("o".to_owned(), "w2".to_owned());
    engine
        .world
        .settlement
        .native_map
        .insert(("o".to_owned(), "n1".to_owned()), "w2".to_owned());
    let report = report(
        WorkspaceMode::PerOutputLocal,
        vec![screen("o", 0)],
        true,
        false,
    );
    stage_report_gates(&mut engine, &report);
    assert_eq!(
        engine.tx_ro(|tx| tx.trailing_marked_id("o")),
        Some("w2".to_owned())
    );
    let bound = engine
        .tx(|tx| tx.plan_workspaces(&[]))
        .into_iter()
        .find(|row| row.output.0 == "o" && row.id == "w2")
        .expect("bound tail row");
    assert_eq!(bound.native_binding.as_deref(), Some("n1"));
    assert_eq!(
        plan_marks(&mut engine, "o"),
        vec![("w1".to_owned(), false), ("w2".to_owned(), true)]
    );
    assert_eq!(
        pager_marks(&engine, "o"),
        vec![("w1".to_owned(), false), ("w2".to_owned(), true)]
    );
}

#[test]
fn publication_final_only_over_unequal_rings() {
    let mut engine = engine_with(
        &[("a", vec!["w1", "w2", "w3"]), ("b", vec!["w1", "w2"])],
        false,
    );
    let report = report(
        WorkspaceMode::PerOutputLocal,
        vec![screen("a", 0), screen("b", 800)],
        true,
        true,
    );
    stage_report_gates(&mut engine, &report);
    assert_eq!(
        engine.tx_ro(|tx| tx.trailing_marked_id("a")),
        Some("w3".to_owned())
    );
    assert_eq!(
        engine.tx_ro(|tx| tx.trailing_marked_id("b")),
        Some("w2".to_owned())
    );
    assert_eq!(
        plan_marks(&mut engine, "a"),
        vec![
            ("w1".to_owned(), false),
            ("w2".to_owned(), false),
            ("w3".to_owned(), true)
        ]
    );
    assert_eq!(
        plan_marks(&mut engine, "b"),
        vec![("w1".to_owned(), false), ("w2".to_owned(), true)]
    );
    assert_eq!(
        pager_marks(&engine, "a"),
        vec![
            ("w1".to_owned(), false),
            ("w2".to_owned(), false),
            ("w3".to_owned(), true)
        ]
    );
    assert_eq!(
        pager_marks(&engine, "b"),
        vec![("w1".to_owned(), false), ("w2".to_owned(), true)]
    );
}

#[test]
fn empty_tail_marks_the_final_spare_in_both_streams() {
    let mut engine = engine_with(&[("o", vec!["w1", "w2"])], false);
    let report = report(
        WorkspaceMode::PerOutputLocal,
        vec![screen("o", 0)],
        true,
        false,
    );
    stage_report_gates(&mut engine, &report);
    assert_eq!(
        engine.tx_ro(|tx| tx.trailing_marked_id("o")),
        Some("w2".to_owned())
    );
    assert_eq!(
        plan_marks(&mut engine, "o"),
        vec![("w1".to_owned(), false), ("w2".to_owned(), true)]
    );
    assert_eq!(
        pager_marks(&engine, "o"),
        vec![("w1".to_owned(), false), ("w2".to_owned(), true)]
    );
}

#[test]
fn incomplete_inventory_fails_closed_at_the_helper() {
    let mut engine = engine_with(&[("o", vec!["w1", "w2"])], false);
    let report = report(
        WorkspaceMode::PerOutputLocal,
        vec![screen("o", 0)],
        false,
        false,
    );
    stage_report_gates(&mut engine, &report);
    assert_eq!(engine.tx_ro(|tx| tx.trailing_marked_id("o")), None);
    assert!(
        plan_marks(&mut engine, "o")
            .iter()
            .all(|(_, marked)| !marked)
    );
    assert!(pager_marks(&engine, "o").iter().all(|(_, marked)| !marked));
}
