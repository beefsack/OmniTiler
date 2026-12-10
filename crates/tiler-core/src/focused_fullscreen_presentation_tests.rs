//! Neutral focused-fullscreen presentation suspension (stage 5):
//! when the focused surface is truthfully fullscreen on its observed
//! output, published border/underlay/pager shapes suspend on that output
//! only. KWin only offers truthful `fullScreen`, never game identity, so
//! this names the observation (focused fullscreen), never a platform or
//! product. Normal fullscreen window actions, membership, and shortcuts
//! are unchanged; the global `paused` game lane is untouched.

use crate::connection::HostCapabilities;
use crate::directional::{OutputId, WindowId, WorkspaceId};
use crate::geometry::Rect;
use crate::session::DomainKey;
use crate::size_hints::WindowSizeHints;
use crate::world_engine::{WorldEngine, WorldOutcome};
use crate::world_members::MemberState;
use crate::world_presentation::{GroupHideReason, PresentationUnderlay};
use crate::world_report::{
    BorderHideReasonV4, BorderPresentationV4, DetachedRef, HeldWindowRow, NativeObservation,
    NativeOccupancy, NativeWorkspaceFact, PresentationIngressV4, PresentationPagerFrameV4,
    PresentationRowV4, RowDiagnosticKind, ScreenReport, WORLD_CONTRACT_VERSION_V4, WindowFact,
    WorldCommand, WorldReplyV4, WorldReportV4,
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
    }
}

fn ingress(token: &str) -> PresentationIngressV4 {
    // v4 ingress carries only foreground/frame/chord/pager/witness lanes;
    // style sizes live in composed settings (contract 261-272).
    PresentationIngressV4 {
        foreground: token.to_owned(),
        // Legacy bools default false via `..disabled()` (known-false);
        // v4 options carry the same basis as Some(false). `cloaked`
        // renames to `host_hidden`; legacy `shell` has no v4 slot
        // (always false here).
        foreground_minimized: Some(false),
        foreground_maximized: Some(false),
        foreground_fullscreen: Some(false),
        foreground_host_hidden: Some(false),
        foreground_hidden_workspace: Some(false),
        foreground_frame: if token.is_empty() {
            None
        } else {
            Some(rect(0, 0, 40, 90))
        },
        chord_held: true,
        ..PresentationIngressV4::default()
    }
}

/// Production-faithful ingress for a focused surface that is truthfully
/// fullscreen: the adapter-observed foreground flag rides alongside the
/// fact, exactly like the KWin capture sets it from the focused record.
fn ingress_fullscreen(token: &str) -> PresentationIngressV4 {
    PresentationIngressV4 {
        foreground_fullscreen: Some(true),
        ..ingress(token)
    }
}

#[allow(clippy::too_many_arguments)]
fn report(
    request_seq: u64,
    observation_seq: u64,
    windows: Vec<WindowFact>,
    focused: &str,
    command_seq: Option<u64>,
    command: Option<WorldCommand>,
    ingress: PresentationIngressV4,
) -> WorldReportV4 {
    let frames: Vec<PresentationPagerFrameV4> = windows
        .iter()
        .filter_map(|fact| {
            fact.rect.map(|rect| PresentationPagerFrameV4 {
                window: fact.window.clone(),
                live: Some(rect),
            })
        })
        .collect();
    let order: Vec<WindowId> = windows.iter().map(|fact| fact.window.clone()).collect();
    WorldReportV4 {
        contract_version: WORLD_CONTRACT_VERSION_V4,
        adapter_incarnation: "adapter-1".to_owned(),
        core_generation: "gen-1".to_owned(),
        observation_seq,
        request_seq,
        request_id: format!("req-{request_seq}"),
        command_seq,
        command,
        screens: vec![screen("out-a", 0), screen("out-b", 800)],
        held_screens: Vec::new(),
        windows,
        held_windows: Vec::new(),
        closed: vec![],
        native: Vec::new(),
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
        presentation: PresentationRowV4::Valid(PresentationIngressV4 {
            pager_order: order,
            pager_frames: frames,
            ..ingress
        }),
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

fn members() -> Vec<WindowFact> {
    vec![
        fact("win-a", "out-a", 0),
        fact("win-b", "out-a", 100),
        fact("win-c", "out-b", 800),
    ]
}

fn fullscreen_members(focused: &str) -> Vec<WindowFact> {
    members()
        .into_iter()
        .map(|mut fact| {
            if fact.window.0 == focused {
                fact.fullscreen = Some(true);
            }
            fact
        })
        .collect()
}

/// Admitted pair with managed focus latched, like the presentation suite:
/// a second identical report lets managed focus latch behind the newcomer.
fn admitted() -> WorldEngine {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    accepted(
        &mut engine,
        &report(1, 1, members(), "win-a", None, None, ingress("win-a")),
    );
    accepted(
        &mut engine,
        &report(2, 2, members(), "win-a", None, None, ingress("win-a")),
    );
    engine
}

fn border_hidden_suspended(border: &BorderPresentationV4) -> bool {
    // v4 border rows carry width/outsets/witness instead of inner/outer
    // geometry, so the suspension verdict is visible + reason only.
    !border.visible && border.reason == Some(BorderHideReasonV4::Suspended)
}

fn detached_capabilities() -> HostCapabilities {
    HostCapabilities {
        host_owned: true,
        native_sticky: true,
        maximize: true,
        fullscreen: true,
        detached_fullscreen_view: true,
        non_overlay_pager: true,
        ..HostCapabilities::default()
    }
}

fn detached_engine() -> WorldEngine {
    WorldEngine::new_test_bound_with_capabilities("gen-1", "adapter-1", detached_capabilities())
        .expect("generation")
}

/// Retained joins seeded directly, like the detached-selection suite: the
/// accepted-run domain assembly is not a test seam. The ring keeps a
/// trailing empty workspace so trailing lifecycle never mutates it.
fn seed_detached_scene(engine: &mut WorldEngine) {
    engine.world.workspace.mapping.insert(
        "out-a".to_owned(),
        vec!["ws-home".to_owned(), "ws-away".to_owned()],
    );
    engine
        .world
        .workspace
        .mapping
        .insert("out-b".to_owned(), vec!["ws-b".to_owned()]);
    engine
        .world
        .workspace
        .views
        .insert("out-a".to_owned(), "ws-home".to_owned());
    engine
        .world
        .workspace
        .views
        .insert("out-b".to_owned(), "ws-b".to_owned());
    for (output, native, workspace) in [
        ("out-a", "n-home", "ws-home"),
        ("out-a", "n-away", "ws-away"),
        ("out-b", "n-b", "ws-b"),
    ] {
        engine
            .world
            .settlement
            .native_map
            .insert((output.to_owned(), native.to_owned()), workspace.to_owned());
    }
    for (window, output, workspace) in [("win-fs", "out-a", "ws-home"), ("win-c", "out-b", "ws-b")]
    {
        engine.world.workspace.members.insert(
            WindowId(window.to_owned()),
            MemberState {
                home: DomainKey {
                    output: OutputId(output.to_owned()),
                    workspace: WorkspaceId(workspace.to_owned()),
                },
                floating: false,
                minimized: false,
                geometry: None,
            },
        );
    }
}

fn detached_ref(output: &str, surface: &str) -> DetachedRef {
    DetachedRef {
        output: OutputId(output.to_owned()),
        surface: crate::ids::DetachedSurfaceId::parse(surface).expect("detached surface id"),
    }
}

fn detached_window_fact(window: &str, output: &str, surface: &str, x: i32) -> WindowFact {
    WindowFact {
        fullscreen: Some(true),
        native_workspace: NativeWorkspaceFact::Null,
        detached_surface: Some(detached_ref(output, surface)),
        ..fact(window, output, x)
    }
}

fn fullscreen_window_fact(window: &str, output: &str, native: &str, x: i32) -> WindowFact {
    WindowFact {
        fullscreen: Some(true),
        native_workspace: NativeWorkspaceFact::Value(native.to_owned()),
        ..fact(window, output, x)
    }
}

fn native_observation(
    output: &str,
    order: &[&str],
    current: Option<&str>,
    detached: Option<&str>,
) -> NativeObservation {
    NativeObservation {
        output: OutputId(output.to_owned()),
        native_order: order.iter().map(|id| (*id).to_owned()).collect(),
        current_native: current.map(str::to_owned),
        occupancy: order
            .iter()
            .map(|id| NativeOccupancy {
                native: (*id).to_owned(),
                count: None,
            })
            .collect(),
        current_known: true,
        detached_current: detached.map(|surface| detached_ref(output, surface)),
    }
}

/// Drop one lifetime's fresh pager source so the retained frame decides.
fn without_pager_frame(report: &mut WorldReportV4, window: &str) {
    if let PresentationRowV4::Valid(ingress) = &mut report.presentation {
        ingress.pager_order.retain(|id| id.0 != window);
        ingress.pager_frames.retain(|row| row.window.0 != window);
    }
}

/// A capable-connection observation with a detached fullscreen surface on
/// out-a while the ordinary Desktop window on out-b holds focus. `win-fs`
/// keeps a staged pager frame so the miniature exclusion is exercised, not
/// hidden by an adapter omission.
fn detached_output_elsewhere_observation() -> WorldReportV4 {
    let mut pending = report(
        1,
        1,
        vec![
            detached_window_fact("win-fs", "out-a", "fullscreen-396", 0),
            fact("win-c", "out-b", 800),
        ],
        "win-c",
        None,
        None,
        ingress("win-c"),
    );
    pending.native = vec![
        native_observation("out-a", &["n-home", "n-away"], None, Some("fullscreen-396")),
        native_observation("out-b", &["n-b"], Some("n-b"), None),
    ];
    pending
}

/// A focused fullscreen lifetime with no staged fact (an excluded/unmanaged
/// surface) whose truthful ingress names the covered output.
fn unmanaged_fullscreen_observation() -> WorldReportV4 {
    let mut pending = report(
        1,
        1,
        vec![fact("win-fs", "out-a", 0), fact("win-c", "out-b", 800)],
        "win-game",
        None,
        None,
        ingress_fullscreen("win-game"),
    );
    if let PresentationRowV4::Valid(ingress) = &mut pending.presentation {
        ingress.foreground_out = Some(OutputId("out-a".to_owned()));
    }
    pending.native = vec![
        native_observation("out-a", &["n-home", "n-away"], Some("n-home"), None),
        native_observation("out-b", &["n-b"], Some("n-b"), None),
    ];
    pending
}

/// The same capable connection with an ordinary Desktop fullscreen fact: no
/// typed detached current on the focused output.
fn capable_ordinary_observation() -> WorldReportV4 {
    let mut pending = report(
        1,
        1,
        vec![
            fullscreen_window_fact("win-fs", "out-a", "n-home", 0),
            fact("win-c", "out-b", 800),
        ],
        "win-fs",
        None,
        None,
        ingress_fullscreen("win-fs"),
    );
    pending.native = vec![
        native_observation("out-a", &["n-home", "n-away"], Some("n-home"), None),
        native_observation("out-b", &["n-b"], Some("n-b"), None),
    ];
    pending
}

#[test]
fn default_engine_suspends_focused_fullscreen() {
    // v4 suspension is unconditional (contract 1225-1228; world-rendering
    // rejects the opt-in/paused lane): the default engine suspends on
    // truthful-fullscreen inputs.
    let mut engine = admitted();
    let reply = accepted(
        &mut engine,
        &report(
            3,
            3,
            fullscreen_members("win-a"),
            "win-a",
            None,
            None,
            ingress_fullscreen("win-a"),
        ),
    );
    assert_eq!(
        reply.presentation.suspended_output,
        Some(OutputId("out-a".to_owned()))
    );
    assert!(
        border_hidden_suspended(&reply.presentation.border),
        "default engine suspends, got {:?}",
        reply.presentation.border
    );
    assert_eq!(
        reply.presentation.underlay,
        PresentationUnderlay::Hidden {
            base_revision: None,
            reason: GroupHideReason::Suspended,
        }
    );
    assert_eq!(reply.presentation.pager.len(), 1);
    assert_eq!(reply.presentation.pager[0].output, "out-b");
}

#[test]
fn suspends_border_underlay_and_output_pager_only() {
    let mut engine = admitted();
    // Sanity: a non-fullscreen focus publishes no verdict.
    let baseline = accepted(
        &mut engine,
        &report(3, 3, members(), "win-a", None, None, ingress("win-a")),
    );
    assert_eq!(baseline.presentation.suspended_output, None);
    // Baseline border visibility needs a joined witness plus composed
    // settings (R20 anchored border; contract 261-272), so a
    // witness-free visible has no v4 row here.
    assert!(matches!(
        baseline.presentation.underlay,
        PresentationUnderlay::Found(_)
    ));
    assert_eq!(baseline.presentation.pager.len(), 2);

    // The focused surface goes fullscreen on its observed output.
    let reply = accepted(
        &mut engine,
        &report(
            4,
            4,
            fullscreen_members("win-a"),
            "win-a",
            None,
            None,
            ingress_fullscreen("win-a"),
        ),
    );
    assert_eq!(
        reply.presentation.suspended_output,
        Some(OutputId("out-a".to_owned()))
    );
    assert!(
        border_hidden_suspended(&reply.presentation.border),
        "border suspends, got {:?}",
        reply.presentation.border
    );
    assert_eq!(
        reply.presentation.underlay,
        PresentationUnderlay::Hidden {
            base_revision: None,
            reason: GroupHideReason::Suspended,
        }
    );
    // The pager omits the suspended output only; the other output keeps
    // its content instead of publishing a globally empty pager.
    assert_eq!(reply.presentation.pager.len(), 1);
    assert_eq!(reply.presentation.pager[0].output, "out-b");
    assert!(
        !reply.presentation.pager[0].workspaces.is_empty(),
        "the unaffected output keeps pager content"
    );
    // Skew: the unaffected output keeps its member content, not just its
    // workspace rows.
    let painted: Vec<&WindowId> = reply.presentation.pager[0]
        .workspaces
        .iter()
        .flat_map(|workspace| workspace.windows.iter().map(|window| &window.window))
        .collect();
    assert!(
        painted.contains(&&WindowId("win-c".to_owned())),
        "out-b still paints win-c, got {painted:?}"
    );
    // The typed verdict above is the wire verdict: v4 has no full-reply
    // canonical encoder in core, and the key rides exactly once with the
    // single `suspended_output` field.
}

#[test]
fn unmanaged_focused_fullscreen_keeps_capable_ring_without_focus_or_miniatures() {
    // An excluded/unmanaged fullscreen surface has no staged fact, but the
    // truthful ingress names the covered output. On a non-overlay pager
    // host the ring stays selectable with the Desktop current (no detached
    // current) and no focus flag or miniature.
    let mut engine = detached_engine();
    seed_detached_scene(&mut engine);
    let reply = accepted(&mut engine, &unmanaged_fullscreen_observation());
    assert_eq!(
        reply.presentation.suspended_output,
        Some(OutputId("out-a".to_owned()))
    );
    assert!(
        border_hidden_suspended(&reply.presentation.border),
        "border still suspends, got {:?}",
        reply.presentation.border
    );
    assert_eq!(
        reply.presentation.underlay,
        PresentationUnderlay::Hidden {
            base_revision: None,
            reason: GroupHideReason::Suspended,
        }
    );
    let covered = reply
        .presentation
        .pager
        .iter()
        .find(|screen| screen.output == "out-a")
        .expect("a non-overlay pager keeps the covered output ring");
    let rows: Vec<(&str, u32)> = covered
        .workspaces
        .iter()
        .map(|workspace| (workspace.id.as_str(), workspace.ordinal))
        .collect();
    assert_eq!(
        rows,
        vec![("ws-home", 1), ("ws-away", 2)],
        "the suspended output keeps its ring ids and ordinals"
    );
    assert!(
        covered
            .workspaces
            .iter()
            .any(|workspace| workspace.id == "ws-home" && workspace.current),
        "without a detached current the covered Desktop stays current: {:?}",
        covered.workspaces
    );
    assert!(
        covered
            .workspaces
            .iter()
            .all(|workspace| !workspace.contains_focused),
        "a covered ring never carries the focused flag: {:?}",
        covered.workspaces
    );
    assert!(
        covered
            .workspaces
            .iter()
            .all(|workspace| workspace.windows.is_empty()),
        "miniatures stay suspended on the fullscreen output: {:?}",
        covered.workspaces
    );
    let other = reply
        .presentation
        .pager
        .iter()
        .find(|screen| screen.output == "out-b")
        .expect("the other output keeps its pager screen");
    assert!(
        other
            .workspaces
            .iter()
            .any(|workspace| workspace.id == "ws-b" && workspace.current),
        "the other output keeps its Desktop current: {:?}",
        other.workspaces
    );
}

#[test]
fn capability_off_unmanaged_fullscreen_omits_focused_pager_screen() {
    // Parity pin: the same unmanaged fullscreen on a capability-off
    // connection keeps main's output omission, not a zero-current screen.
    let mut engine = admitted();
    let reply = accepted(
        &mut engine,
        &report(
            3,
            3,
            members(),
            "win-game",
            None,
            None,
            PresentationIngressV4 {
                foreground: "win-game".to_owned(),
                foreground_frame: None,
                foreground_fullscreen: Some(true),
                foreground_out: Some(OutputId("out-a".to_owned())),
                ..ingress("win-game")
            },
        ),
    );
    assert_eq!(
        reply.presentation.suspended_output,
        Some(OutputId("out-a".to_owned()))
    );
    assert!(
        border_hidden_suspended(&reply.presentation.border),
        "border suspends, got {:?}",
        reply.presentation.border
    );
    assert_eq!(reply.presentation.pager.len(), 1);
    assert_eq!(reply.presentation.pager[0].output, "out-b");
}

#[test]
fn borderless_fullscreen_keeps_capable_ring_with_desktop_current() {
    // A Desktop-bound borderless fullscreen window has no detached surface;
    // capability alone decides ring retention. The covered Desktop keeps
    // current because no detached current covers it, but never focus flags
    // or miniatures.
    let mut engine = detached_engine();
    seed_detached_scene(&mut engine);
    let reply = accepted(&mut engine, &capable_ordinary_observation());
    assert_eq!(
        reply.presentation.suspended_output,
        Some(OutputId("out-a".to_owned()))
    );
    assert!(
        border_hidden_suspended(&reply.presentation.border),
        "border still suspends, got {:?}",
        reply.presentation.border
    );
    assert_eq!(
        reply.presentation.underlay,
        PresentationUnderlay::Hidden {
            base_revision: None,
            reason: GroupHideReason::Suspended,
        }
    );
    let covered = reply
        .presentation
        .pager
        .iter()
        .find(|screen| screen.output == "out-a")
        .expect("a non-overlay pager keeps the covered output ring");
    assert!(
        covered
            .workspaces
            .iter()
            .any(|workspace| workspace.id == "ws-home" && workspace.current),
        "the covered Desktop stays current without a detached current: {:?}",
        covered.workspaces
    );
    assert!(
        covered
            .workspaces
            .iter()
            .all(|workspace| !workspace.contains_focused),
        "the covered ring never carries the focused flag: {:?}",
        covered.workspaces
    );
    assert!(
        covered
            .workspaces
            .iter()
            .all(|workspace| workspace.windows.is_empty()),
        "miniatures stay suspended on the fullscreen output: {:?}",
        covered.workspaces
    );
    let other = reply
        .presentation
        .pager
        .iter()
        .find(|screen| screen.output == "out-b")
        .expect("the other output keeps its pager screen");
    let painted: Vec<&WindowId> = other
        .workspaces
        .iter()
        .flat_map(|workspace| workspace.windows.iter().map(|window| &window.window))
        .collect();
    assert!(
        painted.contains(&&WindowId("win-c".to_owned())),
        "the other output keeps its content, got {painted:?}"
    );
    assert!(
        other
            .workspaces
            .iter()
            .any(|workspace| workspace.id == "ws-b" && workspace.current),
        "the other output keeps its Desktop current: {:?}",
        other.workspaces
    );
}

#[test]
fn detached_output_keeps_unhighlighted_ring_and_excludes_member_miniature() {
    // out-a sits on a detached fullscreen surface while focus is on out-b's
    // ordinary Desktop: out-a keeps its ring with nothing current, and the
    // detached member never appears as a Desktop miniature even though a
    // staged pager frame exists. out-b keeps its current focused Desktop.
    let mut engine = detached_engine();
    seed_detached_scene(&mut engine);
    let reply = accepted(&mut engine, &detached_output_elsewhere_observation());
    assert_eq!(reply.presentation.suspended_output, None);
    let detached_output = reply
        .presentation
        .pager
        .iter()
        .find(|screen| screen.output == "out-a")
        .expect("the detached output keeps its ring");
    let rows: Vec<(&str, u32)> = detached_output
        .workspaces
        .iter()
        .map(|workspace| (workspace.id.as_str(), workspace.ordinal))
        .collect();
    assert_eq!(rows, vec![("ws-home", 1), ("ws-away", 2)]);
    assert!(
        detached_output
            .workspaces
            .iter()
            .all(|workspace| !workspace.current),
        "a detached current never marks a Desktop current: {:?}",
        detached_output.workspaces
    );
    assert!(
        detached_output
            .workspaces
            .iter()
            .all(|workspace| !workspace.contains_focused),
        "the detached output is not focused: {:?}",
        detached_output.workspaces
    );
    let painted_a: Vec<&WindowId> = detached_output
        .workspaces
        .iter()
        .flat_map(|workspace| workspace.windows.iter().map(|window| &window.window))
        .collect();
    assert!(
        !painted_a.contains(&&WindowId("win-fs".to_owned())),
        "the detached member never becomes a miniature: {painted_a:?}"
    );
    assert!(painted_a.is_empty(), "nothing else lives on out-a");
    let focused = reply
        .presentation
        .pager
        .iter()
        .find(|screen| screen.output == "out-b")
        .expect("the focused ordinary output keeps its screen");
    assert!(
        focused
            .workspaces
            .iter()
            .any(|workspace| workspace.id == "ws-b"
                && workspace.current
                && workspace.contains_focused),
        "out-b keeps its current focused Desktop: {:?}",
        focused.workspaces
    );
    let painted: Vec<&WindowId> = focused
        .workspaces
        .iter()
        .flat_map(|workspace| workspace.windows.iter().map(|window| &window.window))
        .collect();
    assert!(
        painted.contains(&&WindowId("win-c".to_owned())),
        "the focused ordinary output keeps its content, got {painted:?}"
    );
}

#[test]
fn detached_output_suppresses_ordinary_sibling_miniatures() {
    // A detached current covers the whole Desktop even when focus lives on
    // another display: the output keeps its selectable ring and occupancy
    // but paints no miniatures, including an ordinary non-detached sibling
    // whose frame is perfectly readable. The detached member itself is
    // omitted from this observation, so only the native detached current
    // identifies the cover. Unrelated outputs keep content.
    let mut engine = detached_engine();
    seed_detached_scene(&mut engine);
    engine.world.workspace.members.insert(
        WindowId("win-t".to_owned()),
        MemberState {
            home: DomainKey {
                output: OutputId("out-a".to_owned()),
                workspace: WorkspaceId("ws-away".to_owned()),
            },
            floating: false,
            minimized: false,
            geometry: None,
        },
    );
    let mut pending = report(
        1,
        1,
        vec![fact("win-t", "out-a", 330), fact("win-c", "out-b", 800)],
        "win-c",
        None,
        None,
        ingress("win-c"),
    );
    pending.native = vec![
        native_observation("out-a", &["n-home", "n-away"], None, Some("fullscreen-396")),
        native_observation("out-b", &["n-b"], Some("n-b"), None),
    ];
    // The detached member's fact is withheld as a held row: only the native
    // detached current and the retained membership identify it.
    pending.held_windows = vec![HeldWindowRow {
        window: WindowId("win-fs".to_owned()),
        ordinal: 0,
        output: Some(OutputId("out-a".to_owned())),
        has_native_workspace: false,
        diagnostic: None,
        kind: RowDiagnosticKind::InvalidFact,
    }];
    let reply = accepted(&mut engine, &pending);
    assert_eq!(reply.presentation.suspended_output, None);
    let detached_output = reply
        .presentation
        .pager
        .iter()
        .find(|screen| screen.output == "out-a")
        .expect("the detached output keeps its ring");
    let rows: Vec<(&str, bool)> = detached_output
        .workspaces
        .iter()
        .map(|workspace| (workspace.id.as_str(), workspace.occupied))
        .collect();
    assert_eq!(
        rows,
        vec![("ws-home", true), ("ws-away", true), ("ws-1", false)],
        "the ring keeps its member occupancy and trailing spare"
    );
    assert!(
        detached_output
            .workspaces
            .iter()
            .all(|workspace| workspace.windows.is_empty()),
        "a detached current hides every miniature on the output: {:?}",
        detached_output.workspaces
    );
    assert!(
        detached_output
            .workspaces
            .iter()
            .all(|workspace| !workspace.current && !workspace.contains_focused),
        "the detached Desktop stays unhighlighted: {:?}",
        detached_output.workspaces
    );
    let focused = reply
        .presentation
        .pager
        .iter()
        .find(|screen| screen.output == "out-b")
        .expect("the unrelated output keeps its screen");
    let painted: Vec<&WindowId> = focused
        .workspaces
        .iter()
        .flat_map(|workspace| workspace.windows.iter().map(|window| &window.window))
        .collect();
    assert!(
        painted.contains(&&WindowId("win-c".to_owned())),
        "the unrelated output keeps its content, got {painted:?}"
    );
}

#[test]
fn detached_frame_ingress_never_caches_or_leaks_after_cover_clears() {
    // Each observation's fresh pager frame is cached for later omissions.
    // A positively identified detached member must not cache its detached
    // (fullscreen-sized) frame: once the detached current clears, an omitted
    // fresh source would otherwise repaint the stale fullscreen rectangle.
    let mut engine = detached_engine();
    seed_detached_scene(&mut engine);
    let small = rect(0, 0, 40, 90);
    let big = rect(0, 0, 800, 600);
    let seeded_ordinary = accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![fact("win-fs", "out-a", 0), fact("win-c", "out-b", 800)],
            "win-c",
            None,
            None,
            ingress("win-c"),
        ),
    );
    assert_eq!(
        seeded_ordinary
            .presentation
            .pager
            .iter()
            .flat_map(|screen| screen.workspaces.iter())
            .flat_map(|workspace| workspace.windows.iter())
            .find(|window| window.window.0 == "win-fs")
            .map(|window| window.frame),
        Some(small)
    );

    let mut detached = report(
        2,
        2,
        vec![
            WindowFact {
                rect: Some(big),
                ..detached_window_fact("win-fs", "out-a", "fullscreen-396", 0)
            },
            fact("win-c", "out-b", 800),
        ],
        "win-c",
        None,
        None,
        ingress("win-c"),
    );
    detached.native = vec![
        native_observation("out-a", &["n-home", "n-away"], None, Some("fullscreen-396")),
        native_observation("out-b", &["n-b"], Some("n-b"), None),
    ];
    let covered = accepted(&mut engine, &detached);
    let cached = engine
        .world
        .presentation
        .live_v4
        .get(&WindowId("win-fs".to_owned()))
        .copied();
    assert_ne!(
        cached,
        Some(big),
        "detached frame ingress is never cached, got {cached:?}"
    );
    let out_a = covered
        .presentation
        .pager
        .iter()
        .find(|screen| screen.output == "out-a")
        .expect("the detached output keeps its ring");
    assert!(
        out_a
            .workspaces
            .iter()
            .all(|workspace| workspace.windows.is_empty()),
        "the detached cover hides the output's miniatures: {:?}",
        out_a.workspaces
    );

    // Cover clears while the adapter omits this lifetime's fresh source:
    // only the retained ordinary frame may paint.
    let mut cleared = report(
        3,
        3,
        vec![fact("win-fs", "out-a", 0), fact("win-c", "out-b", 800)],
        "win-c",
        None,
        None,
        ingress("win-c"),
    );
    cleared.native = vec![
        native_observation("out-a", &["n-home", "n-away"], Some("n-home"), None),
        native_observation("out-b", &["n-b"], Some("n-b"), None),
    ];
    without_pager_frame(&mut cleared, "win-fs");
    let restored = accepted(&mut engine, &cleared);
    let painted = restored
        .presentation
        .pager
        .iter()
        .find(|screen| screen.output == "out-a")
        .expect("the covered output is a Desktop again")
        .workspaces
        .iter()
        .flat_map(|workspace| workspace.windows.iter())
        .find(|window| window.window.0 == "win-fs")
        .map(|window| window.frame);
    assert_eq!(
        painted,
        Some(small),
        "a stale detached frame must not leak after the cover clears"
    );
}

#[test]
fn capability_off_ordinary_fullscreen_still_omits_focused_pager_screen() {
    // Cross-platform parity: a capability-off connection never receives a
    // typed detached report, only ordinary fullscreen, and keeps omitting
    // the suspended output's screen.
    let mut engine = admitted();
    let reply = accepted(
        &mut engine,
        &report(
            3,
            3,
            fullscreen_members("win-a"),
            "win-a",
            None,
            None,
            ingress_fullscreen("win-a"),
        ),
    );
    assert_eq!(
        reply.presentation.suspended_output,
        Some(OutputId("out-a".to_owned()))
    );
    assert!(
        border_hidden_suspended(&reply.presentation.border),
        "border suspends, got {:?}",
        reply.presentation.border
    );
    assert_eq!(
        reply.presentation.underlay,
        PresentationUnderlay::Hidden {
            base_revision: None,
            reason: GroupHideReason::Suspended,
        }
    );
    assert_eq!(reply.presentation.pager.len(), 1);
    assert_eq!(reply.presentation.pager[0].output, "out-b");
}

#[test]
fn unfocused_fullscreen_never_suspends() {
    let mut engine = admitted();
    // win-a is fullscreen but focus rests on win-b: no suspension.
    let reply = accepted(
        &mut engine,
        &report(
            3,
            3,
            fullscreen_members("win-a"),
            "win-b",
            None,
            None,
            ingress("win-b"),
        ),
    );
    assert_eq!(reply.presentation.suspended_output, None);
    assert_eq!(reply.presentation.pager.len(), 2);
}

#[test]
fn focus_departure_and_fullscreen_exit_restore() {
    let mut engine = admitted();
    let suspended = accepted(
        &mut engine,
        &report(
            3,
            3,
            fullscreen_members("win-a"),
            "win-a",
            None,
            None,
            ingress_fullscreen("win-a"),
        ),
    );
    assert_eq!(
        suspended.presentation.suspended_output,
        Some(OutputId("out-a".to_owned()))
    );
    // Focus departs the fullscreen surface: the verdict clears and the
    // newly focused output publishes normally.
    let departed = accepted(
        &mut engine,
        &report(
            4,
            4,
            fullscreen_members("win-a"),
            "win-b",
            None,
            None,
            ingress("win-b"),
        ),
    );
    assert_eq!(departed.presentation.suspended_output, None);
    assert_eq!(departed.presentation.pager.len(), 2);
    // Focus returns while still fullscreen: suspension resumes.
    let resumed = accepted(
        &mut engine,
        &report(
            5,
            5,
            fullscreen_members("win-a"),
            "win-a",
            None,
            None,
            ingress_fullscreen("win-a"),
        ),
    );
    assert_eq!(
        resumed.presentation.suspended_output,
        Some(OutputId("out-a".to_owned()))
    );
    // The fullscreen flag itself exits: full restoration with no verdict.
    let exited = accepted(
        &mut engine,
        &report(6, 6, members(), "win-a", None, None, ingress("win-a")),
    );
    assert_eq!(exited.presentation.suspended_output, None);
    // Restore visibility likewise needs witness+settings (see baseline
    // note above); no witness-free visible row here.
    assert!(matches!(
        exited.presentation.underlay,
        PresentationUnderlay::Found(_)
    ));
    assert_eq!(exited.presentation.pager.len(), 2);
}

#[test]
fn fullscreen_fact_arriving_before_or_after_focus_suspends() {
    // Flag first, focus second.
    let mut engine = admitted();
    let unfocused = accepted(
        &mut engine,
        &report(
            3,
            3,
            fullscreen_members("win-b"),
            "win-a",
            None,
            None,
            ingress("win-a"),
        ),
    );
    assert_eq!(unfocused.presentation.suspended_output, None);
    let focused = accepted(
        &mut engine,
        &report(
            4,
            4,
            fullscreen_members("win-b"),
            "win-b",
            None,
            None,
            ingress_fullscreen("win-b"),
        ),
    );
    assert_eq!(
        focused.presentation.suspended_output,
        Some(OutputId("out-a".to_owned()))
    );

    // Focus first, flag second (fresh engine, same shape reversed).
    let mut engine = admitted();
    let plain = accepted(
        &mut engine,
        &report(3, 3, members(), "win-b", None, None, ingress("win-b")),
    );
    assert_eq!(plain.presentation.suspended_output, None);
    let flagged = accepted(
        &mut engine,
        &report(
            4,
            4,
            fullscreen_members("win-b"),
            "win-b",
            None,
            None,
            ingress_fullscreen("win-b"),
        ),
    );
    assert_eq!(
        flagged.presentation.suspended_output,
        Some(OutputId("out-a".to_owned()))
    );
}

#[test]
fn window_actions_and_shortcuts_during_suspension() {
    // Window actions and shortcuts keep working during suspension: the
    // focus shortcut still mints effects, the send still retains, the
    // view switch moves the desired view, and member homing is unchanged.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    accepted(
        &mut engine,
        &report(1, 1, members(), "win-a", None, None, ingress("win-a")),
    );
    accepted(
        &mut engine,
        &report(2, 2, members(), "win-a", None, None, ingress("win-a")),
    );
    // Focus effect shortcut under suspension.
    let focused = accepted(
        &mut engine,
        &report(
            3,
            3,
            fullscreen_members("win-a"),
            "win-a",
            Some(7),
            Some(WorldCommand::Focus {
                window: crate::directional::WindowSubject::Window(WindowId("win-b".to_owned())),
                direction: None,
            }),
            ingress_fullscreen("win-a"),
        ),
    );
    // Same-output send of the focused surface under suspension.
    let ring: Vec<String> = engine.logical_ring("out-a").into_iter().collect();
    assert!(ring.len() > 1);
    let sent = accepted(
        &mut engine,
        &report(
            4,
            4,
            fullscreen_members("win-a"),
            "win-a",
            Some(8),
            Some(WorldCommand::Send {
                window: crate::directional::WindowSubject::Window(WindowId("win-a".to_owned())),
                target_output: OutputId("out-a".to_owned()),
                target_workspace: crate::directional::WorkspaceId(ring[1].clone()),
                follow: false,
            }),
            ingress_fullscreen("win-a"),
        ),
    );
    // View switch shortcut under suspension: a real transfer to a
    // non-current workspace on the fullscreen window's own output
    // (out-a), never the current-view no-op fallback.
    let ring_a: Vec<String> = engine.logical_ring("out-a").into_iter().collect();
    let current_a = engine.logical_view("out-a").expect("out-a retains a view");
    let target_a = ring_a
        .iter()
        .find(|id| *id != &current_a)
        .cloned()
        .expect("out-a ring holds a non-current workspace");
    let switched = accepted(
        &mut engine,
        &report(
            5,
            5,
            fullscreen_members("win-a"),
            "win-a",
            Some(9),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: crate::directional::WorkspaceId(target_a.clone()),
            }),
            ingress_fullscreen("win-a"),
        ),
    );
    assert!(
        focused.focus_request.is_some(),
        "focus shortcut still mints"
    );
    assert!(!sent.transfers.is_empty(), "send still retains");
    // Real view transfer on the fullscreen window's output: the desired
    // view actually moves to the selected non-current workspace, and the
    // member homing is unchanged.
    let view_a = switched
        .outputs
        .iter()
        .find(|row| row.output.0 == "out-a")
        .expect("out-a desired view publishes");
    assert_eq!(
        view_a.logical_view.as_deref(),
        Some(target_a.as_str()),
        "switch moves the desired view off the current workspace"
    );
    let win_a = switched
        .windows
        .iter()
        .find(|row| row.lifetime.0 == "win-a")
        .expect("win-a row publishes");
    assert_eq!(
        sent.windows
            .iter()
            .find(|row| row.lifetime.0 == "win-a")
            .expect("win-a row publishes")
            .output,
        win_a.output,
        "member output unchanged"
    );
    assert_eq!(
        sent.windows
            .iter()
            .find(|row| row.lifetime.0 == "win-a")
            .expect("win-a row publishes")
            .workspace,
        win_a.workspace,
        "member workspace unchanged"
    );
    // Suspension is unconditional (contract 1225-1228) and carries no
    // actuation of its own: only the presentation verdict suspends.
}

#[test]
fn missing_focused_lifetime_invents_no_verdict() {
    // A focused lifetime with no WindowFact but a truthful fullscreen
    // foreground flag: no output verdict is invented, the existing
    // fullscreen hides still apply, and every other output is retained.
    // No new inference or semantics: the verdict needs a staged fact.
    let mut engine = admitted();
    let reply = accepted(
        &mut engine,
        &report(
            3,
            3,
            members(),
            "ghost",
            None,
            None,
            PresentationIngressV4 {
                foreground: "ghost".to_owned(),
                foreground_frame: None,
                foreground_fullscreen: Some(true),
                ..ingress("ghost")
            },
        ),
    );
    assert_eq!(
        reply.presentation.suspended_output, None,
        "no staged fact, no verdict"
    );
    assert_eq!(
        reply.presentation.border.reason,
        Some(BorderHideReasonV4::Fullscreen),
        "existing fullscreen hide applies"
    );
    assert_eq!(
        reply.presentation.underlay,
        PresentationUnderlay::Hidden {
            base_revision: None,
            reason: GroupHideReason::Fullscreen,
        },
        "existing fullscreen hide applies"
    );
    assert_eq!(reply.presentation.pager.len(), 2, "other outputs retained");
    // No verdict on the typed reply; wire omission lives in the protocol
    // crate (no v4 canonical encoder in core).
}

#[test]
fn empty_focus_and_non_fullscreen_focus_carry_no_verdict() {
    let mut engine = admitted();
    // Empty focus: no verdict even with a truthful fullscreen flag on an
    // unrelated ingress foreground.
    let empty = accepted(
        &mut engine,
        &report(
            3,
            3,
            members(),
            "",
            None,
            None,
            PresentationIngressV4 {
                foreground: "win-a".to_owned(),
                foreground_frame: Some(rect(0, 0, 40, 90)),
                foreground_fullscreen: Some(true),
                ..ingress("win-a")
            },
        ),
    );
    assert_eq!(empty.presentation.suspended_output, None);
    // Non-fullscreen focused fact: no verdict.
    let plain = accepted(
        &mut engine,
        &report(4, 4, members(), "win-a", None, None, ingress("win-a")),
    );
    assert_eq!(plain.presentation.suspended_output, None);
    assert_eq!(plain.presentation.pager.len(), 2);
}

#[test]
fn other_output_foreground_shapes_match_unsuspended_publication() {
    let mut engine = admitted();
    let suspended = accepted(
        &mut engine,
        &report(
            3,
            3,
            fullscreen_members("win-a"),
            "win-a",
            None,
            None,
            ingress("win-c"),
        ),
    );
    assert_eq!(
        suspended.presentation.suspended_output,
        Some(OutputId("out-a".to_owned()))
    );
    // Witness-free visible has no v4 row (see baseline note); the verdict
    // suspends only the focused output, so the pager keeps the other
    // output with its content.
    assert_eq!(suspended.presentation.pager.len(), 1);
    assert_eq!(suspended.presentation.pager[0].output, "out-b");
    assert!(
        !suspended.presentation.pager[0].workspaces.is_empty(),
        "the unaffected output keeps pager content"
    );
}

#[test]
fn default_constructor_publication_bytes_stay_stable() {
    // The same non-fullscreen stream publishes identically on repeat runs
    // and carries no suspension verdict. Legacy pinned canonical wire
    // bytes; v4 has no full-reply canonical encoder in core, so the port
    // pins typed-reply equality (the canonical wire is a deterministic
    // function of the typed reply).
    let run = || {
        let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
        let first = accepted(
            &mut engine,
            &report(1, 1, members(), "win-a", None, None, ingress("win-a")),
        );
        let second = accepted(
            &mut engine,
            &report(2, 2, members(), "win-a", None, None, ingress("win-a")),
        );
        (first, second)
    };
    let (first_a, second_a) = run();
    let (first_b, second_b) = run();
    assert_eq!(first_b, first_a);
    assert_eq!(second_b, second_a);
    assert_eq!(second_a.presentation.suspended_output, None);
    assert_eq!(second_b.presentation.suspended_output, None);
}
