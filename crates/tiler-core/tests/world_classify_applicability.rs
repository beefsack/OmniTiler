//! Supported-null applicability narrowing (contract 468-482): a
//! supported-but-null input holds ONLY the dependent predicate. Real-engine
//! coverage through `WorldEngine` (not the predicate enum alone):
//! - A: supported-null and known-true `shellSurface` keep ordinary tile
//!   membership and fit; the border signal fails closed (hidden, shell).
//!   Known-false and declared-unavailable values have no shell effect, and
//!   `Desktop`/`Dock` kinds exclude regardless of unknown fields.
//! - B: recognized float origins (dialog/sheet kind, known modal) keep
//!   float membership when the layer is null and the irrelevant
//!   transient/modal counterpart is null.
//! - Guards: unknown own pid still holds; a known-unowned `Dialog` is an
//!   ordinary float member and remaining TBD nonordinary kind holds are
//!   unchanged; utility/splash float as ordinary members with safety gates
//!   retained; PiP title/class alone tiles while ordinary float facts float;
//!   already-tiled infeasible min-hint raises and geometry drift retain
//!   authoritative allocations.

use tiler_core::connection::{FactName, HostCapabilities};
use tiler_core::directional::{OutputId, WindowId};
use tiler_core::geometry::Rect;
use tiler_core::size_hints::WindowSizeHints;
use tiler_core::world_engine::WorldEngine;
use tiler_core::world_report::{
    ActivationPolicy, BorderHideReasonV4, PresentationIngressV4, PresentationRowV4, ScopeAuthority,
    ScreenReport, VisibilityFact, WORLD_CONTRACT_VERSION, WindowFact, WindowType, WorldReplyV4,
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
        identity: tiler_core::world_report::OutputIdentity::unknown(),
    }
}

fn healthy(window: &str) -> WindowFact {
    WindowFact {
        window: WindowId(window.to_owned()),
        output: Some(OutputId("out-a".to_owned())),
        rect: Some(rect(0, 0, 400, 560)),
        fullscreen: Some(false),
        maximized: Some(false),
        sticky: Some(false),
        hints: Some(WindowSizeHints::none()),
        minimized: Some(false),
        native_workspace: tiler_core::world_report::NativeWorkspaceFact::Omitted,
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
        executable: Some("c:\\synthetic\\example.exe".to_owned()),
        process_id: Some("pid-foreign".to_owned()),
        class: Some("Synthetic".to_owned()),
        title: None,
        window_type: Some(WindowType::Normal),
        activation_policy: Some(ActivationPolicy::Regular),
        layer: Some(0),
        shell_surface: Some(false),
        fullscreen_owner: None,
        fullscreen_exitable: None,
        suppression_available: None,
        visibility: VisibilityFact {
            visible: Some(true),
            suppression_owned: None,
        },
        detached_surface: None,
        home_seed: None,
    }
}

fn report(
    request_seq: u64,
    observation_seq: u64,
    windows: Vec<WindowFact>,
    presentation: PresentationIngressV4,
) -> WorldReportV4 {
    WorldReportV4 {
        contract_version: WORLD_CONTRACT_VERSION,
        adapter_incarnation: "adapter-1".to_owned(),
        core_generation: "gen-1".to_owned(),
        observation_seq,
        request_seq,
        request_id: format!("req-{request_seq}"),
        command_seq: None,
        command: None,
        screens: vec![screen("out-a", 0)],
        held_screens: Vec::new(),
        windows,
        held_windows: Vec::new(),
        closed: vec![],
        native: vec![],
        held_native: Vec::new(),
        focused_global: String::new(),
        foreground_known: false,
        action_foreground: None,
        action_cached: None,
        action_outputs: Vec::new(),
        primary_output: None,
        inventory_complete: true,
        gesture_barrier: false,
        gesture: None,
        cursor: None,
        cursor_hit: None,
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
        presentation: PresentationRowV4::Valid(presentation),
        intent_records: Vec::new(),
        renderer_input: None,
        pointer_activity: None,
        warp_spent: None,
    }
}

#[path = "support/allow_gate.rs"]
mod allow_gate;
use allow_gate::TestGate;

fn accepted(engine: &mut WorldEngine, report: &WorldReportV4) -> WorldReplyV4 {
    match engine
        .handle_report_with_gate_and_prepare(report, &[], &TestGate, |_| {
            Ok::<(), std::convert::Infallible>(())
        })
        .unwrap_or_else(|e| match e {})
        .outcome
    {
        tiler_core::world_engine::WorldOutcome::Accepted(reply) => reply,
        other => panic!("expected accepted, got {other:?}"),
    }
}

fn row_of<'a>(reply: &'a WorldReplyV4, window: &str) -> &'a tiler_core::world_report::WindowDesire {
    reply
        .windows
        .iter()
        .find(|row| row.lifetime.0 == window)
        .unwrap_or_else(|| panic!("missing row {window}"))
}

fn foreground_presentation(window: &str) -> PresentationIngressV4 {
    // v4 ingress carries only the foreground lanes; style sizes live in
    // composed settings (contract 261-272).
    PresentationIngressV4 {
        foreground: window.to_owned(),
        foreground_minimized: Some(false),
        foreground_maximized: Some(false),
        foreground_fullscreen: Some(false),
        foreground_host_hidden: Some(false),
        foreground_hidden_workspace: Some(false),
        foreground_frame: Some(rect(0, 0, 400, 560)),
        chord_held: false,
        ..PresentationIngressV4::default()
    }
}

#[test]
fn supported_null_shell_surface_tiles_with_hidden_border() {
    // Supported-null `shellSurface` suppresses only the border: ordinary
    // tile membership and fit proceed next to the healthy sibling.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let mut target = healthy("win-shell-null");
    target.shell_surface = None;
    let sibling = healthy("win-control");
    let reply = accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![target.clone(), sibling],
            PresentationIngressV4::default(),
        ),
    );
    for win in ["win-shell-null", "win-control"] {
        let row = row_of(&reply, win);
        assert_eq!(
            row.membership_authority,
            ScopeAuthority::Controlled,
            "{win}"
        );
        assert!(!row.floating, "{win}");
        assert!(row.allocation.is_some(), "{win}: tiled, got {row:?}");
    }
    let hidden = accepted(
        &mut engine,
        &report(
            2,
            2,
            vec![target, healthy("win-control")],
            foreground_presentation("win-shell-null"),
        ),
    );
    assert!(!hidden.presentation.border.visible);
    assert_eq!(
        hidden.presentation.border.reason,
        Some(BorderHideReasonV4::Shell)
    );
    // Identical synthetic native metadata, only `shellSurface` differs:
    // neither window is excluded or floated by resemblance, and only the
    // known-true surface loses its border to the shell reason.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let mut shared_false = healthy("win-shared-false");
    shared_false.class = Some("Synthetic.SharedSurface".to_owned());
    shared_false.executable = Some("c:\\synthetic\\shared.exe".to_owned());
    shared_false.title = Some("Synthetic Shared".to_owned());
    let mut shared_true = healthy("win-shared-true");
    shared_true.class = Some("Synthetic.SharedSurface".to_owned());
    shared_true.executable = Some("c:\\synthetic\\shared.exe".to_owned());
    shared_true.title = Some("Synthetic Shared".to_owned());
    shared_true.shell_surface = Some(true);
    let reply = accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![shared_false.clone(), shared_true.clone()],
            PresentationIngressV4::default(),
        ),
    );
    for win in ["win-shared-false", "win-shared-true"] {
        let row = row_of(&reply, win);
        assert_eq!(
            row.membership_authority,
            ScopeAuthority::Controlled,
            "{win}"
        );
        assert!(!row.floating, "{win}");
        assert!(row.allocation.is_some(), "{win}: tiled, got {row:?}");
    }
    let shelled = accepted(
        &mut engine,
        &report(
            2,
            2,
            vec![shared_false.clone(), shared_true.clone()],
            foreground_presentation("win-shared-true"),
        ),
    );
    assert!(!shelled.presentation.border.visible);
    assert_eq!(
        shelled.presentation.border.reason,
        Some(BorderHideReasonV4::Shell)
    );
    // Known-false has no shell effect: hidden here only for lack of a
    // joined witness (reason `None`, never `Shell`). The positive
    // visible border lives in world_presentation_v4_tests.
    let unshelled = accepted(
        &mut engine,
        &report(
            3,
            3,
            vec![shared_false, shared_true],
            foreground_presentation("win-shared-false"),
        ),
    );
    assert!(!unshelled.presentation.border.visible);
    assert_eq!(unshelled.presentation.border.reason, None);
    // Declared-unavailable `shellSurface` (null) likewise has no shell
    // effect and never holds membership.
    let mut engine = WorldEngine::new_test_bound_with_capabilities(
        "gen-1",
        "adapter-1",
        HostCapabilities {
            native_sticky: true,
            maximize: true,
            unavailable_facts: vec![FactName::ShellSurface],
            ..HostCapabilities::default()
        },
    )
    .expect("generation");
    let mut unavailable = healthy("win-shell-unavailable");
    unavailable.shell_surface = None;
    let mut control = healthy("win-control");
    control.shell_surface = None;
    let reply = accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![unavailable.clone(), control.clone()],
            PresentationIngressV4::default(),
        ),
    );
    for win in ["win-shell-unavailable", "win-control"] {
        let row = row_of(&reply, win);
        assert_eq!(
            row.membership_authority,
            ScopeAuthority::Controlled,
            "{win}"
        );
        assert!(row.allocation.is_some(), "{win}: tiled, got {row:?}");
    }
    let reply = accepted(
        &mut engine,
        &report(
            2,
            2,
            vec![unavailable, control],
            foreground_presentation("win-shell-unavailable"),
        ),
    );
    assert!(!reply.presentation.border.visible);
    assert_eq!(reply.presentation.border.reason, None);
}

#[test]
fn desktop_and_dock_exclude_over_unknown_fields_and_suppress_border() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    // Supported-null fields that would otherwise hold (managed, process
    // identity, activation policy, layer, transient) cannot soften the
    // kind exclusion; known-false `shellSurface` cannot restore the border.
    let mut desktop = healthy("win-desktop");
    desktop.window_type = Some(WindowType::Desktop);
    desktop.shell_surface = Some(false);
    desktop.managed = None;
    desktop.process_id = None;
    desktop.class = None;
    desktop.activation_policy = None;
    desktop.layer = None;
    desktop.transient = None;
    let mut dock = healthy("win-dock");
    dock.window_type = Some(WindowType::Dock);
    dock.shell_surface = None;
    dock.privileged = None;
    dock.hints = None;
    let reply = accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![desktop.clone(), dock.clone(), healthy("win-control")],
            PresentationIngressV4::default(),
        ),
    );
    assert!(
        reply.diagnostics.is_empty(),
        "no refusal: {:?}",
        reply.diagnostics
    );
    for win in ["win-desktop", "win-dock"] {
        for row in reply.windows.iter().filter(|row| row.lifetime.0 == win) {
            assert_ne!(
                row.membership_authority,
                ScopeAuthority::Controlled,
                "{win} never controlled, got {row:?}"
            );
            assert_eq!(row.allocation, None, "{win}: no geometry, got {row:?}");
        }
    }
    let control = row_of(&reply, "win-control");
    assert_eq!(control.membership_authority, ScopeAuthority::Controlled);
    assert!(control.allocation.is_some());
    for (seq, win) in [(2, "win-desktop"), (3, "win-dock")] {
        let reply = accepted(
            &mut engine,
            &report(
                seq,
                seq,
                vec![desktop.clone(), dock.clone(), healthy("win-control")],
                foreground_presentation(win),
            ),
        );
        assert!(!reply.presentation.border.visible, "{win}");
        assert_eq!(
            reply.presentation.border.reason,
            Some(BorderHideReasonV4::Shell),
            "{win}"
        );
    }
}

#[test]
fn float_origin_survives_unknown_layer_and_irrelevant_transient() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    // Dialog kind proves float: null transient and null layer are
    // irrelevant to the float verdict.
    let mut dialog = healthy("win-dialog");
    dialog.window_type = Some(WindowType::Dialog);
    dialog.transient = None;
    dialog.layer = None;
    // Known modal proves float: null transient and null layer are
    // irrelevant to the float verdict.
    let mut modal = healthy("win-modal");
    modal.modal = Some(true);
    modal.transient = None;
    modal.layer = None;
    let reply = accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![dialog, modal, healthy("win-control")],
            PresentationIngressV4::default(),
        ),
    );
    for win in ["win-dialog", "win-modal"] {
        let row = row_of(&reply, win);
        assert!(row.floating, "{win}: stays a float member, got {row:?}");
        assert_eq!(row.allocation, None, "{win}: no tile geometry");
    }
    let control = row_of(&reply, "win-control");
    assert_eq!(control.membership_authority, ScopeAuthority::Controlled);
    assert!(!control.floating);
    assert!(control.allocation.is_some());
}

#[test]
fn unknown_own_pid_holds_but_unowned_dialog_floats() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    // Supported-but-unreadable process identity holds on its own; the
    // fixture's neutral class/executable text carries no authority.
    let mut unknown_own = healthy("win-unknown-own");
    unknown_own.process_id = None;
    // A known-unowned `Dialog` floats uniformly in core, even with a
    // null class: no class value excludes or holds it.
    let mut dialog = healthy("win-dialog-unowned");
    dialog.window_type = Some(WindowType::Dialog);
    dialog.owned = Some(false);
    dialog.class = None;
    // Remaining nonordinary kinds (e.g. menu) stay in the TBD hold.
    let mut menu = healthy("win-menu");
    menu.window_type = Some(WindowType::Menu);
    let reply = accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![unknown_own, dialog, menu, healthy("win-control")],
            PresentationIngressV4::default(),
        ),
    );
    // Held newcomers publish no controlled membership and no managed
    // geometry (a retained member would publish a Hold row; a newcomer
    // has no home to retain).
    assert!(
        reply.diagnostics.is_empty(),
        "no refusal: {:?}",
        reply.diagnostics
    );
    for win in ["win-unknown-own", "win-menu"] {
        for row in reply.windows.iter().filter(|row| row.lifetime.0 == win) {
            assert_ne!(
                row.membership_authority,
                ScopeAuthority::Controlled,
                "{win} never controlled, got {row:?}"
            );
            assert_eq!(row.allocation, None, "{win}: no geometry, got {row:?}");
        }
    }
    let dialog = row_of(&reply, "win-dialog-unowned");
    assert_eq!(
        dialog.membership_authority,
        ScopeAuthority::Untouched,
        "unowned dialog is an ordinary float member, got {dialog:?}"
    );
    assert!(dialog.floating, "dialog: floats, got {dialog:?}");
    assert_eq!(dialog.allocation, None, "dialog: no tile geometry");
    let control = row_of(&reply, "win-control");
    assert_eq!(control.membership_authority, ScopeAuthority::Controlled);
    assert!(control.allocation.is_some());
}

#[test]
fn utility_and_splash_float_as_ordinary_members_including_nullable_unrelated_facts() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let mut utility = healthy("win-utility");
    utility.window_type = Some(WindowType::Utility);
    utility.transient = None;
    utility.modal = None;
    utility.layer = None;
    utility.hints = None;
    utility.executable = None;
    utility.title = None;
    utility.role = None;

    let mut splash = healthy("win-splash");
    splash.window_type = Some(WindowType::Splash);
    splash.transient = None;
    splash.modal = None;
    splash.layer = None;
    splash.hints = None;
    splash.executable = None;
    splash.title = None;
    splash.role = None;

    let reply = accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![utility, splash, healthy("win-control")],
            PresentationIngressV4::default(),
        ),
    );
    for win in ["win-utility", "win-splash"] {
        let row = row_of(&reply, win);
        assert_eq!(
            row.membership_authority,
            ScopeAuthority::Untouched,
            "{win}: ordinary float member keeps untouched membership authority, got {row:?}"
        );
        assert_eq!(
            row.frame_authority,
            ScopeAuthority::Untouched,
            "{win}: ordinary float member keeps untouched frame authority, got {row:?}"
        );
        assert!(row.floating, "{win}: must float, got {row:?}");
        assert_eq!(
            row.float_origin, None,
            "{win}: ordinary float, not fixed-auto"
        );
        assert_eq!(row.allocation, None, "{win}: no tile geometry");
    }
    let control = row_of(&reply, "win-control");
    assert_eq!(control.membership_authority, ScopeAuthority::Controlled);
    assert!(!control.floating);
    assert!(control.allocation.is_some());
}

#[test]
fn utility_and_splash_retain_safety_owned_and_tool_window_gates() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let mut owned_utility = healthy("win-owned-utility");
    owned_utility.window_type = Some(WindowType::Utility);
    owned_utility.owned = Some(true);

    let mut tool_splash = healthy("win-tool-splash");
    tool_splash.window_type = Some(WindowType::Splash);
    tool_splash.tool_window = Some(true);

    let mut priv_utility = healthy("win-priv-utility");
    priv_utility.window_type = Some(WindowType::Utility);
    priv_utility.privileged = Some(true);

    let mut unmanaged_splash = healthy("win-unmanaged-splash");
    unmanaged_splash.window_type = Some(WindowType::Splash);
    unmanaged_splash.managed = Some(false);

    let mut null_owned_utility = healthy("win-null-owned-utility");
    null_owned_utility.window_type = Some(WindowType::Utility);
    null_owned_utility.owned = None;

    let reply = accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![
                owned_utility,
                tool_splash,
                priv_utility,
                unmanaged_splash,
                null_owned_utility,
                healthy("win-control"),
            ],
            PresentationIngressV4::default(),
        ),
    );
    for win in [
        "win-owned-utility",
        "win-tool-splash",
        "win-priv-utility",
        "win-unmanaged-splash",
        "win-null-owned-utility",
    ] {
        for row in reply.windows.iter().filter(|row| row.lifetime.0 == win) {
            assert_ne!(
                row.membership_authority,
                ScopeAuthority::Controlled,
                "{win} must not gain controlled membership, got {row:?}"
            );
            assert!(!row.floating, "{win} must not float, got {row:?}");
            assert_eq!(row.allocation, None, "{win}: no geometry, got {row:?}");
        }
    }
    let control = row_of(&reply, "win-control");
    assert_eq!(control.membership_authority, ScopeAuthority::Controlled);
    assert!(control.allocation.is_some());
}

#[test]
fn pip_title_and_class_alone_tile_while_ordinary_float_facts_float() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    // PiP-like title, class, and keepAbove alone on a Normal window do not float.
    let mut pip_normal = healthy("win-pip-normal");
    pip_normal.title = Some("Picture-in-Picture".to_owned());
    pip_normal.class = Some("PictureInPicture".to_owned());
    pip_normal.above = Some(true);

    // Same PiP metadata with a positive ordinary float fact (transient, modal,
    // or utility kind) floats via the ordinary fact.
    let mut pip_transient = healthy("win-pip-transient");
    pip_transient.title = Some("Picture-in-Picture".to_owned());
    pip_transient.class = Some("PictureInPicture".to_owned());
    pip_transient.transient = Some(true);

    let mut pip_utility = healthy("win-pip-utility");
    pip_utility.title = Some("Picture-in-Picture".to_owned());
    pip_utility.class = Some("PictureInPicture".to_owned());
    pip_utility.window_type = Some(WindowType::Utility);

    let reply = accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![pip_normal, pip_transient, pip_utility],
            PresentationIngressV4::default(),
        ),
    );
    let normal_row = row_of(&reply, "win-pip-normal");
    assert_eq!(normal_row.membership_authority, ScopeAuthority::Controlled);
    assert!(!normal_row.floating, "PiP metadata alone must not float");
    assert!(normal_row.allocation.is_some());

    for win in ["win-pip-transient", "win-pip-utility"] {
        let row = row_of(&reply, win);
        assert_eq!(
            row.membership_authority,
            ScopeAuthority::Untouched,
            "{win}: ordinary float member keeps untouched membership authority, got {row:?}"
        );
        assert_eq!(
            row.frame_authority,
            ScopeAuthority::Untouched,
            "{win}: ordinary float member keeps untouched frame authority, got {row:?}"
        );
        assert!(row.floating, "{win} must float via ordinary float facts");
        assert_eq!(row.float_origin, None);
        assert_eq!(row.allocation, None);
    }
}

#[test]
fn already_tiled_infeasible_min_raise_and_geometry_drift_retain_allocations() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let r1 = accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![healthy("win-a"), healthy("win-b")],
            PresentationIngressV4::default(),
        ),
    );
    let alloc_a1 = row_of(&r1, "win-a").allocation.expect("win-a tiled");
    let alloc_b1 = row_of(&r1, "win-b").allocation.expect("win-b tiled");

    // Runtime infeasible non-fixed minimum-hint raise + app resize geometry
    // drift on win-b: retains authoritative allocations with no eviction, no
    // reflow, and no float.
    let mut raised_b = healthy("win-b");
    raised_b.hints = Some(WindowSizeHints {
        min_w: Some(900),
        min_h: Some(700),
        max_w: None,
        max_h: None,
    });
    raised_b.rect = Some(rect(0, 0, 900, 700));
    let r2 = accepted(
        &mut engine,
        &report(
            2,
            2,
            vec![healthy("win-a"), raised_b],
            PresentationIngressV4::default(),
        ),
    );
    let row_a2 = row_of(&r2, "win-a");
    let row_b2 = row_of(&r2, "win-b");
    assert_eq!(row_a2.membership_authority, ScopeAuthority::Controlled);
    assert_eq!(row_b2.membership_authority, ScopeAuthority::Controlled);
    assert!(!row_a2.floating);
    assert!(!row_b2.floating);
    assert_eq!(row_a2.allocation, Some(alloc_a1));
    assert_eq!(row_b2.allocation, Some(alloc_b1));

    // Prior fixed-size admission decision for already-tiled win-b stays
    // unchanged even if win-b later reports equal min/max hints.
    let mut fixed_b = healthy("win-b");
    fixed_b.hints = Some(WindowSizeHints {
        min_w: Some(400),
        min_h: Some(400),
        max_w: Some(400),
        max_h: Some(400),
    });
    let r3 = accepted(
        &mut engine,
        &report(
            3,
            3,
            vec![healthy("win-a"), fixed_b],
            PresentationIngressV4::default(),
        ),
    );
    let row_b3 = row_of(&r3, "win-b");
    assert_eq!(row_b3.membership_authority, ScopeAuthority::Controlled);
    assert!(!row_b3.floating, "retained tiled stays tiled");
    assert_eq!(row_b3.float_origin, None, "no fixed-size float admission");
    assert!(row_b3.allocation.is_some(), "win-b remains tiled");
}
