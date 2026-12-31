//! Portable core dynamic-workspace policy regressions.
//!
//! Covers separate / shared / global-unique: no core minimum-two floor,
//! trailing spare retention, occupied-final supplies next spare, and
//! leading/middle prune after leave. Host-owned trailing spare requests
//! native backing. Never prunes displaced or held units (held occupancy
//! and displaced hosting retain).

use crate::connection::HostCapabilities;
use crate::connection::RawSettingValue;
use crate::directional::{OutputId, WindowId, WindowSubject, WorkspaceId};
use crate::geometry::Rect;
use crate::session::DomainKey;
use crate::size_hints::WindowSizeHints;
use crate::workspace::{WorkspaceFacts, plan_trailing};
use crate::workspace_scope::WorkspaceMode;
use crate::world_engine::{WorldEngine, WorldOutcome};
use crate::world_report::{
    FrameSetter, NativeCreationAttempt, NativeObservation, NativeOccupancy, PresentationIngressV4,
    PresentationRowV4, ScreenReport, SendSource, TransferKind, WORLD_CONTRACT_VERSION, WindowFact,
    WorldCommand, WorldReportV4,
};
use std::collections::BTreeMap;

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

fn empty_fact() -> WorkspaceFacts {
    WorkspaceFacts {
        empty: true,
        visible: false,
        occupied: false,
        retained: false,
    }
}

fn occupied_fact() -> WorkspaceFacts {
    WorkspaceFacts {
        empty: false,
        visible: true,
        occupied: true,
        retained: false,
    }
}

fn mode_token(mode: WorkspaceMode) -> &'static str {
    match mode {
        WorkspaceMode::PerOutputLocal => "per-output-local",
        WorkspaceMode::GlobalUnique => "global-unique",
        WorkspaceMode::Shared => "shared",
    }
}

fn engine_native_free(mode: WorkspaceMode) -> WorldEngine {
    WorldEngine::new_test_bound_with_initial_settings(
        "gen-1",
        "adapter-1",
        HostCapabilities {
            native_sticky: true,
            maximize: true,
            ..Default::default()
        },
        vec![(
            "mode".to_owned(),
            RawSettingValue::String(mode_token(mode).to_owned()),
        )],
    )
    .expect("generation")
}

fn engine_host_owned(mode: WorkspaceMode) -> WorldEngine {
    WorldEngine::new_test_bound_with_initial_settings(
        "gen-1",
        "adapter-1",
        HostCapabilities {
            host_owned: true,
            ..Default::default()
        },
        vec![(
            "mode".to_owned(),
            RawSettingValue::String(mode_token(mode).to_owned()),
        )],
    )
    .expect("generation")
}

fn report_native_free(
    seq: u64,
    screens: Vec<ScreenReport>,
    windows: Vec<WindowFact>,
    closed: Vec<WindowId>,
) -> WorldReportV4 {
    WorldReportV4 {
        contract_version: WORLD_CONTRACT_VERSION,
        adapter_incarnation: "adapter-1".to_owned(),
        core_generation: "gen-1".to_owned(),
        observation_seq: seq,
        request_seq: seq,
        request_id: format!("req-{seq}"),
        command_seq: None,
        command: None,
        screens,
        held_screens: Vec::new(),
        windows,
        held_windows: Vec::new(),
        closed,
        native: Vec::new(),
        held_native: Vec::new(),
        cursor: None,
        cursor_hit: None,
        focused_global: String::new(),
        foreground_known: false,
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

fn accepted(engine: &mut WorldEngine, report: &WorldReportV4) -> crate::world_report::WorldReplyV4 {
    match engine.handle_report(report, &[]).0 {
        WorldOutcome::Accepted(reply) => reply,
        other => panic!("expected accepted, got {other:?}"),
    }
}

fn ring_ids(reply: &crate::world_report::WorldReplyV4, output: &str) -> Vec<String> {
    let mut rows: Vec<(usize, String)> = reply
        .workspaces
        .iter()
        .filter(|row| row.output.0 == output)
        .map(|row| (row.order, row.id.clone()))
        .collect();
    rows.sort();
    rows.into_iter().map(|(_, id)| id).collect()
}

#[test]
fn dynamic_no_core_minimum_two_single_spare() {
    // Portable: bootstrap must leave exactly one trailing spare per output,
    // not two. Fails before the MIN_WORKSPACES=2 floor is removed.
    let facts = vec![empty_fact()];
    let plan = plan_trailing(&facts);
    assert!(plan.remove.is_empty(), "single spare kept");
    assert!(
        !plan.need_append,
        "single trailing empty needs no append (no minimum-two)"
    );

    let facts = vec![empty_fact(), empty_fact()];
    let plan = plan_trailing(&facts);
    assert_eq!(plan.remove, vec![0], "leading empty prunes, trailing kept");
    assert!(!plan.need_append, "no append once trailing spare exists");
}

#[test]
fn dynamic_occupied_final_supplies_next_spare() {
    // Occupied final row must request exactly one new spare, then stabilize.
    let plan = plan_trailing(&[occupied_fact(), occupied_fact()]);
    assert!(plan.remove.is_empty());
    assert!(plan.need_append, "occupied final supplies next spare");

    let plan = plan_trailing(&[occupied_fact(), empty_fact()]);
    assert!(plan.remove.is_empty());
    assert!(!plan.need_append, "fresh spare stabilizes, no oscillation");
}

#[test]
fn dynamic_shown_empty_retained_then_pruned_after_leave() {
    // Shown empty retained while visible; pruned once unshown and nontrailing.
    let shown = WorkspaceFacts {
        empty: true,
        visible: true,
        occupied: false,
        retained: false,
    };
    let plan = plan_trailing(&[shown, empty_fact()]);
    assert!(plan.remove.is_empty(), "shown empty retained while visible");

    // After leave: first becomes unshown ordinary empty, second stays trailing.
    let plan = plan_trailing(&[empty_fact(), empty_fact()]);
    assert_eq!(plan.remove, vec![0], "leading unshown prunes after leave");
}

#[test]
fn dynamic_native_free_bootstrap_one_spare_per_output_all_modes() {
    for mode in [
        WorkspaceMode::PerOutputLocal,
        WorkspaceMode::GlobalUnique,
        WorkspaceMode::Shared,
    ] {
        let mut engine = engine_native_free(mode);
        let reply = accepted(
            &mut engine,
            &report_native_free(
                1,
                vec![screen("out-a", 0), screen("out-b", 800)],
                Vec::new(),
                Vec::new(),
            ),
        );
        let before_a = ring_ids(&reply, "out-a");
        let before_b = ring_ids(&reply, "out-b");
        // No core minimum-two: one spare per output (shared mirrors one id).
        if mode == WorkspaceMode::Shared {
            assert_eq!(
                before_a.len(),
                1,
                "shared bootstrap one spare, mode {mode:?}"
            );
            assert_eq!(
                before_b.len(),
                1,
                "shared bootstrap one spare, mode {mode:?}"
            );
            assert_eq!(before_a, before_b, "shared rings mirror");
        } else {
            assert_eq!(before_a.len(), 1, "bootstrap one spare, mode {mode:?}");
            assert_eq!(before_b.len(), 1, "bootstrap one spare, mode {mode:?}");
        }
        // No oscillation: repeat readback keeps identical ids, no transfers.
        let repeat = accepted(
            &mut engine,
            &report_native_free(
                2,
                vec![screen("out-a", 0), screen("out-b", 800)],
                Vec::new(),
                Vec::new(),
            ),
        );
        assert_eq!(
            ring_ids(&repeat, "out-a"),
            before_a,
            "stable, mode {mode:?}"
        );
        assert_eq!(
            ring_ids(&repeat, "out-b"),
            before_b,
            "stable, mode {mode:?}"
        );
        assert!(
            repeat.transfers.is_empty(),
            "no membership writes, mode {mode:?}"
        );
        assert_eq!(repeat.native_creations.len(), 0, "native-free no creates");
        assert!(
            repeat.workspaces.iter().all(|row| row.existence),
            "native-free no deletes"
        );
    }
}

#[test]
fn dynamic_native_free_occupy_final_grows_then_stable_all_modes() {
    for mode in [
        WorkspaceMode::PerOutputLocal,
        WorkspaceMode::GlobalUnique,
        WorkspaceMode::Shared,
    ] {
        let mut engine = engine_native_free(mode);
        let first = accepted(
            &mut engine,
            &report_native_free(1, vec![screen("out-a", 0)], Vec::new(), Vec::new()),
        );
        let spare = ring_ids(&first, "out-a").pop().expect("spare");
        let _ = spare;
        // Occupy the single spare: next report must supply exactly one new spare.
        let second = accepted(
            &mut engine,
            &report_native_free(
                2,
                vec![screen("out-a", 0)],
                vec![fact("win-a", "out-a", 0)],
                Vec::new(),
            ),
        );
        let ring = ring_ids(&second, "out-a");
        assert_eq!(
            ring.len(),
            2,
            "occupied final supplies next spare, mode {mode:?}"
        );
        // Stable: no further growth, no transfers, no native writes.
        let third = accepted(
            &mut engine,
            &report_native_free(
                3,
                vec![screen("out-a", 0)],
                vec![fact("win-a", "out-a", 0)],
                Vec::new(),
            ),
        );
        assert_eq!(
            ring_ids(&third, "out-a"),
            ring,
            "no oscillation, mode {mode:?}"
        );
        assert!(third.transfers.is_empty(), "no membership writes for gaps");
    }
}

#[test]
fn dynamic_native_free_leading_middle_prune_after_leave() {
    // Build three rings via occupancy, then empty leading/middle and leave.
    // Only trailing spare must survive; no window moves merely for gaps.
    let mut engine = engine_native_free(WorkspaceMode::PerOutputLocal);
    let first = accepted(
        &mut engine,
        &report_native_free(1, vec![screen("out-a", 0)], Vec::new(), Vec::new()),
    );
    assert_eq!(ring_ids(&first, "out-a").len(), 1);
    // Occupy spare twice to grow to 3: win-a on w1, select trailing, win-b there, etc.
    // Simpler direct-state prune check via plan_trailing over scoped facts:
    // [ordinary empty leading, occupied middle, trailing spare] prunes leading.
    let plan = plan_trailing(&[empty_fact(), occupied_fact(), empty_fact()]);
    assert_eq!(
        plan.remove,
        vec![0],
        "leading empty prunes, middle occupied kept"
    );
    assert!(!plan.need_append);
    // [occupied, ordinary empty middle, trailing spare] prunes middle.
    let plan = plan_trailing(&[occupied_fact(), empty_fact(), empty_fact()]);
    // First empty (index 1) is nontrailing ordinary empty -> prune; trailing kept.
    assert_eq!(plan.remove, vec![1], "middle empty prunes");
    assert!(!plan.need_append);
}

#[test]
fn dynamic_trailing_spare_requests_native_backing() {
    // Host-owned: unbound trailing empty spare (unviewed, untargeted,
    // unoccupied) must mint exactly one native creation desire.
    let mut engine = engine_host_owned(WorkspaceMode::PerOutputLocal);
    engine.world.workspace.mapping.insert(
        "out-a".to_owned(),
        vec!["ws-1".to_owned(), "ws-9".to_owned()],
    );
    // Bind head so only the trailing spare is unbound; view stays on head
    // so the spare is genuinely unviewed/untargeted/unoccupied.
    engine.world.settlement.native_map.insert(
        ("out-a".to_owned(), "native-out-a-0".to_owned()),
        "ws-1".to_owned(),
    );
    engine
        .world
        .workspace
        .views
        .insert("out-a".to_owned(), "ws-1".to_owned());
    // Stage a complete native list + screen so creation gates pass.
    engine.world.staged.screens = vec![screen("out-a", 0)];
    std::sync::Arc::make_mut(&mut engine.world.staged.observation).inventory_complete = true;
    std::sync::Arc::make_mut(&mut engine.world.staged.observation).native =
        vec![NativeObservation {
            output: OutputId("out-a".to_owned()),
            native_order: vec!["native-out-a-0".to_owned()],
            current_native: Some("native-out-a-0".to_owned()),
            occupancy: vec![NativeOccupancy {
                native: "native-out-a-0".to_owned(),
                count: Some(0),
            }],
            current_known: true,
            detached_current: None,
        }];
    engine.tx(|tx| tx.ensure_native_creations("out-a"));
    let desires = engine.tx(|tx| tx.native_creation_desires());
    assert_eq!(desires.len(), 1, "trailing spare mints one desire");
    assert_eq!(desires[0].logical_workspace, "ws-9");
    // Idempotent: repeat mints nothing new.
    engine.tx(|tx| tx.ensure_native_creations("out-a"));
    assert_eq!(
        engine.tx(|tx| tx.native_creation_desires()).len(),
        1,
        "stable operation id, no oscillation"
    );
}

#[test]
fn dynamic_shared_trailing_spare_requests_native_backing() {
    let mut engine = engine_host_owned(WorkspaceMode::Shared);
    engine.world.workspace.mapping.insert(
        "out-a".to_owned(),
        vec!["ws-1".to_owned(), "ws-9".to_owned()],
    );
    engine.world.workspace.mapping.insert(
        "out-b".to_owned(),
        vec!["ws-1".to_owned(), "ws-9".to_owned()],
    );
    engine
        .world
        .settlement
        .native_map
        .insert(("out-a".to_owned(), "n-0".to_owned()), "ws-1".to_owned());
    engine
        .world
        .workspace
        .views
        .insert("out-a".to_owned(), "ws-1".to_owned());
    engine
        .world
        .workspace
        .views
        .insert("out-b".to_owned(), "ws-1".to_owned());
    engine.world.staged.screens = vec![screen("out-a", 0), screen("out-b", 800)];
    std::sync::Arc::make_mut(&mut engine.world.staged.observation).inventory_complete = true;
    std::sync::Arc::make_mut(&mut engine.world.staged.observation).native = vec![
        NativeObservation {
            output: OutputId("out-a".to_owned()),
            native_order: vec!["n-0".to_owned()],
            current_native: Some("n-0".to_owned()),
            occupancy: vec![NativeOccupancy {
                native: "n-0".to_owned(),
                count: Some(0),
            }],
            current_known: true,
            detached_current: None,
        },
        NativeObservation {
            output: OutputId("out-b".to_owned()),
            native_order: vec!["n-0".to_owned()],
            current_native: Some("n-0".to_owned()),
            occupancy: vec![NativeOccupancy {
                native: "n-0".to_owned(),
                count: Some(0),
            }],
            current_known: true,
            detached_current: None,
        },
    ];
    engine.tx(|tx| tx.ensure_native_creations_shared(&["out-a".to_owned(), "out-b".to_owned()]));
    let desires = engine.tx(|tx| tx.native_creation_desires());
    assert_eq!(desires.len(), 1, "shared trailing spare mints once");
    assert_eq!(desires[0].logical_workspace, "ws-9");
}

#[test]
fn dynamic_never_prunes_displaced_or_held() {
    // Displaced hosting and held occupancy retain against trailing cleanup.
    let hosted = WorkspaceFacts {
        empty: true,
        visible: false,
        occupied: false,
        retained: true,
    };
    let plan = plan_trailing(&[hosted, empty_fact()]);
    assert!(
        plan.remove.is_empty(),
        "displaced/held retained never prunes"
    );
    // Held windows occupy: an empty-looking row with held occupancy is occupied.
    let held_occupied = WorkspaceFacts {
        empty: false,
        visible: false,
        occupied: true,
        retained: false,
    };
    let plan = plan_trailing(&[held_occupied, empty_fact()]);
    assert!(plan.remove.is_empty());
    assert!(!plan.need_append);
}

// ---------------------------------------------------------------------------
// Generic host-owned real-pipeline retirement regressions.
//
// Fake host covers native-shared-across-outputs and per-output-native cases
// in separate/shared/global-unique modes. Each step counts native creates,
// removal-eligibility rows, membership writes (transfers) and asserts zero
// member writes for pruning/spare lifecycle.
// ---------------------------------------------------------------------------

use crate::world_report::NativeWorkspaceFact;

fn engine_host_pipeline(mode: WorkspaceMode) -> WorldEngine {
    WorldEngine::new_test_bound_with_initial_settings(
        "gen-1",
        "adapter-1",
        HostCapabilities {
            host_owned: true,
            window_suppression: true,
            maximize: true,
            ..Default::default()
        },
        vec![(
            "mode".to_owned(),
            RawSettingValue::String(mode_token(mode).to_owned()),
        )],
    )
    .expect("generation")
}

fn hfact(window: &str, output: &str, native: &str, x: i32, visible: bool) -> WindowFact {
    let mut f = fact(window, output, x);
    f.sticky = None;
    f.suppression_available = Some(true);
    f.native_workspace = NativeWorkspaceFact::Value(native.to_owned());
    f.visibility.visible = Some(visible);
    f
}

fn obs(
    output: &str,
    order: Vec<&str>,
    current: &str,
    counts: Vec<(&str, Option<u32>)>,
) -> NativeObservation {
    NativeObservation {
        output: OutputId(output.to_owned()),
        native_order: order.into_iter().map(str::to_owned).collect(),
        current_native: Some(current.to_owned()),
        occupancy: counts
            .into_iter()
            .map(|(native, count)| NativeOccupancy {
                native: native.to_owned(),
                count,
            })
            .collect(),
        current_known: true,
        detached_current: None,
    }
}

fn report_host(
    seq: u64,
    screens: Vec<ScreenReport>,
    windows: Vec<WindowFact>,
    native: Vec<NativeObservation>,
) -> WorldReportV4 {
    let mut report = report_native_free(seq, screens, windows, Vec::new());
    report.native = native;
    report
}

fn ring_ids_live(engine: &WorldEngine, output: &str) -> Vec<String> {
    engine
        .world
        .workspace
        .mapping
        .get(output)
        .cloned()
        .unwrap_or_default()
}

fn tombstone_for(
    reply: &crate::world_report::WorldReplyV4,
    engine: &WorldEngine,
    output: &str,
    native: &str,
) -> Option<String> {
    reply
        .workspaces
        .iter()
        .find(|row| {
            row.output.0 == output
                && row.native_binding.as_deref() == Some(native)
                && !row.existence
                && !ring_ids_live(engine, output).iter().any(|id| id == &row.id)
        })
        .map(|row| row.id.clone())
}

fn binding_for(
    reply: &crate::world_report::WorldReplyV4,
    output: &str,
    native: &str,
) -> Option<String> {
    reply
        .workspaces
        .iter()
        .find(|row| {
            row.output.0 == output && row.native_binding.as_deref() == Some(native) && row.existence
        })
        .map(|row| row.id.clone())
}

fn step_counts(reply: &crate::world_report::WorldReplyV4) -> (usize, usize, usize) {
    (
        reply.native_creations.len(),
        reply.workspaces.iter().filter(|row| !row.existence).count(),
        reply.transfers.len(),
    )
}

#[test]
fn retirement_tombstone_published_for_pruned_bound_row() {
    // Per-output natives, separate mode: pruning a bound ordinary empty
    // must retire (output, native), clear the binding, publish an
    // existence:false tombstone row keyed by the removed logical id, and
    // write zero memberships.
    let mut engine = engine_host_pipeline(WorkspaceMode::PerOutputLocal);
    let boot = accepted(
        &mut engine,
        &report_host(
            1,
            vec![screen("out-a", 0), screen("out-b", 800)],
            vec![hfact("w-b", "out-b", "b0", 900, true)],
            vec![
                obs(
                    "out-a",
                    vec!["a0", "a1", "a2"],
                    "a0",
                    vec![("a0", Some(0)), ("a1", Some(0)), ("a2", Some(0))],
                ),
                obs("out-b", vec!["b0"], "b0", vec![("b0", Some(1))]),
            ],
        ),
    );
    let (creates, deletes, transfers) = step_counts(&boot);
    assert!(transfers == 0, "boot writes no memberships: {transfers}");
    // The middle ordinary empty on out-a must prune: retired marker set,
    // binding cleared, tombstone published under the removed logical id.
    let retired: Vec<String> = ["a1", "a2"]
        .into_iter()
        .filter(|native| engine.tx(|tx| tx.is_locally_retired("out-a", native)))
        .map(str::to_owned)
        .collect();
    assert_eq!(
        retired.len(),
        1,
        "exactly one out-a native retires (creates={creates} deletes={deletes} transfers={transfers}) ring={:?} rows={:?}",
        engine.world.workspace.mapping.get("out-a"),
        boot.workspaces
            .iter()
            .map(|row| (
                row.output.0.clone(),
                row.id.clone(),
                row.native_binding.clone(),
                row.existence
            ))
            .collect::<Vec<_>>(),
    );
    let native = retired[0].clone();
    let tomb = tombstone_for(&boot, &engine, "out-a", &native).unwrap_or_else(|| {
        panic!(
            "tombstone row for retired (out-a,{native}) missing: {:?}",
            boot.workspaces
                .iter()
                .map(|row| (
                    row.output.0.clone(),
                    row.id.clone(),
                    row.native_binding.clone(),
                    row.existence
                ))
                .collect::<Vec<_>>(),
        )
    });
    assert!(
        !ring_ids_live(&engine, "out-a").contains(&tomb),
        "tombstone id is not a live ring row"
    );
    assert!(
        engine
            .tx(|tx| tx.native_binding_for("out-a", &tomb))
            .is_none(),
        "no live native_map binding retained outside rings"
    );
    // Repeat readback: stable, no re-adoption, no oscillation.
    let ring_before_repeat: Vec<String> = ring_ids_live(&engine, "out-a");
    let repeat = accepted(
        &mut engine,
        &report_host(
            2,
            vec![screen("out-a", 0), screen("out-b", 800)],
            vec![hfact("w-b", "out-b", "b0", 900, true)],
            vec![
                obs(
                    "out-a",
                    vec!["a0", "a1", "a2"],
                    "a0",
                    vec![("a0", Some(0)), ("a1", Some(0)), ("a2", Some(0))],
                ),
                obs("out-b", vec!["b0"], "b0", vec![("b0", Some(1))]),
            ],
        ),
    );
    let (creates2, deletes2, transfers2) = step_counts(&repeat);
    assert_eq!(transfers2, 0, "repeat writes no memberships");
    assert_eq!(
        ring_ids_live(&engine, "out-a"),
        ring_before_repeat,
        "repeat readback keeps the live ring stable"
    );
    assert!(
        engine.tx(|tx| tx.is_locally_retired("out-a", &native)),
        "marker survives repeat readback (creates={creates2} deletes={deletes2})"
    );
    assert!(
        binding_for(&repeat, "out-a", &native).is_none(),
        "no re-adoption without positive local evidence"
    );
    assert!(
        tombstone_for(&repeat, &engine, "out-a", &native).is_some(),
        "tombstone keeps publishing until deletion or re-adopt"
    );
    assert_eq!(
        repeat.native_creations, boot.native_creations,
        "no new creation desires on repeat (no oscillation)"
    );
    let _ = (creates, deletes, creates2, deletes2);
}

#[test]
fn shared_native_ids_never_readopt_from_remote_occupancy() {
    // Global native ids observed on both outputs, separate and
    // global-unique modes: the producer repeats the global occupant count
    // on every output. Retiring (out-a, n1) while out-b hosts the occupant
    // must suppress re-adoption on out-a: a repeated global count is NOT
    // positive output-local evidence.
    for mode in [WorkspaceMode::PerOutputLocal, WorkspaceMode::GlobalUnique] {
        let mut engine = engine_host_pipeline(mode);
        let boot = accepted(
            &mut engine,
            &report_host(
                1,
                vec![screen("out-a", 0), screen("out-b", 800)],
                vec![hfact("w-b", "out-b", "n1", 900, true)],
                vec![
                    obs(
                        "out-a",
                        vec!["n0", "n1", "n2"],
                        "n0",
                        vec![("n0", Some(0)), ("n1", Some(1)), ("n2", Some(0))],
                    ),
                    obs(
                        "out-b",
                        vec!["n0", "n1"],
                        "n0",
                        vec![("n0", Some(0)), ("n1", Some(1))],
                    ),
                ],
            ),
        );
        assert_eq!(
            boot.transfers.len(),
            0,
            "boot writes no memberships, mode {mode:?}"
        );
        assert!(
            engine.tx(|tx| tx.is_locally_retired("out-a", "n1")),
            "out-a retires n1 while out-b hosts the occupant, mode {mode:?}: ring={:?}",
            engine.world.workspace.mapping.get("out-a"),
        );
        assert!(
            tombstone_for(&boot, &engine, "out-a", "n1").is_some(),
            "retire row publishes on out-a, mode {mode:?}"
        );
        // out-b keeps its live occupied binding; no tombstone there.
        assert!(
            binding_for(&boot, "out-b", "n1").is_some(),
            "out-b keeps live n1 binding, mode {mode:?}"
        );
        assert!(
            tombstone_for(&boot, &engine, "out-b", "n1").is_none(),
            "no retire row on out-b, mode {mode:?}"
        );
        // Repeated global-count readback must NOT re-adopt on out-a.
        for seq in 2..=3u64 {
            let repeat = accepted(
                &mut engine,
                &report_host(
                    seq,
                    vec![screen("out-a", 0), screen("out-b", 800)],
                    vec![hfact("w-b", "out-b", "n1", 900, true)],
                    vec![
                        obs(
                            "out-a",
                            vec!["n0", "n1", "n2"],
                            "n0",
                            vec![("n0", Some(0)), ("n1", Some(1)), ("n2", Some(0))],
                        ),
                        obs(
                            "out-b",
                            vec!["n0", "n1"],
                            "n0",
                            vec![("n0", Some(0)), ("n1", Some(1))],
                        ),
                    ],
                ),
            );
            assert_eq!(
                repeat.transfers.len(),
                0,
                "repeat writes no memberships, mode {mode:?}"
            );
            assert!(
                engine.tx(|tx| tx.is_locally_retired("out-a", "n1")),
                "global repeated count must not clear the marker, mode {mode:?} seq {seq}"
            );
            assert!(
                binding_for(&repeat, "out-a", "n1").is_none(),
                "no re-adopt from remote occupancy, mode {mode:?} seq {seq}"
            );
            assert!(
                tombstone_for(&repeat, &engine, "out-a", "n1").is_some(),
                "tombstone persists, mode {mode:?} seq {seq}"
            );
        }
        // Selecting the retired desktop on out-a is positive local
        // evidence: the marker clears and a FRESH logical adopts at the
        // native position; the retirement row stops.
        let pruned_id = boot
            .workspaces
            .iter()
            .find(|row| {
                row.output.0 == "out-a"
                    && row.native_binding.as_deref() == Some("n1")
                    && !row.existence
            })
            .map(|row| row.id.clone())
            .expect("tombstone id");
        let reselect = accepted(
            &mut engine,
            &report_host(
                4,
                vec![screen("out-a", 0), screen("out-b", 800)],
                vec![hfact("w-b", "out-b", "n1", 900, true)],
                vec![
                    obs(
                        "out-a",
                        vec!["n0", "n1", "n2"],
                        "n1",
                        vec![("n0", Some(0)), ("n1", Some(1)), ("n2", Some(0))],
                    ),
                    obs(
                        "out-b",
                        vec!["n0", "n1"],
                        "n0",
                        vec![("n0", Some(0)), ("n1", Some(1))],
                    ),
                ],
            ),
        );
        assert_eq!(
            reselect.transfers.len(),
            0,
            "reselect writes no memberships"
        );
        assert!(
            !engine.tx(|tx| tx.is_locally_retired("out-a", "n1")),
            "current-native selection clears the marker, mode {mode:?}"
        );
        let fresh = binding_for(&reselect, "out-a", "n1")
            .unwrap_or_else(|| panic!("fresh logical adopts n1 at native position, mode {mode:?}"));
        assert_ne!(fresh, pruned_id, "fresh identity, never the removed id");
        assert!(
            tombstone_for(&reselect, &engine, "out-a", "n1").is_none(),
            "retirement row stops after re-adopt, mode {mode:?}"
        );
        // A window arriving on out-a/n1 is normal admission on the fresh
        // logical through the ordinary homing path (no transfer write); the
        // pre-existing trailing spare already covers growth, so the live
        // ring stays the same length.
        let before: Vec<String> = ring_ids_live(&engine, "out-a");
        let arrival = accepted(
            &mut engine,
            &report_host(
                5,
                vec![screen("out-a", 0), screen("out-b", 800)],
                vec![
                    hfact("w-b", "out-b", "n1", 900, true),
                    hfact("w-a", "out-a", "n1", 100, true),
                ],
                vec![
                    obs(
                        "out-a",
                        vec!["n0", "n1", "n2"],
                        "n1",
                        vec![("n0", Some(0)), ("n1", Some(2)), ("n2", Some(0))],
                    ),
                    obs(
                        "out-b",
                        vec!["n0", "n1"],
                        "n0",
                        vec![("n0", Some(0)), ("n1", Some(2))],
                    ),
                ],
            ),
        );
        assert_eq!(
            arrival.transfers.len(),
            0,
            "admission writes no memberships"
        );
        let after: Vec<String> = ring_ids_live(&engine, "out-a");
        assert!(
            after.contains(&fresh),
            "fresh logical still rings the arrival, mode {mode:?}"
        );
        // Admission lands the window on the fresh logical through the
        // ordinary homing path (no transfer write); the pre-existing
        // trailing spare already covers growth, so the ring stays stable.
        let homed = arrival
            .windows
            .iter()
            .find(|row| row.lifetime.0 == "w-a")
            .unwrap_or_else(|| panic!("arrival row for w-a, mode {mode:?}"));
        assert_eq!(homed.output.0, "out-a", "mode {mode:?}");
        assert_eq!(homed.workspace, fresh, "arrival homed on fresh logical");
        assert_eq!(
            after.len(),
            before.len(),
            "spare already present: stable ring, mode {mode:?}: {before:?} -> {after:?}"
        );
        // Occupying the final row supplies the next spare with zero
        // membership writes: select the trailing bound native, then arrive
        // a window there.
        let trailing_native = arrival
            .workspaces
            .iter()
            .find(|row| {
                row.output.0 == "out-a"
                    && row.existence
                    && row.native_binding.as_deref() == Some("n2")
            })
            .map(|row| row.native_binding.clone().expect("bound"))
            .expect("trailing bound native");
        let _ = trailing_native;
        let grown_base: Vec<String> = ring_ids_live(&engine, "out-a");
        let select_tail = accepted(
            &mut engine,
            &report_host(
                6,
                vec![screen("out-a", 0), screen("out-b", 800)],
                vec![
                    hfact("w-b", "out-b", "n1", 900, true),
                    hfact("w-a", "out-a", "n1", 100, true),
                ],
                vec![
                    obs(
                        "out-a",
                        vec!["n0", "n1", "n2"],
                        "n2",
                        vec![("n0", Some(0)), ("n1", Some(2)), ("n2", Some(0))],
                    ),
                    obs(
                        "out-b",
                        vec!["n0", "n1"],
                        "n0",
                        vec![("n0", Some(0)), ("n1", Some(2))],
                    ),
                ],
            ),
        );
        assert_eq!(
            select_tail.transfers.len(),
            0,
            "tail select writes no memberships"
        );
        let grown = accepted(
            &mut engine,
            &report_host(
                7,
                vec![screen("out-a", 0), screen("out-b", 800)],
                vec![
                    hfact("w-b", "out-b", "n1", 900, true),
                    hfact("w-a", "out-a", "n1", 100, true),
                    hfact("w-c", "out-a", "n2", 200, true),
                ],
                vec![
                    obs(
                        "out-a",
                        vec!["n0", "n1", "n2"],
                        "n2",
                        vec![("n0", Some(0)), ("n1", Some(2)), ("n2", Some(1))],
                    ),
                    obs(
                        "out-b",
                        vec!["n0", "n1"],
                        "n0",
                        vec![("n0", Some(0)), ("n1", Some(2))],
                    ),
                ],
            ),
        );
        assert_eq!(
            grown.transfers.len(),
            0,
            "tail admission writes no memberships"
        );
        let grown_ring: Vec<String> = ring_ids_live(&engine, "out-a");
        assert_eq!(
            grown_ring.len(),
            grown_base.len() + 1,
            "occupied final supplies next spare, mode {mode:?}: {grown_base:?} -> {grown_ring:?}"
        );
    }
}

#[test]
fn native_deletion_clears_retired_marker() {
    // After retiring (out-a, n1), the host deleting n1 from out-a's
    // complete order clears the marker and stops the retirement row.
    let mut engine = engine_host_pipeline(WorkspaceMode::PerOutputLocal);
    let boot = accepted(
        &mut engine,
        &report_host(
            1,
            vec![screen("out-a", 0), screen("out-b", 800)],
            vec![hfact("w-b", "out-b", "n1", 900, true)],
            vec![
                obs(
                    "out-a",
                    vec!["n0", "n1", "n2"],
                    "n0",
                    vec![("n0", Some(0)), ("n1", Some(1)), ("n2", Some(0))],
                ),
                obs(
                    "out-b",
                    vec!["n0", "n1"],
                    "n0",
                    vec![("n0", Some(0)), ("n1", Some(1))],
                ),
            ],
        ),
    );
    assert!(
        engine.tx(|tx| tx.is_locally_retired("out-a", "n1")),
        "retires first"
    );
    assert!(tombstone_for(&boot, &engine, "out-a", "n1").is_some());
    let deleted = accepted(
        &mut engine,
        &report_host(
            2,
            vec![screen("out-a", 0), screen("out-b", 800)],
            vec![hfact("w-b", "out-b", "n1", 900, true)],
            vec![
                obs(
                    "out-a",
                    vec!["n0", "n2"],
                    "n0",
                    vec![("n0", Some(0)), ("n2", Some(0))],
                ),
                obs(
                    "out-b",
                    vec!["n0", "n1"],
                    "n0",
                    vec![("n0", Some(0)), ("n1", Some(1))],
                ),
            ],
        ),
    );
    assert_eq!(
        deleted.transfers.len(),
        0,
        "deletion readback writes no memberships"
    );
    assert!(
        !engine.tx(|tx| tx.is_locally_retired("out-a", "n1")),
        "native deletion clears the marker"
    );
    assert!(
        tombstone_for(&deleted, &engine, "out-a", "n1").is_none(),
        "retirement row stops after native deletion"
    );
    assert!(
        binding_for(&deleted, "out-b", "n1").is_some(),
        "out-b binding survives independently"
    );
}

fn engine_shared_roster_host(equal_count: bool) -> WorldEngine {
    // Real host capability shapes: both supported hosts advertise a
    // shared native roster with an all-outputs selector (GNOME static:
    // equal_count false; KWin all-outputs: equal_count true).
    WorldEngine::new_test_bound_with_initial_settings(
        "gen-1",
        "adapter-1",
        HostCapabilities {
            host_owned: true,
            shared_native_roster: true,
            equal_count,
            native_selector_scope: crate::connection::NativeSelectorScope::AllOutputs,
            window_suppression: true,
            maximize: true,
            ..Default::default()
        },
        vec![(
            "mode".to_owned(),
            RawSettingValue::String(mode_token(WorkspaceMode::Shared).to_owned()),
        )],
    )
    .expect("generation")
}

fn held_sibling_scenario(equal_count: bool) {
    // NF2: in shared mode the same native id rings on every output. When
    // out-b's screen is held (a geometry gap that does not poison the
    // inventory) while out-a completes and the shared native empties,
    // core must not publish an unheld `existence:false` row for that bind
    // beside out-b's held row: hosts treat the unheld row as the one
    // removal decision for the bind and would delete the native backing
    // out from under the held output. Once out-b reads complete again the
    // removal eligibility returns on both rows.
    let mut engine = engine_shared_roster_host(equal_count);
    let boot = accepted(
        &mut engine,
        &report_host(
            1,
            vec![screen("out-a", 0), screen("out-b", 800)],
            vec![
                hfact("w-a", "out-a", "n0", 100, true),
                hfact("w-b", "out-b", "n1", 900, true),
            ],
            vec![
                obs(
                    "out-a",
                    vec!["n0", "n1", "n2"],
                    "n0",
                    vec![("n0", Some(1)), ("n1", Some(1)), ("n2", Some(0))],
                ),
                obs(
                    "out-b",
                    vec!["n0", "n1", "n2"],
                    "n0",
                    vec![("n0", Some(1)), ("n1", Some(1)), ("n2", Some(0))],
                ),
            ],
        ),
    );
    assert!(
        binding_for(&boot, "out-b", "n1").is_some(),
        "boot binds n1 on out-b: {:?}",
        boot.workspaces
    );
    let mut held = report_host(
        2,
        vec![screen("out-a", 0)],
        vec![hfact("w-a", "out-a", "n0", 100, true)],
        vec![
            obs(
                "out-a",
                vec!["n0", "n1", "n2"],
                "n0",
                vec![("n0", Some(1)), ("n1", Some(0)), ("n2", Some(0))],
            ),
            obs(
                "out-b",
                vec!["n0", "n1", "n2"],
                "n0",
                vec![("n0", Some(1)), ("n1", Some(0)), ("n2", Some(0))],
            ),
        ],
    );
    held.held_screens = vec![crate::world_report::HeldScreenRow {
        output: OutputId("out-b".to_owned()),
        ordinal: 1,
        diagnostic: crate::world_report::RowDiagnostic {
            scope: crate::world_report::AuthorityScope::Output(OutputId("out-b".to_owned())),
            row: crate::world_report::RowDiagnosticLane::Screen,
            id: Some("out-b".to_owned()),
            kind: crate::world_report::RowDiagnosticKind::Unreadable,
        },
    }];
    let reply = accepted(&mut engine, &held);
    let rows: Vec<_> = reply
        .workspaces
        .iter()
        .filter(|row| row.native_binding.as_deref() == Some("n1"))
        .collect();
    assert!(
        rows.iter()
            .any(|row| row.output.0 == "out-b" && row.hold.is_some()),
        "held sibling row for n1 exists (non-vacuous): {rows:?}"
    );
    for row in &rows {
        if row.existence || row.hold.is_some() {
            continue;
        }
        assert!(
            !rows.iter().any(|sibling| {
                !(sibling.output == row.output && sibling.id == row.id)
                    && (sibling.existence || sibling.hold.is_some())
            }),
            "unheld removal row must not share its bind with a live or held sibling row: {rows:?}"
        );
    }
    // Both outputs complete again: removal eligibility returns unheld.
    let complete = accepted(
        &mut engine,
        &report_host(
            3,
            vec![screen("out-a", 0), screen("out-b", 800)],
            vec![hfact("w-a", "out-a", "n0", 100, true)],
            vec![
                obs(
                    "out-a",
                    vec!["n0", "n1", "n2"],
                    "n0",
                    vec![("n0", Some(1)), ("n1", Some(0)), ("n2", Some(0))],
                ),
                obs(
                    "out-b",
                    vec!["n0", "n1", "n2"],
                    "n0",
                    vec![("n0", Some(1)), ("n1", Some(0)), ("n2", Some(0))],
                ),
            ],
        ),
    );
    assert!(
        complete.workspaces.iter().any(|row| {
            row.native_binding.as_deref() == Some("n1") && !row.existence && row.hold.is_none()
        }),
        "complete readback restores unheld removal eligibility: {:?}",
        complete.workspaces
    );
}

#[test]
fn pinned_predecessor_kept_in_shared_mode_then_prunes_on_unpin() {
    // KDE all-outputs shape (host-owned, shared native roster, equal
    // count): n0 vacates while pinned windows are homed on n1 and n2.
    // Removing n0 would renumber both pinned homes, so the ordinary
    // empty predecessor is kept; unpinning lets it prune at once.
    let mut engine = WorldEngine::new_test_bound_with_initial_settings(
        "gen-1",
        "adapter-1",
        HostCapabilities {
            host_owned: true,
            shared_native_roster: true,
            equal_count: true,
            native_sticky: true,
            native_selector_scope: crate::connection::NativeSelectorScope::AllOutputs,
            window_suppression: true,
            maximize: true,
            ..Default::default()
        },
        vec![(
            "mode".to_owned(),
            RawSettingValue::String(mode_token(WorkspaceMode::Shared).to_owned()),
        )],
    )
    .expect("generation");
    let boot = accepted(
        &mut engine,
        &report_host(
            1,
            vec![screen("out-a", 0), screen("out-b", 800)],
            vec![
                hfact("w-a", "out-a", "n0", 100, true),
                hfact("w-pin1", "out-a", "n1", 200, true),
                hfact("w-pin2", "out-a", "n2", 300, true),
            ],
            vec![
                obs(
                    "out-a",
                    vec!["n0", "n1", "n2"],
                    "n0",
                    vec![("n0", Some(1)), ("n1", Some(1)), ("n2", Some(1))],
                ),
                obs(
                    "out-b",
                    vec!["n0", "n1", "n2"],
                    "n0",
                    vec![("n0", Some(1)), ("n1", Some(1)), ("n2", Some(1))],
                ),
            ],
        ),
    );
    assert!(binding_for(&boot, "out-a", "n0").is_some(), "boot binds n0");
    assert!(binding_for(&boot, "out-a", "n1").is_some(), "boot binds n1");

    let mut pin1 = hfact("w-pin1", "out-a", "n1", 200, false);
    pin1.sticky = Some(true);
    let mut pin2 = hfact("w-pin2", "out-a", "n2", 300, true);
    pin2.sticky = Some(true);
    let mut vacated = report_host(
        2,
        vec![screen("out-a", 0), screen("out-b", 800)],
        vec![pin1, pin2],
        vec![
            obs(
                "out-a",
                vec!["n0", "n1", "n2"],
                "n2",
                vec![("n0", Some(0)), ("n1", Some(0)), ("n2", Some(0))],
            ),
            obs(
                "out-b",
                vec!["n0", "n1", "n2"],
                "n2",
                vec![("n0", Some(0)), ("n1", Some(0)), ("n2", Some(0))],
            ),
        ],
    );
    vacated.closed = vec![WindowId("w-a".to_owned())];
    let kept = accepted(&mut engine, &vacated);
    assert!(
        binding_for(&kept, "out-a", "n0").is_some(),
        "predecessor of pinned homes kept: {:?}",
        kept.workspaces
    );
    // Wire-level retirement fence: no `existence:false` row may name
    // the predecessor's native binding. This distinguishes the
    // retirement-deletion publish (`retirement_deletion_set` doomed
    // live rows, ring order) from a ring prune tombstone, which the
    // binding assertion alone cannot.
    assert!(
        !kept.workspaces.iter().any(|row| {
            row.output.0 == "out-a" && row.native_binding.as_deref() == Some("n0") && !row.existence
        }),
        "no retirement existence:false row for the kept predecessor: {:?}",
        kept.workspaces
    );
    assert!(
        binding_for(&kept, "out-a", "n1").is_some(),
        "earliest pinned home kept"
    );
    assert!(
        binding_for(&kept, "out-a", "n2").is_some(),
        "later pinned home kept"
    );

    let unpinned = accepted(
        &mut engine,
        &report_host(
            3,
            vec![screen("out-a", 0), screen("out-b", 800)],
            vec![
                hfact("w-pin1", "out-a", "n1", 200, false),
                hfact("w-pin2", "out-a", "n2", 300, true),
            ],
            vec![
                obs(
                    "out-a",
                    vec!["n0", "n1", "n2"],
                    "n2",
                    vec![("n0", Some(0)), ("n1", Some(1)), ("n2", Some(1))],
                ),
                obs(
                    "out-b",
                    vec!["n0", "n1", "n2"],
                    "n2",
                    vec![("n0", Some(0)), ("n1", Some(1)), ("n2", Some(1))],
                ),
            ],
        ),
    );
    assert!(
        binding_for(&unpinned, "out-a", "n0").is_none(),
        "predecessor prunes once no pin backs a later home: {:?}",
        unpinned.workspaces
    );
    assert!(
        binding_for(&unpinned, "out-a", "n1").is_some(),
        "unpinned ordinary home stays occupied"
    );
}

#[test]
fn pinned_predecessor_retention_is_display_local() {
    // Per-output-local rings are independent: out-a's pinned home on a1
    // keeps its vacated predecessor a0, while out-b's equally empty,
    // unpinned predecessor b0 prunes normally.
    let mut engine = WorldEngine::new_test_bound_with_initial_settings(
        "gen-1",
        "adapter-1",
        HostCapabilities {
            host_owned: true,
            shared_native_roster: true,
            equal_count: true,
            native_sticky: true,
            native_selector_scope: crate::connection::NativeSelectorScope::AllOutputs,
            window_suppression: true,
            maximize: true,
            ..Default::default()
        },
        vec![(
            "mode".to_owned(),
            RawSettingValue::String(mode_token(WorkspaceMode::PerOutputLocal).to_owned()),
        )],
    )
    .expect("generation");
    let boot = accepted(
        &mut engine,
        &report_host(
            1,
            vec![screen("out-a", 0), screen("out-b", 800)],
            vec![
                hfact("w-a0", "out-a", "a0", 100, true),
                hfact("w-a1", "out-a", "a1", 200, true),
                hfact("w-a2", "out-a", "a2", 300, true),
                hfact("w-b1", "out-b", "b1", 900, true),
            ],
            vec![
                obs(
                    "out-a",
                    vec!["a0", "a1", "a2"],
                    "a0",
                    vec![("a0", Some(1)), ("a1", Some(1)), ("a2", Some(1))],
                ),
                obs(
                    "out-b",
                    vec!["b0", "b1", "b2"],
                    "b1",
                    vec![("b0", Some(0)), ("b1", Some(1)), ("b2", Some(0))],
                ),
            ],
        ),
    );
    assert!(binding_for(&boot, "out-a", "a0").is_some(), "boot binds a0");
    assert!(binding_for(&boot, "out-b", "b1").is_some(), "boot binds b1");

    let mut pin = hfact("w-a1", "out-a", "a1", 200, false);
    pin.sticky = Some(true);
    let mut step2 = report_host(
        2,
        vec![screen("out-a", 0), screen("out-b", 800)],
        vec![
            pin,
            hfact("w-a2", "out-a", "a2", 300, true),
            hfact("w-b1", "out-b", "b1", 900, true),
        ],
        vec![
            obs(
                "out-a",
                vec!["a0", "a1", "a2"],
                "a2",
                vec![("a0", Some(0)), ("a1", Some(0)), ("a2", Some(1))],
            ),
            obs(
                "out-b",
                vec!["b0", "b1", "b2"],
                "b1",
                vec![("b0", Some(0)), ("b1", Some(1)), ("b2", Some(0))],
            ),
        ],
    );
    step2.closed = vec![WindowId("w-a0".to_owned())];
    let reply = accepted(&mut engine, &step2);
    assert!(
        binding_for(&reply, "out-a", "a0").is_some(),
        "out-a predecessor kept behind pinned a1: {:?}",
        reply.workspaces
    );
    assert!(
        binding_for(&reply, "out-b", "b0").is_none(),
        "out-b unpinned predecessor prunes independently: {:?}",
        reply.workspaces
    );
}

#[test]
fn pinned_home_moving_earlier_shrinks_protection_end_to_end() {
    // Furthest-pin rule end to end on one per-output ring a0..a4:
    // pins homed on a1 and a3 keep both a0 and the between-pins empty
    // a2 (removing either renumbers the a3 pin). The a3 pin window
    // then rehomes to a1 in a single report (sticky fact native
    // change, the ordinary outside-move route): the latest pinned
    // home is now a1, so a2 and the vacated a3 prune immediately
    // while a0 stays kept behind a1.
    let mut engine = WorldEngine::new_test_bound_with_initial_settings(
        "gen-1",
        "adapter-1",
        HostCapabilities {
            host_owned: true,
            shared_native_roster: true,
            equal_count: true,
            native_sticky: true,
            native_selector_scope: crate::connection::NativeSelectorScope::AllOutputs,
            window_suppression: true,
            maximize: true,
            ..Default::default()
        },
        vec![(
            "mode".to_owned(),
            RawSettingValue::String(mode_token(WorkspaceMode::PerOutputLocal).to_owned()),
        )],
    )
    .expect("generation");
    let obs5 = |current: &str, counts: Vec<(&str, Option<u32>)>| -> NativeObservation {
        obs("out-a", vec!["a0", "a1", "a2", "a3", "a4"], current, counts)
    };
    let boot = accepted(
        &mut engine,
        &report_host(
            1,
            vec![screen("out-a", 0)],
            vec![
                hfact("w0", "out-a", "a0", 100, true),
                hfact("w-pin-a", "out-a", "a1", 200, true),
                hfact("w2", "out-a", "a2", 300, true),
                hfact("w-pin-b", "out-a", "a3", 400, true),
                hfact("w4", "out-a", "a4", 500, true),
            ],
            vec![obs5(
                "a0",
                vec![
                    ("a0", Some(1)),
                    ("a1", Some(1)),
                    ("a2", Some(1)),
                    ("a3", Some(1)),
                    ("a4", Some(1)),
                ],
            )],
        ),
    );
    for native in ["a0", "a1", "a2", "a3", "a4"] {
        assert!(
            binding_for(&boot, "out-a", native).is_some(),
            "boot binds {native}"
        );
    }

    let mut pin_a = hfact("w-pin-a", "out-a", "a1", 200, false);
    pin_a.sticky = Some(true);
    let mut pin_b = hfact("w-pin-b", "out-a", "a3", 400, false);
    pin_b.sticky = Some(true);
    let mut step2 = report_host(
        2,
        vec![screen("out-a", 0)],
        vec![pin_a, pin_b, hfact("w4", "out-a", "a4", 500, true)],
        vec![obs5(
            "a4",
            vec![
                ("a0", Some(0)),
                ("a1", Some(0)),
                ("a2", Some(0)),
                ("a3", Some(0)),
                ("a4", Some(1)),
            ],
        )],
    );
    step2.closed = vec![WindowId("w0".to_owned()), WindowId("w2".to_owned())];
    let kept = accepted(&mut engine, &step2);
    assert!(
        binding_for(&kept, "out-a", "a0").is_some(),
        "a0 kept behind furthest pin a3: {:?}",
        kept.workspaces
    );
    assert!(
        binding_for(&kept, "out-a", "a2").is_some(),
        "between-pins empty a2 kept behind furthest pin a3: {:?}",
        kept.workspaces
    );
    assert!(
        binding_for(&kept, "out-a", "a3").is_some(),
        "furthest pinned home a3 kept"
    );

    // The a3 pin rehomes to a1; both pins now homed on a1.
    let mut pin_a = hfact("w-pin-a", "out-a", "a1", 200, false);
    pin_a.sticky = Some(true);
    let mut pin_b_rehomed = hfact("w-pin-b", "out-a", "a1", 400, false);
    pin_b_rehomed.sticky = Some(true);
    let moved = accepted(
        &mut engine,
        &report_host(
            3,
            vec![screen("out-a", 0)],
            vec![pin_a, pin_b_rehomed, hfact("w4", "out-a", "a4", 500, true)],
            vec![obs5(
                "a4",
                vec![
                    ("a0", Some(0)),
                    ("a1", Some(0)),
                    ("a2", Some(0)),
                    ("a3", Some(0)),
                    ("a4", Some(1)),
                ],
            )],
        ),
    );
    assert!(
        binding_for(&moved, "out-a", "a0").is_some(),
        "a0 still kept behind the rehoused a1 pin: {:?}",
        moved.workspaces
    );
    assert!(
        binding_for(&moved, "out-a", "a1").is_some(),
        "rehoused pinned home a1 kept"
    );
    assert!(
        binding_for(&moved, "out-a", "a2").is_none(),
        "ordinary middle row after all pins prunes once the furthest home moves earlier: {:?}",
        moved.workspaces
    );
    assert!(
        binding_for(&moved, "out-a", "a3").is_none(),
        "vacated former furthest home prunes: {:?}",
        moved.workspaces
    );
    assert!(
        binding_for(&moved, "out-a", "a4").is_some(),
        "occupied final row stays"
    );
}

#[test]
fn held_sibling_output_never_authorizes_shared_native_removal() {
    held_sibling_scenario(false);
    held_sibling_scenario(true);
}

#[test]
fn primary_only_static_secondary_bind_blocks_primary_native_retirement() {
    // NF2 follow-up in the primary-only shape: host-owned, shared native
    // roster, primary-only selector, equal_count false, both screens
    // complete. out-b is the static secondary: it reports a complete
    // singleton native (n1), adopted onto its one logical row, so n1 is
    // bound on the primary out-a AND carried by the static out-b row.
    // n2 is bound only on out-a. The second report empties both n1 (on
    // out-a only) and n2 on the primary while the static window stays
    // homed on n1/out-b.
    //
    // Expected: the n2 retirement publishes unheld (positive control in
    // the same shape), but the n1 retirement publishes only a held
    // tombstone. The blocking site is the pre-existing bound-elsewhere
    // fence on the tombstone row in `plan_workspaces`
    // (`native_bound_elsewhere`: a `(out-b, n1)` pair still in the
    // binding map on a staged screen), not the NF2 publication fence
    // below it, which only touches rows that are still unheld. The
    // static window keeps its home and no membership write moves it.
    let mut engine = WorldEngine::new_test_bound_with_initial_settings(
        "gen-1",
        "adapter-1",
        HostCapabilities {
            host_owned: true,
            shared_native_roster: true,
            equal_count: false,
            native_selector_scope: crate::connection::NativeSelectorScope::PrimaryOnly,
            window_suppression: true,
            maximize: true,
            ..Default::default()
        },
        vec![(
            "mode".to_owned(),
            RawSettingValue::String(mode_token(WorkspaceMode::PerOutputLocal).to_owned()),
        )],
    )
    .expect("generation");
    let mut boot_report = report_host(
        1,
        vec![screen("out-a", 0), screen("out-b", 800)],
        vec![
            hfact("w-a0", "out-a", "n0", 100, true),
            hfact("w-a1", "out-a", "n1", 200, true),
            hfact("w-a2", "out-a", "n2", 300, true),
            hfact("w-b", "out-b", "n1", 900, true),
        ],
        vec![
            obs(
                "out-a",
                vec!["n0", "n1", "n2"],
                "n0",
                vec![("n0", Some(1)), ("n1", Some(1)), ("n2", Some(1))],
            ),
            obs("out-b", vec!["n1"], "n1", vec![("n1", Some(1))]),
        ],
    );
    boot_report.primary_output = Some(OutputId("out-a".to_owned()));
    boot_report.action_foreground = Some(OutputId("out-a".to_owned()));
    boot_report.action_outputs = vec![OutputId("out-a".to_owned()), OutputId("out-b".to_owned())];
    let boot = accepted(&mut engine, &boot_report);
    let a_n1 = binding_for(&boot, "out-a", "n1")
        .unwrap_or_else(|| panic!("boot binds n1 on out-a: {:?}", boot.workspaces));
    let b_n1 = binding_for(&boot, "out-b", "n1").unwrap_or_else(|| {
        panic!(
            "boot binds n1 on the static out-b row: {:?}",
            boot.workspaces
        )
    });
    assert_ne!(
        a_n1, b_n1,
        "n1 binds per-output logicals on primary and static rows: {a_n1} vs {b_n1}"
    );
    assert!(
        binding_for(&boot, "out-a", "n2").is_some(),
        "boot binds n2 on out-a: {:?}",
        boot.workspaces
    );
    assert!(
        binding_for(&boot, "out-b", "n2").is_none(),
        "n2 is observed only on the primary: {:?}",
        boot.workspaces
    );
    let b_boot_row = boot
        .workspaces
        .iter()
        .find(|row| row.output.0 == "out-b" && row.native_binding.as_deref() == Some("n1"))
        .expect("static n1 row at boot");
    assert!(
        b_boot_row.existence && b_boot_row.hold.is_none(),
        "static row is live and unheld at boot: {b_boot_row:?}"
    );

    // Step 2: the primary's n1 and n2 windows leave; counts read empty
    // on out-a for both, while out-b still reads its singleton n1 with
    // the static window homed on it. Both screens stay complete.
    let mut step2 = report_host(
        2,
        vec![screen("out-a", 0), screen("out-b", 800)],
        vec![
            hfact("w-a0", "out-a", "n0", 100, true),
            hfact("w-b", "out-b", "n1", 900, true),
        ],
        vec![
            obs(
                "out-a",
                vec!["n0", "n1", "n2"],
                "n0",
                vec![("n0", Some(1)), ("n1", Some(0)), ("n2", Some(0))],
            ),
            obs("out-b", vec!["n1"], "n1", vec![("n1", Some(1))]),
        ],
    );
    step2.primary_output = Some(OutputId("out-a".to_owned()));
    step2.action_foreground = Some(OutputId("out-a".to_owned()));
    step2.action_outputs = vec![OutputId("out-a".to_owned()), OutputId("out-b".to_owned())];
    let reply = accepted(&mut engine, &step2);

    // (a) The bind carried by the static row: a retirement row exists
    // for the primary, but it is held (bound-elsewhere), never an
    // unheld removal authorization for n1, beside the live static row.
    let rows_n1: Vec<_> = reply
        .workspaces
        .iter()
        .filter(|row| row.native_binding.as_deref() == Some("n1"))
        .collect();
    assert!(
        rows_n1
            .iter()
            .any(|row| { row.output.0 == "out-b" && row.existence && row.hold.is_none() }),
        "static out-b row still carries n1 live and unheld (non-vacuous): {rows_n1:?} all={:?}",
        reply.workspaces
    );
    assert!(
        rows_n1.iter().any(|row| {
            row.output.0 == "out-a"
                && !row.existence
                && row.hold == Some(crate::world_report::HoldReason::Unreadable)
        }),
        "primary n1 retirement is a held tombstone, not an unheld removal: {rows_n1:?}"
    );
    assert!(
        !rows_n1
            .iter()
            .any(|row| !row.existence && row.hold.is_none()),
        "no unheld n1 removal row shares the static bind: {rows_n1:?}"
    );
    assert!(
        tombstone_for(&reply, &engine, "out-a", "n1").is_some(),
        "primary n1 row pruned to a tombstone: {:?}",
        reply.workspaces
    );
    assert!(
        engine.tx(|tx| tx.is_locally_retired("out-a", "n1")),
        "primary pair (out-a, n1) is locally retired"
    );
    assert!(
        !engine.tx(|tx| tx.is_locally_retired("out-b", "n1")),
        "static pair (out-b, n1) is not retired"
    );
    assert_eq!(
        binding_for(&reply, "out-b", "n1").as_deref(),
        Some(b_n1.as_str()),
        "static row keeps its logical and bind: {:?}",
        reply.workspaces
    );

    // (b) Positive control: n2, bound only on the primary, retires
    // unheld in the same complete reply.
    let rows_n2: Vec<_> = reply
        .workspaces
        .iter()
        .filter(|row| row.native_binding.as_deref() == Some("n2"))
        .collect();
    assert!(
        rows_n2
            .iter()
            .any(|row| { row.output.0 == "out-a" && !row.existence && row.hold.is_none() }),
        "n2 retires unheld on the primary: {rows_n2:?} all={:?}",
        reply.workspaces
    );
    assert!(
        tombstone_for(&reply, &engine, "out-a", "n2").is_some(),
        "n2 publishes a tombstone row: {:?}",
        reply.workspaces
    );
    assert!(
        engine.tx(|tx| tx.is_locally_retired("out-a", "n2")),
        "primary pair (out-a, n2) is locally retired"
    );

    // The held-sibling invariant holds for every bind in this reply.
    for row in &reply.workspaces {
        if row.existence || row.hold.is_some() || row.native_binding.is_none() {
            continue;
        }
        assert!(
            !reply.workspaces.iter().any(|sibling| {
                sibling.native_binding == row.native_binding
                    && !(sibling.output == row.output && sibling.id == row.id)
                    && (sibling.existence || sibling.hold.is_some())
            }),
            "unheld removal row must not share its bind with a live or held sibling row: {row:?} in {:?}",
            reply.workspaces
        );
    }

    // The static window is untouched: still homed on out-b's n1 logical,
    // with no membership write for it in this reply.
    let wb = reply
        .windows
        .iter()
        .find(|row| row.lifetime.0 == "w-b")
        .expect("static window row");
    assert_eq!(
        (wb.output.0.as_str(), wb.workspace.as_str()),
        ("out-b", b_n1.as_str()),
        "static window keeps its membership home"
    );
    assert!(
        reply
            .transfers
            .iter()
            .all(|target| { !matches!(&target.kind, TransferKind::Window(id) if id.0 == "w-b") }),
        "no membership write moves the static window: {:?}",
        reply.transfers
    );
}

#[test]
fn shared_mode_unified_retire_and_reselect() {
    // Shared ring, shared native ids: pruning the unified middle retires
    // the native on every observing output; selecting it anywhere clears
    // globally and re-adopts coherently with zero membership writes.
    let mut engine = engine_host_pipeline(WorkspaceMode::Shared);
    let boot = accepted(
        &mut engine,
        &report_host(
            1,
            vec![screen("out-a", 0), screen("out-b", 800)],
            Vec::new(),
            vec![
                obs(
                    "out-a",
                    vec!["n0", "n1", "n2"],
                    "n0",
                    vec![("n0", Some(0)), ("n1", Some(0)), ("n2", Some(0))],
                ),
                obs(
                    "out-b",
                    vec!["n0", "n1", "n2"],
                    "n0",
                    vec![("n0", Some(0)), ("n1", Some(0)), ("n2", Some(0))],
                ),
            ],
        ),
    );
    assert_eq!(boot.transfers.len(), 0, "boot writes no memberships");
    assert!(
        engine.tx(|tx| tx.is_locally_retired("out-a", "n1"))
            || engine.tx(|tx| tx.is_locally_retired("out-a", "n2")),
        "shared middle prunes while natives survive: {:?}",
        boot.workspaces
            .iter()
            .map(|row| (
                row.output.0.clone(),
                row.id.clone(),
                row.native_binding.clone(),
                row.existence
            ))
            .collect::<Vec<_>>(),
    );
    let retired_native = ["n1", "n2"]
        .into_iter()
        .find(|native| engine.tx(|tx| tx.is_locally_retired("out-a", native)))
        .expect("one retired native")
        .to_owned();
    assert!(
        tombstone_for(&boot, &engine, "out-a", &retired_native).is_some(),
        "tombstone publishes for retired shared native"
    );
    // Repeat: no partial re-adoption of the retired native anywhere.
    let repeat = accepted(
        &mut engine,
        &report_host(
            2,
            vec![screen("out-a", 0), screen("out-b", 800)],
            Vec::new(),
            vec![
                obs(
                    "out-a",
                    vec!["n0", "n1", "n2"],
                    "n0",
                    vec![("n0", Some(0)), ("n1", Some(0)), ("n2", Some(0))],
                ),
                obs(
                    "out-b",
                    vec!["n0", "n1", "n2"],
                    "n0",
                    vec![("n0", Some(0)), ("n1", Some(0)), ("n2", Some(0))],
                ),
            ],
        ),
    );
    assert_eq!(repeat.transfers.len(), 0, "repeat writes no memberships");
    assert!(
        binding_for(&repeat, "out-a", &retired_native).is_none()
            && binding_for(&repeat, "out-b", &retired_native).is_none(),
        "no partial re-adoption in the unified ring"
    );
    // Select the retired desktop on out-a: global clear, fresh unified adopt.
    let reselect = accepted(
        &mut engine,
        &report_host(
            3,
            vec![screen("out-a", 0), screen("out-b", 800)],
            Vec::new(),
            vec![
                obs(
                    "out-a",
                    vec!["n0", "n1", "n2"],
                    &retired_native,
                    vec![("n0", Some(0)), ("n1", Some(0)), ("n2", Some(0))],
                ),
                obs(
                    "out-b",
                    vec!["n0", "n1", "n2"],
                    "n0",
                    vec![("n0", Some(0)), ("n1", Some(0)), ("n2", Some(0))],
                ),
            ],
        ),
    );
    assert_eq!(
        reselect.transfers.len(),
        0,
        "reselect writes no memberships"
    );
    assert!(
        !engine.tx(|tx| tx.is_locally_retired("out-a", &retired_native))
            && !engine.tx(|tx| tx.is_locally_retired("out-b", &retired_native)),
        "selection evidence clears every pair naming the native"
    );
}

fn numbered_send(window: &str, index: u8, follow: bool) -> WorldCommand {
    WorldCommand::SendNumbered {
        window: WindowSubject::Window(WindowId(window.to_owned())),
        source: SendSource::HomeThenAction,
        index,
        follow,
    }
}

fn single_output_append_report(seq: u64, middle: bool, spare_count: Option<u32>) -> WorldReportV4 {
    let mut windows = vec![hfact("wb", "out-a", "n0", 0, true)];
    let mut counts = vec![("n0", Some(1))];
    if middle {
        windows.push(hfact("wa", "out-a", "n1", 100, false));
        counts.push(("n1", Some(1)));
    }
    counts.push(("spare", spare_count));
    let order = counts.iter().map(|(native, _)| *native).collect();
    let mut report = report_host(
        seq,
        vec![screen("out-a", 0)],
        windows,
        vec![obs("out-a", order, "n0", counts)],
    );
    report.focused_global = "wb".to_owned();
    report.foreground_known = true;
    report
}

fn assert_repeated_adjacent_sole_follow_is_noop(index: u8) {
    let mut engine = engine_host_pipeline(WorkspaceMode::PerOutputLocal);
    let boot = accepted(&mut engine, &single_output_append_report(1, false, Some(0)));
    let home = binding_for(&boot, "out-a", "n0").expect("source bound");
    let spare = binding_for(&boot, "out-a", "spare").expect("spare bound");
    let creation_counter = engine.world.workspace.creation_counter;
    let original = ring_ids_live(&engine, "out-a");
    assert_eq!(original, [home.clone(), spare]);
    let mover = WindowId("wb".to_owned());
    for cmd in 1..=2 {
        let mut report = single_output_append_report(cmd + 1, false, Some(0));
        report.command_seq = Some(cmd);
        report.command = Some(numbered_send("wb", index, true));
        let reply = accepted(&mut engine, &report);
        assert_eq!(engine.world.command_highwater, Some(cmd));
        assert_eq!(step_counts(&reply), (0, 0, 0));
        assert!(reply.focus_request.is_none());
        assert_eq!(ring_ids_live(&engine, "out-a"), original);
        assert_eq!(engine.world.workspace.creation_counter, creation_counter);
        assert_eq!(engine.world.workspace.views["out-a"], home);
        assert_eq!(
            engine.world.workspace.members[&mover].home,
            DomainKey {
                output: OutputId("out-a".to_owned()),
                workspace: WorkspaceId(home.clone()),
            }
        );
    }
}

#[test]
fn repeated_adjacent_sole_append_follow_is_noop() {
    assert_repeated_adjacent_sole_follow_is_noop(0);
}

#[test]
fn repeated_adjacent_sole_digit_follow_is_noop() {
    assert_repeated_adjacent_sole_follow_is_noop(2);
}

fn adjacent_sole_stay_arrival(index: u8) -> (WorldEngine, String, String) {
    let mut engine = engine_host_pipeline(WorkspaceMode::PerOutputLocal);
    let boot = accepted(&mut engine, &single_output_append_report(1, false, Some(0)));
    let source = binding_for(&boot, "out-a", "n0").expect("source bound");
    let spare = binding_for(&boot, "out-a", "spare").expect("spare bound");
    assert_eq!(
        ring_ids_live(&engine, "out-a"),
        [source.clone(), spare.clone()]
    );

    let mut send = single_output_append_report(2, false, Some(0));
    send.command_seq = Some(1);
    send.command = Some(numbered_send("wb", index, false));
    let sent = accepted(&mut engine, &send);
    let [transfer] = sent.transfers.as_slice() else {
        panic!("expected only the mover's transfer: {:?}", sent.transfers);
    };
    let mover = WindowId("wb".to_owned());
    assert_eq!(transfer.kind, TransferKind::Window(mover.clone()));
    assert_eq!(transfer.target_output.0, "out-a");
    assert_eq!(transfer.target_workspace, spare);
    assert!(!transfer.follow);
    assert!(sent.focus_request.is_none(), "the source has no survivor");
    assert_eq!(engine.world.command_highwater, Some(1));
    assert_eq!(engine.world.workspace.views["out-a"], source);
    assert_eq!(
        engine.world.workspace.members[&mover].home.workspace.0,
        spare
    );

    // Membership readback arrives without a native view switch.
    let arrived = accepted(
        &mut engine,
        &report_host(
            3,
            vec![screen("out-a", 0)],
            vec![hfact("wb", "out-a", "spare", 0, false)],
            vec![obs(
                "out-a",
                vec!["n0", "spare"],
                "n0",
                vec![("n0", Some(0)), ("spare", Some(1))],
            )],
        ),
    );
    assert!(arrived.transfers.is_empty());
    assert_eq!(binding_for(&arrived, "out-a", "n0").as_ref(), Some(&source));
    assert_eq!(engine.world.workspace.views["out-a"], source);
    assert_eq!(
        engine.world.workspace.members[&mover].home.workspace.0,
        spare
    );
    (engine, source, spare)
}

#[test]
fn adjacent_sole_digit_stay_moves_without_following() {
    adjacent_sole_stay_arrival(2);
}

#[test]
fn adjacent_sole_append_stay_leaves_source_available_for_new_window() {
    let (mut engine, source, spare) = adjacent_sole_stay_arrival(0);
    let reply = accepted(
        &mut engine,
        &report_host(
            4,
            vec![screen("out-a", 0)],
            vec![
                hfact("wb", "out-a", "spare", 0, false),
                hfact("new", "out-a", "n0", 100, true),
            ],
            vec![obs(
                "out-a",
                vec!["n0", "spare"],
                "n0",
                vec![("n0", Some(1)), ("spare", Some(1))],
            )],
        ),
    );
    assert!(reply.transfers.is_empty());
    assert_eq!(engine.world.workspace.views["out-a"], source);
    for (window, workspace) in [("wb", spare), ("new", source)] {
        assert_eq!(
            engine.world.workspace.members[&WindowId(window.to_owned())].home,
            DomainKey {
                output: OutputId("out-a".to_owned()),
                workspace: WorkspaceId(workspace),
            }
        );
    }
}

#[test]
fn numbered_follow_moves_sole_member_into_nonadjacent_spare() {
    for index in [0, 3] {
        assert_numbered_follow_moves_to_spare(index, true, Some(0));
    }
}

#[test]
fn adjacent_numbered_follow_keeps_normal_send_when_spare_occupancy_is_unknown() {
    for index in [0, 2] {
        assert_numbered_follow_moves_to_spare(index, false, None);
    }
}

fn assert_numbered_follow_moves_to_spare(index: u8, middle: bool, spare_count: Option<u32>) {
    let mut engine = engine_host_pipeline(WorkspaceMode::PerOutputLocal);
    let boot = accepted(
        &mut engine,
        &single_output_append_report(1, middle, spare_count),
    );
    let spare = binding_for(&boot, "out-a", "spare").expect("spare bound");
    let mut report = single_output_append_report(2, middle, spare_count);
    report.command_seq = Some(1);
    report.command = Some(numbered_send("wb", index, true));
    let reply = accepted(&mut engine, &report);
    assert!(reply.transfers.iter().any(|transfer| {
        transfer.kind == TransferKind::Window(WindowId("wb".to_owned()))
            && transfer.target_output.0 == "out-a"
            && transfer.target_workspace == spare
            && transfer.follow
    }));
    assert_eq!(engine.world.workspace.views["out-a"], spare);
}

#[test]
fn adjacent_sole_append_does_not_spend_unbound_spare() {
    let mut engine = engine_host_pipeline(WorkspaceMode::PerOutputLocal);
    let mut report = single_output_append_report(1, false, None);
    report.native[0].native_order.pop();
    report.native[0].occupancy.pop();
    let boot = accepted(&mut engine, &report);
    assert_eq!(boot.native_creations.len(), 1, "ordinary spare backing");
    let original = ring_ids_live(&engine, "out-a");
    report.request_id = "req-2".to_owned();
    report.request_seq = 2;
    report.observation_seq = 2;
    report.command_seq = Some(1);
    report.command = Some(numbered_send("wb", 0, true));
    let reply = accepted(&mut engine, &report);
    assert!(reply.transfers.is_empty());
    assert!(reply.focus_request.is_none());
    assert_eq!(reply.native_creations, boot.native_creations);
    assert_eq!(ring_ids_live(&engine, "out-a"), original);
}

// ---------------------------------------------------------------------------
// Independent per-output native shapes: disjoint native ids per output with
// per-output occupancy and a per-output two-desktop floor. Reselecting a
// retired native (fast reselect before the adapter's next apply pass acts
// on the tombstone) readopts fresh at the compact live-binding position and
// the lifecycle stays quiescent: per-output spare backing never leaks onto
// the sibling output, and the cross-output tombstone fence stays a no-op
// across disjoint ids.
// ---------------------------------------------------------------------------

struct SplitHost {
    orders: BTreeMap<String, Vec<String>>,
    currents: BTreeMap<String, String>,
    facts: Vec<(String, String, String)>,
    attempts: Vec<NativeCreationAttempt>,
    next_native: usize,
    creations: usize,
    deletions: usize,
    transfers: usize,
    log: Vec<String>,
}

fn split_round(
    engine: &mut WorldEngine,
    host: &mut SplitHost,
    seq: u64,
    apply_deletes: bool,
) -> crate::world_report::WorldReplyV4 {
    let windows: Vec<WindowFact> = host
        .facts
        .iter()
        .enumerate()
        .map(|(index, (window, output, native))| {
            hfact(window, output, native, (index as i32) * 100, true)
        })
        .collect();
    let mut outputs: Vec<String> = host.orders.keys().cloned().collect();
    outputs.sort();
    let natives: Vec<NativeObservation> = outputs
        .iter()
        .map(|output| NativeObservation {
            output: OutputId(output.clone()),
            native_order: host.orders[output].clone(),
            current_native: Some(host.currents[output].clone()),
            occupancy: host.orders[output]
                .iter()
                .map(|native| NativeOccupancy {
                    native: native.clone(),
                    count: Some(
                        host.facts
                            .iter()
                            .filter(|(_, fact_output, fact_native)| {
                                fact_output == output && fact_native == native
                            })
                            .count() as u32,
                    ),
                })
                .collect(),
            current_known: true,
            detached_current: None,
        })
        .collect();
    let mut screens: Vec<ScreenReport> = Vec::new();
    for (index, output) in outputs.iter().enumerate() {
        screens.push(screen(output, (index as i32) * 800));
    }
    let mut report = report_host(seq, screens, windows, natives);
    report.creation_attempts = std::mem::take(&mut host.attempts);
    let reply = accepted(engine, &report);
    host.transfers += reply.transfers.len();
    // Adapter: execute every spare-backing desire as an append on the
    // desire's target output only, with a correlated Accepted receipt.
    for desire in &reply.native_creations {
        let target = desire.target_output.0.clone();
        let pre = host.orders[&target].clone();
        let id = format!("m{}", host.next_native);
        host.next_native += 1;
        host.orders
            .get_mut(&target)
            .expect("target order")
            .push(id.clone());
        host.creations += 1;
        host.attempts.push(NativeCreationAttempt {
            operation_id: desire.operation_id.clone(),
            logical_workspace: desire.logical_workspace.clone(),
            target_output: desire.target_output.clone(),
            setter: FrameSetter::Accepted,
            order_before: pre,
            order_after: host.orders[&target].clone(),
            created_native: Some(id),
            attempt_ms: seq,
        });
    }
    // Adapter: delete unheld, empty, unviewed absence intents while the
    // observing output stays above its two-desktop floor.
    if apply_deletes {
        let mut doomed: Vec<(String, String)> = Vec::new();
        for row in &reply.workspaces {
            if row.existence || row.hold.is_some() {
                continue;
            }
            let Some(native) = row.native_binding.clone() else {
                continue;
            };
            let output = row.output.0.clone();
            if host.facts.iter().any(|(_, _, fact)| fact == &native) {
                continue;
            }
            if host
                .currents
                .get(&output)
                .is_some_and(|current| current == &native)
            {
                continue;
            }
            doomed.push((output, native));
        }
        doomed.sort();
        doomed.dedup();
        for (output, native) in doomed {
            let order = host.orders.get_mut(&output).expect("output order");
            if order.len() > 2 {
                order.retain(|id| id != &native);
                host.deletions += 1;
            }
        }
    }
    host.log.push(format!(
        "r{seq}: orders={:?} creations={} deletions={} transfers={} desires={} absent={} ring-a={:?} ring-b={:?}",
        host.orders,
        host.creations,
        host.deletions,
        host.transfers,
        reply.native_creations.len(),
        reply.workspaces.iter().filter(|row| !row.existence).count(),
        engine.world.workspace.mapping.get("out-a"),
        engine.world.workspace.mapping.get("out-b"),
    ));
    reply
}

#[test]
fn reselect_retired_native_reaches_quiescence_independent() {
    let mut engine = engine_host_pipeline(WorkspaceMode::PerOutputLocal);
    let mut host = SplitHost {
        orders: BTreeMap::from([
            (
                "out-a".to_owned(),
                vec!["a0".to_owned(), "a1".to_owned(), "a2".to_owned()],
            ),
            ("out-b".to_owned(), vec!["b0".to_owned(), "b1".to_owned()]),
        ]),
        currents: BTreeMap::from([
            ("out-a".to_owned(), "a0".to_owned()),
            ("out-b".to_owned(), "b0".to_owned()),
        ]),
        facts: vec![
            ("wa".to_owned(), "out-a".to_owned(), "a0".to_owned()),
            ("wc".to_owned(), "out-a".to_owned(), "a2".to_owned()),
            ("wb".to_owned(), "out-b".to_owned(), "b0".to_owned()),
        ],
        attempts: Vec::new(),
        next_native: 0,
        creations: 0,
        deletions: 0,
        transfers: 0,
        log: Vec::new(),
    };
    // Retire the locally empty middle on out-a; the adapter has not applied
    // the tombstone yet. The fence is a no-op across disjoint ids: the
    // tombstone for a1 publishes without hold.
    let boot = split_round(&mut engine, &mut host, 1, false);
    assert_eq!(
        host.transfers,
        0,
        "settle writes no memberships:\n{}",
        host.log.join("\n")
    );
    assert!(
        engine.tx(|tx| tx.is_locally_retired("out-a", "a1")),
        "out-a retires its locally empty middle:\n{}",
        host.log.join("\n")
    );
    let stone = boot
        .workspaces
        .iter()
        .find(|row| {
            row.output.0 == "out-a" && row.native_binding.as_deref() == Some("a1") && !row.existence
        })
        .unwrap_or_else(|| {
            panic!(
                "tombstone publishes for retired a1:\n{}",
                host.log.join("\n")
            )
        });
    assert_eq!(
        stone.hold,
        None,
        "disjoint native needs no cross-output fence:\n{}",
        host.log.join("\n")
    );
    // Fast reselect before the next apply pass: the marker clears and a
    // fresh logical adopts at the compact live-binding position.
    host.currents.insert("out-a".to_owned(), "a1".to_owned());
    let reselect = split_round(&mut engine, &mut host, 2, false);
    assert!(
        !engine.tx(|tx| tx.is_locally_retired("out-a", "a1")),
        "current-native selection clears the marker:\n{}",
        host.log.join("\n")
    );
    let fresh = binding_for(&reselect, "out-a", "a1")
        .unwrap_or_else(|| panic!("fresh logical adopts a1:\n{}", host.log.join("\n")));
    let ring = ring_ids_live(&engine, "out-a");
    let position = ring
        .iter()
        .position(|id| id == &fresh)
        .unwrap_or_else(|| panic!("fresh logical rings on out-a:\n{}", host.log.join("\n")));
    assert_eq!(
        position,
        1,
        "fresh row at compact live-binding position (a0 bound, a1 readopted):\n{}",
        host.log.join("\n")
    );
    for seq in 3..=4u64 {
        split_round(&mut engine, &mut host, seq, true);
    }
    let (creations, deletions, transfers) = (host.creations, host.deletions, host.transfers);
    let settled = host.orders.clone();
    for seq in 5..=10u64 {
        split_round(&mut engine, &mut host, seq, true);
    }
    assert_eq!(
        (host.creations, host.deletions, host.transfers),
        (creations, deletions, transfers),
        "independent reselect stays quiescent:\n{}",
        host.log.join("\n")
    );
    assert_eq!(
        host.orders,
        settled,
        "independent inventory stable after reselect:\n{}",
        host.log.join("\n")
    );
}
