//! Press-order FIFO: pure cut splitting plus offline integration over
//! [`super::fifo::dispatch_fifo`] with seam-fed observation/foreground.
//! Assertions ride core-visible evidence (command sequence allocation,
//! the test-only apply counter, owner-log settles), never the live
//! foreground the finish paths verify against through FFI.

use super::rmax03_adapter_tests::test_state;
use super::{MonitorArea, ObservedTarget, ObservedWindow};
use crate::snapkey::{
    LaunchKind, PressStamp, QueuedIntent, QueuedLaunchIntent, QueuedSnapEvent,
    QueuedWorkspaceHistoryIntent, QueuedWorkspaceIntent, QueuedWorkspaceTilingIntent, SnapEdge,
    SnapOp, SnapOrigin, WorkspaceHistoryOp, WorkspaceOp,
};
use tiler_core::geometry::Rect;
use tiler_core::world_report::{StateProperty, TilingMode};

fn stamp(hwnd: u64, epoch: u64) -> PressStamp {
    PressStamp { hwnd, epoch }
}

fn focus_intent(stamp: PressStamp) -> QueuedSnapEvent {
    QueuedSnapEvent::Intent(QueuedIntent {
        op: SnapOp::Focus,
        direction: tiler_core::directional::Direction::Right,
        edge: SnapEdge::Down,
        origin: None,
        consumed: true,
        announce: true,
        stamp,
        tick: std::time::Instant::now(),
    })
}

fn select_intent(index: u8, stamp: PressStamp) -> QueuedSnapEvent {
    QueuedSnapEvent::Workspace(QueuedWorkspaceIntent {
        op: WorkspaceOp::Select,
        index,
        follow: true,
        edge: SnapEdge::Down,
        origin: None,
        consumed: true,
        announce: true,
        stamp,
        tick: std::time::Instant::now(),
    })
}

fn cut_sizes(events: Vec<QueuedSnapEvent>, drained: bool, singleton: bool) -> Vec<usize> {
    super::fifo::split_cuts(events, drained, singleton)
        .iter()
        .map(Vec::len)
        .collect()
}

#[test]
fn fifo_split_merges_only_identical_nonzero_stamps() {
    let s = stamp(101, 0);
    assert_eq!(
        cut_sizes(vec![focus_intent(s), focus_intent(s)], false, false),
        vec![2],
        "same nonzero stamp merges across different origins"
    );
    assert_eq!(
        cut_sizes(
            vec![focus_intent(stamp(101, 0)), focus_intent(stamp(102, 0))],
            false,
            false
        ),
        vec![1, 1],
        "different foreground HWND splits"
    );
    assert_eq!(
        cut_sizes(
            vec![focus_intent(stamp(0, 0)), focus_intent(stamp(0, 0))],
            false,
            false
        ),
        vec![1, 1],
        "zero stamp never merges"
    );
    assert_eq!(
        cut_sizes(
            vec![focus_intent(stamp(101, 0)), focus_intent(stamp(101, 1))],
            false,
            false
        ),
        vec![1, 1],
        "break epoch splits"
    );
    assert_eq!(
        cut_sizes(vec![focus_intent(s), focus_intent(s)], true, false),
        vec![1, 1],
        "drained foreground splits"
    );
    assert_eq!(
        cut_sizes(vec![focus_intent(s), focus_intent(s)], false, true),
        vec![1, 1],
        "singleton mode splits"
    );
}

#[test]
fn fifo_split_caps_cuts_at_128_commands() {
    let s = stamp(101, 0);
    let events: Vec<QueuedSnapEvent> = (0..130).map(|_| focus_intent(s)).collect();
    assert_eq!(cut_sizes(events, false, false), vec![128, 2]);
}

fn plain_facts() -> crate::tiling::WindowFacts {
    crate::tiling::WindowFacts {
        visible: true,
        minimized: false,
        maximized: false,
        cloaked: false,
        elevated: false,
        shell_kind: crate::tiling::ShellKind::Clear,
        tool_window: false,
        owned: false,
        captionless_fullscreen: false,
        no_activate: false,
        topmost: false,
        dialog: false,
    }
}

fn fifo_me() -> crate::model::ProcessIdentity {
    crate::model::ProcessIdentity {
        pid: 4242,
        process_creation: "test-creation".to_owned(),
        user_sid: "S-1-5-test".to_owned(),
        session_id: 1,
        exe_path: "test.exe".to_owned(),
    }
}

fn fifo_area() -> MonitorArea {
    MonitorArea {
        device: "DEV1".to_owned(),
        work: Rect {
            x: 0,
            y: 0,
            w: 1600,
            h: 400,
        },
        full: Rect {
            x: 0,
            y: 0,
            w: 1600,
            h: 440,
        },
        dpi: 96,
    }
}

fn fifo_seed_member(
    state: &mut super::TileLoop,
    me: &crate::model::ProcessIdentity,
    hwnd: u64,
    token: &str,
    pid: u32,
    creation: &str,
) {
    let member = crate::native_guards::WindowKey {
        hwnd,
        pid,
        creation: creation.to_owned(),
    };
    state.member_tokens.insert(member.clone(), token.to_owned());
    state.member_identity.insert(
        member.clone(),
        crate::model::ProcessIdentity {
            pid,
            process_creation: creation.to_owned(),
            user_sid: me.user_sid.clone(),
            session_id: me.session_id,
            exe_path: me.exe_path.clone(),
        },
    );
    state
        .member_tags
        .insert(member.clone(), format!("tag-{hwnd}"));
    super::inject_pending_tag(hwnd, Some(format!("tag-{hwnd}")));
    crate::product_hide::sys::fake::register(
        hwnd,
        crate::product_hide::sys::fake::FakeWindow {
            pid,
            process: crate::model::ProcessIdentity {
                pid,
                process_creation: creation.to_owned(),
                user_sid: me.user_sid.clone(),
                session_id: me.session_id,
                exe_path: me.exe_path.clone(),
            },
            nonce: None,
            member_tag: Some(format!("tag-{hwnd}")),
            visible: true,
            iconic: false,
            maximized: false,
            alive: true,
            post_ok: true,
            defer: false,
        },
    );
    state.hint_logged.insert(
        token.to_owned(),
        tiler_core::size_hints::WindowSizeHints::none(),
    );
    let out = state.output_token("DEV1");
    let ws = state.active_view(&out).unwrap_or_else(|| "1".to_owned());
    state
        .applied_homing
        .insert(token.to_owned(), (out.clone(), ws.clone()));
    state.applied_views.insert(out, ws);
}

fn fifo_observed(
    me: &crate::model::ProcessIdentity,
    hwnd: u64,
    token: &str,
    pid: u32,
    creation: &str,
    x: i32,
) -> ObservedWindow {
    let visible = Rect {
        x,
        y: 10,
        w: 200,
        h: 200,
    };
    let outer = Rect {
        x: x - 8,
        y: 2,
        w: 216,
        h: 216,
    };
    ObservedWindow {
        hwnd,
        token: token.to_owned(),
        outer,
        visible,
        insets: crate::tiling::FrameInsets::measure(outer, visible),
        identity: ObservedTarget {
            hwnd,
            pid,
            process_creation: creation.to_owned(),
            exe_path: me.exe_path.clone(),
            user_sid: me.user_sid.clone(),
            session_id: me.session_id,
        },
        facts: plain_facts(),
        member_tag: Some(format!("tag-{hwnd}")),
    }
}

struct FifoFixture {
    state: super::TileLoop,
    me: crate::model::ProcessIdentity,
    store: crate::storage::LedgerStore,
    dir: std::path::PathBuf,
    observed: Vec<ObservedWindow>,
    areas: Vec<MonitorArea>,
    fulls: Vec<Rect>,
}

/// Three tiled windows (hwnds 101/102/103) on one output, converged,
/// seam foreground on the first window.
fn fifo_seeded(name: &str) -> FifoFixture {
    super::clear_pending_seams();
    let dir = std::env::temp_dir().join(format!("tiler-fifo-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("tmp dir");
    let mut state = test_state();
    state.keyboard.takeover = true;
    state.log_path = crate::owner_log::OwnerLog::proof_at(&dir.join("owner.log"));
    let me = fifo_me();
    let areas = vec![fifo_area()];
    let fulls: Vec<Rect> = areas.iter().map(|a| a.full).collect();
    state.ensure_device("DEV1");
    for (hwnd, token, pid, creation) in [
        (101u64, "w-a", 9101u32, "c-101"),
        (102, "w-b", 9102, "c-102"),
        (103, "w-c", 9103, "c-103"),
    ] {
        fifo_seed_member(&mut state, &me, hwnd, token, pid, creation);
    }
    let observed = vec![
        fifo_observed(&me, 101, "w-a", 9101, "c-101", 10),
        fifo_observed(&me, 102, "w-b", 9102, "c-102", 300),
        fifo_observed(&me, 103, "w-c", 9103, "c-103", 580),
        // outer==visible puts the third window partly past the 800px
        // work area edge only by rect size; layout is core-owned.
    ];
    for window in &observed {
        state
            .member_rects
            .insert(window.token.clone(), window.visible);
    }
    let store = crate::storage::LedgerStore::open(&dir.join("ledger")).expect("ledger");
    fifo_inject(&observed, 101);
    let seed = super::world_tick::run_observation_tick(
        &mut state,
        &me,
        &store,
        &dir,
        &observed,
        &[],
        &areas,
        0,
        &fulls,
        None,
    )
    .expect("seed converges");
    assert!(seed.ready, "seed converges");
    fifo_inject(&observed, 101);
    let seed = super::world_tick::run_observation_tick(
        &mut state,
        &me,
        &store,
        &dir,
        &observed,
        &[],
        &areas,
        0,
        &fulls,
        None,
    )
    .expect("seed converges twice");
    assert!(seed.ready, "seed converges twice");
    FifoFixture {
        state,
        me,
        store,
        dir,
        observed,
        areas,
        fulls,
    }
}

fn fifo_inject(observed: &[ObservedWindow], foreground: u64) {
    for window in observed {
        super::inject_pending_tag(window.hwnd, window.member_tag.clone());
    }
    super::inject_pending_observe(observed.to_vec(), Vec::new(), false);
    super::inject_pending_suspend(Some(false));
    super::inject_pending_elevated(Some(false));
    super::inject_pending_foreground(Some(foreground));
}

fn fifo_dispatch(fx: &mut FifoFixture, foreground: u64, events: Vec<QueuedSnapEvent>) {
    fifo_inject(&fx.observed, foreground);
    super::fifo::dispatch_fifo(
        &mut fx.state,
        &fx.me,
        &fx.store,
        &fx.dir,
        &fx.fulls,
        &fx.areas,
        events,
        None,
        false,
        false,
    );
}

fn fifo_log_lines(fx: &FifoFixture) -> Vec<serde_json::Value> {
    fx.state.log_path.shutdown();
    let text = std::fs::read_to_string(fx.dir.join("owner.log")).expect("owner log");
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("log line"))
        .collect()
}

fn fifo_teardown(fx: FifoFixture) {
    fx.state.log_path.shutdown();
    super::clear_pending_seams();
    let _ = std::fs::remove_dir_all(&fx.dir);
}

fn origin_a() -> SnapOrigin {
    SnapOrigin {
        hwnd: 101,
        token: "w-a".to_owned(),
        pid: 9101,
        creation: "c-101".to_owned(),
    }
}

fn origin_b() -> SnapOrigin {
    SnapOrigin {
        hwnd: 102,
        token: "w-b".to_owned(),
        pid: 9102,
        creation: "c-102".to_owned(),
    }
}

fn origin_c() -> SnapOrigin {
    SnapOrigin {
        hwnd: 103,
        token: "w-c".to_owned(),
        pid: 9103,
        creation: "c-103".to_owned(),
    }
}

fn focus_dir(
    op: SnapOp,
    direction: tiler_core::directional::Direction,
    origin: Option<SnapOrigin>,
    stamp: PressStamp,
) -> QueuedSnapEvent {
    QueuedSnapEvent::Intent(QueuedIntent {
        op,
        direction,
        edge: SnapEdge::Down,
        origin,
        consumed: true,
        announce: true,
        stamp,
        tick: std::time::Instant::now(),
    })
}

fn focus_origin(op: SnapOp, origin: Option<SnapOrigin>, stamp: PressStamp) -> QueuedSnapEvent {
    QueuedSnapEvent::Intent(QueuedIntent {
        op,
        direction: tiler_core::directional::Direction::Right,
        edge: SnapEdge::Down,
        origin,
        consumed: true,
        announce: true,
        stamp,
        tick: std::time::Instant::now(),
    })
}

fn maximize_intent(origin: Option<SnapOrigin>, stamp: PressStamp) -> QueuedSnapEvent {
    QueuedSnapEvent::Maximize(crate::snapkey::QueuedMaximizeIntent {
        edge: SnapEdge::Down,
        origin,
        consumed: true,
        announce: true,
        stamp,
        tick: std::time::Instant::now(),
    })
}

fn history_intent(op: WorkspaceHistoryOp, stamp: PressStamp) -> QueuedSnapEvent {
    QueuedSnapEvent::WorkspaceHistory(QueuedWorkspaceHistoryIntent {
        op,
        edge: SnapEdge::Down,
        origin: None,
        consumed: true,
        announce: true,
        stamp,
        tick: std::time::Instant::now(),
    })
}

fn tiling_intent(stamp: PressStamp) -> QueuedSnapEvent {
    QueuedSnapEvent::WorkspaceTiling(QueuedWorkspaceTilingIntent {
        edge: SnapEdge::Down,
        origin: None,
        consumed: true,
        announce: true,
        stamp,
        tick: std::time::Instant::now(),
    })
}

fn launch_intent(stamp: PressStamp) -> QueuedSnapEvent {
    QueuedSnapEvent::Launch(QueuedLaunchIntent {
        kind: LaunchKind::Browser,
        edge: SnapEdge::Down,
        origin: None,
        consumed: true,
        announce: true,
        stamp,
        tick: std::time::Instant::now(),
    })
}

fn send_intent(index: u8, origin: SnapOrigin, stamp: PressStamp) -> QueuedSnapEvent {
    QueuedSnapEvent::Workspace(QueuedWorkspaceIntent {
        op: WorkspaceOp::Send,
        index,
        follow: false,
        edge: SnapEdge::Down,
        origin: Some(origin),
        consumed: true,
        announce: true,
        stamp,
        tick: std::time::Instant::now(),
    })
}

fn float_intent(origin: Option<SnapOrigin>, stamp: PressStamp) -> QueuedSnapEvent {
    QueuedSnapEvent::Float(crate::snapkey::QueuedFloatIntent {
        edge: SnapEdge::Down,
        origin,
        consumed: true,
        announce: true,
        stamp,
        tick: std::time::Instant::now(),
    })
}

fn orientation_intent(origin: Option<SnapOrigin>, stamp: PressStamp) -> QueuedSnapEvent {
    QueuedSnapEvent::Orientation(crate::snapkey::QueuedOrientationIntent {
        edge: SnapEdge::Down,
        origin,
        consumed: true,
        announce: true,
        stamp,
        tick: std::time::Instant::now(),
    })
}

fn fullscreen_intent(origin: Option<SnapOrigin>, stamp: PressStamp) -> QueuedSnapEvent {
    QueuedSnapEvent::Fullscreen(crate::snapkey::QueuedFullscreenIntent {
        edge: SnapEdge::Down,
        origin,
        consumed: true,
        announce: true,
        stamp,
        tick: std::time::Instant::now(),
    })
}

fn sticky_intent(origin: Option<SnapOrigin>, stamp: PressStamp) -> QueuedSnapEvent {
    QueuedSnapEvent::Sticky(crate::snapkey::QueuedStickyIntent {
        edge: SnapEdge::Down,
        origin,
        consumed: true,
        announce: true,
        stamp,
        tick: std::time::Instant::now(),
    })
}

fn migrate_intent(
    direction: tiler_core::directional::Direction,
    stamp: PressStamp,
) -> QueuedSnapEvent {
    QueuedSnapEvent::WorkspaceMigrate(crate::snapkey::QueuedWorkspaceMigrateIntent {
        direction,
        edge: SnapEdge::Down,
        origin: None,
        consumed: true,
        announce: true,
        stamp,
        tick: std::time::Instant::now(),
    })
}

fn tokens_with_property(fx: &FifoFixture, property: StateProperty) -> Vec<String> {
    fx.state
        .world
        .last_reply()
        .expect("reply retained")
        .windows
        .iter()
        .filter(|row| {
            row.state
                .iter()
                .any(|target| target.property == property && target.value)
        })
        .map(|row| row.lifetime.0.clone())
        .collect()
}

fn resize_intent(origin: Option<SnapOrigin>, stamp: PressStamp) -> QueuedSnapEvent {
    resize_intent_dir(tiler_core::directional::Direction::Right, origin, stamp)
}

fn resize_intent_dir(
    direction: tiler_core::directional::Direction,
    origin: Option<SnapOrigin>,
    stamp: PressStamp,
) -> QueuedSnapEvent {
    QueuedSnapEvent::Resize(crate::snapkey::QueuedResizeIntent {
        mode: crate::snapkey::ResizeMode::Outwards,
        direction,
        edge: SnapEdge::Down,
        origin,
        consumed: true,
        announce: true,
        stamp,
        tick: std::time::Instant::now(),
    })
}

fn send_relative_intent(delta: i32, origin: SnapOrigin, stamp: PressStamp) -> QueuedSnapEvent {
    QueuedSnapEvent::WorkspaceSend(crate::snapkey::QueuedWorkspaceSendIntent {
        delta,
        follow: false,
        edge: SnapEdge::Down,
        origin: Some(origin),
        consumed: true,
        announce: true,
        stamp,
        tick: std::time::Instant::now(),
    })
}

fn send_directional_intent(
    direction: tiler_core::directional::Direction,
    origin: SnapOrigin,
    stamp: PressStamp,
) -> QueuedSnapEvent {
    QueuedSnapEvent::WorkspaceOutput(crate::snapkey::QueuedWorkspaceOutputIntent {
        direction,
        follow: false,
        edge: SnapEdge::Down,
        origin: Some(origin),
        consumed: true,
        announce: true,
        stamp,
        tick: std::time::Instant::now(),
    })
}

fn workspace_of(fx: &FifoFixture, token: &str) -> Option<String> {
    fx.state
        .world
        .last_reply()
        .and_then(|reply| reply.windows.iter().find(|row| row.lifetime.0 == token))
        .map(|row| row.workspace.clone())
}

fn effective_of(fx: &FifoFixture, token: &str) -> Option<Rect> {
    fx.state
        .world
        .last_reply()
        .and_then(|reply| reply.windows.iter().find(|row| row.lifetime.0 == token))
        .and_then(|row| row.effective_frame.or(row.allocation))
}

fn floating_of(fx: &FifoFixture, token: &str) -> bool {
    fx.state.world.last_reply().is_some_and(|reply| {
        reply
            .windows
            .iter()
            .any(|row| row.lifetime.0 == token && row.floating)
    })
}

fn allocations_map(fx: &FifoFixture) -> std::collections::HashMap<String, Rect> {
    fx.state
        .world
        .last_reply()
        .expect("reply retained")
        .windows
        .iter()
        .filter_map(|row| row.allocation.map(|alloc| (row.lifetime.0.clone(), alloc)))
        .collect()
}

/// Float w-a through a production singleton float cut.
fn seed_floating_a(fx: &mut FifoFixture) {
    fifo_dispatch(fx, 101, vec![float_intent(Some(origin_a()), stamp(101, 0))]);
    assert!(
        floating_of(fx, "w-a"),
        "seed must float w-a: {:?}",
        fifo_log_lines(fx)
    );
}

/// Float w-b through a production singleton float cut. Float-origin
/// directional focus only ever targets floating candidates (core
/// lattice), so B must float for a Focus Right from floating A to
/// land on B.
fn seed_floating_b(fx: &mut FifoFixture) {
    fifo_dispatch(fx, 102, vec![float_intent(Some(origin_b()), stamp(102, 0))]);
    assert!(
        floating_of(fx, "w-b"),
        "seed must float w-b: {:?}",
        fifo_log_lines(fx)
    );
}

/// Move w-b into workspace 2 through the production FIFO (singleton
/// send), so ws2 has a remembered focused window to act on.
fn seed_ws2_window(fx: &mut FifoFixture) {
    fifo_dispatch(fx, 102, vec![send_intent(2, origin_b(), stamp(102, 0))]);
}
/// Settle w-b's ws2 flight after [`seed_ws2_window`]: record the
/// accepted arrival attempt through the same `note_member_attempt`
/// API command apply uses (offline, no new seam), put w-b's observed
/// rect at its sole-ws2 slot, and tick until raw proof settles it.
fn seed_settled_ws2_b(fx: &mut FifoFixture) {
    let retained = fx
        .state
        .world
        .engine()
        .retained_transfers()
        .into_iter()
        .find(|target| {
            matches!(&target.kind, tiler_core::world_report::TransferKind::Window(w) if w.0 == "w-b")
        })
        .expect("seed send retains w-b's window flight");
    fx.state
        .world
        .note_member_attempt(tiler_core::world_report::MemberAttempt {
            operation_id: retained.operation_id.clone(),
            window: match &retained.kind {
                tiler_core::world_report::TransferKind::Window(window) => window.clone(),
                _ => unreachable!("filtered above"),
            },
            target_output: retained.target_output.clone(),
            target_workspace: retained.target_workspace.clone(),
            disposition: tiler_core::world_report::MemberDisposition::Called(
                tiler_core::world_report::FrameSetter::Accepted,
            ),
            pre: Some(tiler_core::world_report::WorkspaceRef::Logical {
                output: retained.target_output.clone(),
                workspace: tiler_core::directional::WorkspaceId("ws-1".to_owned()),
            }),
            post: Some(tiler_core::world_report::WorkspaceRef::Logical {
                output: retained.target_output.clone(),
                workspace: tiler_core::directional::WorkspaceId(retained.target_workspace.clone()),
            }),
            attempt_ms: 0,
        });
    for window in &mut fx.observed {
        if window.token == "w-b" {
            window.visible = Rect {
                x: 8,
                y: 8,
                w: 1584,
                h: 584,
            };
            window.outer = window.visible;
            window.insets = crate::tiling::FrameInsets::measure(window.outer, window.visible);
        }
    }
    for _ in 0..2 {
        fifo_inject(&fx.observed, 101);
        let settled = super::world_tick::run_observation_tick(
            &mut fx.state,
            &fx.me,
            &fx.store,
            &fx.dir,
            &fx.observed,
            &[],
            &fx.areas,
            0,
            &fx.fulls,
            None,
        )
        .expect("settle observation");
        assert!(settled.ready, "settle observation converges");
    }
    assert_eq!(
        workspace_of(fx, "w-b"),
        Some("ws-2".to_owned()),
        "B settled homed on ws2: {:?}",
        fifo_log_lines(fx)
    );
    assert!(
        fx.state.world.engine().retained_transfers().is_empty(),
        "no retained flight in the settled precondition"
    );
}

/// Tokens sorted by allocation x (allocation order left to right).
fn allocation_order(fx: &FifoFixture) -> Vec<String> {
    let reply = fx.state.world.last_reply().expect("reply retained");
    let mut placed: Vec<(i32, String)> = reply
        .windows
        .iter()
        .filter(|window| window.allocation.is_some())
        .map(|window| {
            (
                window.allocation.expect("filtered").x,
                window.lifetime.0.clone(),
            )
        })
        .collect();
    placed.sort();
    placed.into_iter().map(|(_, token)| token).collect()
}

/// Layout order is B-C-A. After a correct Left sequence the logical
/// cursor sits on B, so a trailing same-cut Move-Left retains and the
/// B-before-C allocation order stands; an explicit-subject repeat
/// would leave the cursor on C and the move would swap them.
fn assert_b_before_c(fx: &FifoFixture) {
    let reply = fx.state.world.last_reply().expect("reply retained");
    let x_of = |token: &str| {
        reply
            .windows
            .iter()
            .find(|window| window.lifetime.0 == token)
            .and_then(|window| window.allocation)
            .map(|rect| rect.x)
            .unwrap_or_else(|| panic!("{token} has no allocation; lines: {:?}", fifo_log_lines(fx)))
    };
    assert!(
        x_of("w-b") < x_of("w-c"),
        "B must stay left of C; lines: {:?}",
        fifo_log_lines(fx)
    );
}

fn maximized_tokens(fx: &FifoFixture) -> Vec<String> {
    let reply = fx.state.world.last_reply().expect("reply retained");
    reply
        .windows
        .iter()
        .filter(|row| {
            row.state
                .iter()
                .any(|target| target.property == StateProperty::Maximized && target.value)
        })
        .map(|row| row.lifetime.0.clone())
        .collect()
}

fn fifo_wire(fx: &FifoFixture) -> String {
    fx.state.output_token("DEV1")
}

fn fifo_view(fx: &FifoFixture) -> Option<String> {
    fx.state.world.engine().logical_view(&fifo_wire(fx))
}

#[test]
fn fifo_repeat_presses_share_one_cut_and_one_apply() {
    // Win+Right twice from one press batch: identical stamps merge, so
    // both commands land in a single batched apply.
    let mut fx = fifo_seeded("repeat");
    let before = fx.state.world.next_command_seq();
    super::world_tick::reset_command_apply_count();
    let s = stamp(101, 0);
    fifo_dispatch(&mut fx, 101, vec![focus_intent(s), focus_intent(s)]);
    assert_eq!(
        fx.state.world.next_command_seq() - before,
        2,
        "both presses allocated commands"
    );
    assert_eq!(
        super::world_tick::command_apply_count(),
        1,
        "one cut applies once"
    );
    let lines = fifo_log_lines(&fx);
    assert!(
        !lines
            .iter()
            .any(|line| line["outcome"] == "foreground-changed"),
        "no foreground-changed settle: {lines:?}"
    );
    fifo_teardown(fx);
}

#[test]
fn fifo_continuation_across_turns_reaches_next_window() {
    // Layout order is B-C-A, so Left moves A->C->B. Turn 1 moves
    // focus A->C. Turn 2 offers the same press again (origin and
    // stamp still name A) while the foreground is now C: the owned
    // continuation (snap_advance naming C - set directly here
    // because the FFI finish verify cannot run offline) is the only
    // raw-mismatch exception, and the repeat must reach B, not
    // settle foreground-changed.
    let mut fx = fifo_seeded("continuation");
    let before = fx.state.world.next_command_seq();
    let s = stamp(101, 0);
    let left = tiler_core::directional::Direction::Left;
    fifo_dispatch(
        &mut fx,
        101,
        vec![focus_dir(SnapOp::Focus, left, Some(origin_a()), s)],
    );
    assert!(
        fifo_log_lines(&fx).iter().any(|line| {
            line["event"] == serde_json::json!("snap")
                && line["outcome"] == serde_json::json!("focus-unverified")
        }),
        "turn 1 Left must apply: {:?}",
        fifo_log_lines(&fx)
    );
    fx.state.snap_advance = Some(origin_c());
    fifo_dispatch(
        &mut fx,
        103,
        vec![
            focus_dir(SnapOp::Focus, left, Some(origin_a()), s),
            focus_dir(SnapOp::Move, left, Some(origin_a()), s),
        ],
    );
    assert_eq!(
        fx.state.world.next_command_seq() - before,
        3,
        "both turns allocated commands"
    );
    assert_b_before_c(&fx);
    let lines = fifo_log_lines(&fx);
    assert!(
        !lines
            .iter()
            .any(|line| line["outcome"] == "foreground-changed"),
        "continuation must not settle foreground-changed: {lines:?}"
    );
    fifo_teardown(fx);
}

#[test]
fn fifo_selects_in_one_cut_allocate_two_commands() {
    let mut fx = fifo_seeded("selects");
    let before = fx.state.world.next_command_seq();
    super::world_tick::reset_command_apply_count();
    let s = stamp(101, 0);
    fifo_dispatch(&mut fx, 101, vec![select_intent(1, s), select_intent(1, s)]);
    assert_eq!(
        fx.state.world.next_command_seq() - before,
        2,
        "both selects allocated commands in one cut"
    );
    assert_eq!(
        super::world_tick::command_apply_count(),
        1,
        "one cut applies once"
    );
    fifo_teardown(fx);
}

#[test]
fn fifo_unadmitted_entry_does_not_block_later_cut() {
    // An out-of-range select settles without admitting a command; a
    // later valid cut must still apply normally.
    let mut fx = fifo_seeded("unadmitted");
    let s = stamp(101, 0);
    fifo_dispatch(&mut fx, 101, vec![select_intent(99, s)]);
    let before = fx.state.world.next_command_seq();
    fifo_dispatch(&mut fx, 101, vec![focus_intent(s)]);
    assert_eq!(
        fx.state.world.next_command_seq() - before,
        1,
        "later cut still allocates its command"
    );
    fifo_teardown(fx);
}

#[test]
fn fifo_origin_repeat_left_left_reaches_b() {
    // Headline G3 discriminator: two Win+Left presses stamped on A
    // (origin Some(A)) in one cut, then a same-cut Move-Right toward
    // the interior from the expected far-left landing. Merged
    // CurrentFocus resolves each press against the preceding command's
    // logical effect: A->C->B (layout order B-C-A). The trailing
    // move's mover identity, carried by the reply's focus request,
    // separates all three subject treatments: merged repeats land on
    // B, explicit-subject repeats land on C (their CurrentFocus move
    // would act on C), and unified all-explicit acts on A. A
    // B-before-C allocation check alone passes both wrong ones, so
    // the complete allocation order is asserted alongside the mover.
    let mut fx = fifo_seeded("origin-repeat");
    let before = fx.state.world.next_command_seq();
    super::world_tick::reset_command_apply_count();
    let s = stamp(101, 0);
    let left = tiler_core::directional::Direction::Left;
    let right = tiler_core::directional::Direction::Right;
    fifo_dispatch(
        &mut fx,
        101,
        vec![
            focus_dir(SnapOp::Focus, left, Some(origin_a()), s),
            focus_dir(SnapOp::Focus, left, Some(origin_a()), s),
            focus_dir(SnapOp::Move, right, Some(origin_a()), s),
        ],
    );
    assert_eq!(
        fx.state.world.next_command_seq() - before,
        3,
        "all presses allocated commands"
    );
    assert_eq!(
        super::world_tick::command_apply_count(),
        1,
        "one cut applies once"
    );
    assert_eq!(
        allocation_order(&fx),
        vec!["w-b".to_owned(), "w-c".to_owned(), "w-a".to_owned()],
        "complete allocation order stays B-C-A; lines: {:?}",
        fifo_log_lines(&fx)
    );
    assert_eq!(
        fx.state
            .world
            .last_reply()
            .expect("reply retained")
            .focus_request
            .as_ref()
            .and_then(|request| request.target.window_id().map(|window| window.0.clone())),
        Some("w-b".to_owned()),
        "trailing move's mover is the merged-repeat landing window B (explicit repeats would act on C, all-explicit on A)"
    );
    let lines = fifo_log_lines(&fx);
    assert!(
        !lines
            .iter()
            .any(|line| line["outcome"] == "foreground-changed"),
        "no foreground-changed settle: {lines:?}"
    );
    // B4: the final move settles against its actual mover B (the
    // sequence-correlated focus request names B), so the settle row's
    // `window` is B while `origin` stays the stamped A. Arrival is
    // honestly unproved offline (real FFI readback unavailable), hence
    // move-unverified rather than a false move-applied/move-noop.
    let move_line = lines
        .iter()
        .find(|line| {
            line["event"] == serde_json::json!("snap") && line["op"] == serde_json::json!("move")
        })
        .expect("trailing move settle line");
    assert_eq!(
        move_line["outcome"],
        serde_json::json!("move-unverified"),
        "offline arrival stays unproved: {lines:?}"
    );
    assert_eq!(
        move_line["window"],
        serde_json::json!("w-b"),
        "move settle keys on the actual mover B, not stamped A: {lines:?}"
    );
    assert_eq!(
        move_line["origin"],
        serde_json::json!("w-a"),
        "origin stays the stamped chord origin A: {lines:?}"
    );
    fifo_teardown(fx);
}

#[test]
fn fifo_external_b_rejects_a_move() {
    // Foreground externally moved to B (no owned advance): a Move
    // stamped/originated on A refuses whole-cut with
    // foreground-changed and allocates nothing.
    let mut fx = fifo_seeded("external-move");
    let before = fx.state.world.next_command_seq();
    super::world_tick::reset_command_apply_count();
    fifo_dispatch(
        &mut fx,
        102,
        vec![focus_origin(SnapOp::Move, Some(origin_a()), stamp(101, 0))],
    );
    assert_eq!(
        fx.state.world.next_command_seq() - before,
        0,
        "externally changed head must allocate nothing"
    );
    assert_eq!(
        super::world_tick::command_apply_count(),
        0,
        "refused cut applies nothing"
    );
    let lines = fifo_log_lines(&fx);
    assert!(
        lines.iter().any(|line| {
            line["event"] == serde_json::json!("snap")
                && line["op"] == serde_json::json!("move")
                && line["outcome"] == serde_json::json!("foreground-changed")
        }),
        "expected move foreground-changed settle: {lines:?}"
    );
    fifo_teardown(fx);
}

#[test]
fn fifo_recycled_origin_same_raw_refuses_whole_cut() {
    // Raw HWND still matches the foreground, but the stamped origin's
    // fresh triple is gone (recycled HWND): the head cannot be fresh,
    // so the whole cut refuses - including a later origin-None entry
    // that would otherwise allocate a NoFocus command - and any owned
    // advance clears.
    let mut fx = fifo_seeded("recycled-origin");
    let before = fx.state.world.next_command_seq();
    super::world_tick::reset_command_apply_count();
    fx.state.snap_advance = Some(origin_c());
    let s = stamp(101, 0);
    let recycled = SnapOrigin {
        hwnd: 101,
        token: "w-a".to_owned(),
        pid: 9101,
        creation: "c-recycled".to_owned(),
    };
    fifo_dispatch(
        &mut fx,
        101,
        vec![
            focus_dir(
                SnapOp::Focus,
                tiler_core::directional::Direction::Left,
                Some(recycled),
                s,
            ),
            focus_intent(s),
        ],
    );
    assert_eq!(
        fx.state.world.next_command_seq() - before,
        0,
        "recycled-origin head must refuse the whole cut"
    );
    assert_eq!(
        super::world_tick::command_apply_count(),
        0,
        "refused cut applies nothing"
    );
    assert!(
        fx.state.snap_advance.is_none(),
        "head refusal clears the owned advance"
    );
    let lines = fifo_log_lines(&fx);
    assert_eq!(
        lines
            .iter()
            .filter(|line| line["outcome"] == "foreground-changed")
            .count(),
        2,
        "both entries settle foreground-changed: {lines:?}"
    );
    fifo_teardown(fx);
}

#[test]
fn fifo_raw_mismatch_without_origin_refuses_cut() {
    // Origin-None head stamped on a raw window that is not the live
    // foreground: raw evidence alone refuses (no continuation exists
    // without an origin to match).
    let mut fx = fifo_seeded("raw-mismatch");
    let before = fx.state.world.next_command_seq();
    fifo_dispatch(&mut fx, 101, vec![focus_intent(stamp(999, 0))]);
    assert_eq!(
        fx.state.world.next_command_seq() - before,
        0,
        "raw-mismatched head must allocate nothing"
    );
    let lines = fifo_log_lines(&fx);
    assert!(
        lines.iter().any(|line| {
            line["event"] == serde_json::json!("snap")
                && line["outcome"] == serde_json::json!("foreground-changed")
        }),
        "expected foreground-changed settle: {lines:?}"
    );
    fifo_teardown(fx);
}

#[test]
fn fifo_head_refusal_settles_each_family_with_own_tick() {
    // [Focus A, Select 2] same stamp, foreground externally at B: the
    // whole cut refuses, and each entry settles in its own family's
    // row shape with its own tick increment.
    let mut fx = fifo_seeded("head-refusal-families");
    let before = fx.state.world.next_command_seq();
    let s = stamp(101, 0);
    fifo_dispatch(
        &mut fx,
        102,
        vec![
            focus_origin(SnapOp::Focus, Some(origin_a()), s),
            select_intent(2, s),
        ],
    );
    assert_eq!(
        fx.state.world.next_command_seq() - before,
        0,
        "refused cut allocates nothing"
    );
    let lines = fifo_log_lines(&fx);
    let snap = lines
        .iter()
        .find(|line| {
            line["event"] == serde_json::json!("snap")
                && line["outcome"] == serde_json::json!("foreground-changed")
        })
        .expect("focus refusal line");
    let workspace = lines
        .iter()
        .find(|line| {
            line["event"] == serde_json::json!("workspace")
                && line["outcome"] == serde_json::json!("foreground-changed")
        })
        .expect("workspace refusal line");
    assert_eq!(workspace["index"], serde_json::json!(2));
    assert_ne!(
        snap["tick"], workspace["tick"],
        "each refused entry carries its own tick: {lines:?}"
    );
    fifo_teardown(fx);
}

#[test]
fn fifo_select_then_maximize_same_cut_settles_transfer_refusal() {
    // Select ws2 admits first, so the same-stamp Maximize resolves
    // CurrentFocus against ws2's logical focus (w-b) - but the core
    // refuses a toggle while w-b's earlier Window transfer (the
    // unsettled seed send above: this fixture's observed snapshot
    // still shows w-b at its ws1 frame, so its flight never proves)
    // is retained, so nothing maximizes yet and crucially the stamped
    // w-a is not toggled either. Select's own View transfer is not
    // the refusal cause.
    let mut fx = fifo_seeded("select-maximize");
    seed_ws2_window(&mut fx);
    let before = fx.state.world.next_command_seq();
    super::world_tick::reset_command_apply_count();
    let s = stamp(101, 0);
    fifo_dispatch(
        &mut fx,
        101,
        vec![select_intent(2, s), maximize_intent(Some(origin_a()), s)],
    );
    assert_eq!(
        fx.state.world.next_command_seq() - before,
        2,
        "select and maximize both allocated in one cut; lines: {:?}",
        fifo_log_lines(&fx)
    );
    assert_eq!(
        super::world_tick::command_apply_count(),
        1,
        "one cut applies once"
    );
    let lines = fifo_log_lines(&fx);
    let refusal = lines
        .iter()
        .find(|line| line["event"] == serde_json::json!("maximize-toggle"))
        .expect("maximize settle line");
    assert_eq!(refusal["outcome"], serde_json::json!("rejected"));
    assert_eq!(refusal["cause"], serde_json::json!("transfer-in-flight"));
    assert!(
        maximized_tokens(&fx).is_empty(),
        "nothing maximizes inside the settling cut: {lines:?}"
    );
    assert_eq!(fifo_view(&fx), Some("ws-2".to_owned()));
    fifo_teardown(fx);
}

#[test]
fn fifo_next_then_select2_ends_at_ws2() {
    // History Next then Win+2 in one cut from ws1: both resolve
    // against the preceding logical step, ending at ws2 (not ws3).
    let mut fx = fifo_seeded("next-select2");
    let before = fx.state.world.next_command_seq();
    super::world_tick::reset_command_apply_count();
    let s = stamp(101, 0);
    fifo_dispatch(
        &mut fx,
        101,
        vec![
            history_intent(WorkspaceHistoryOp::Next, s),
            select_intent(2, s),
        ],
    );
    assert_eq!(
        fx.state.world.next_command_seq() - before,
        2,
        "both entries allocated in one cut"
    );
    assert_eq!(
        super::world_tick::command_apply_count(),
        1,
        "one cut applies once"
    );
    assert_eq!(
        fifo_view(&fx).as_deref(),
        Some("ws-2"),
        "final logical view must be ws2"
    );
    fifo_teardown(fx);
}

#[test]
fn fifo_select_then_tiling_toggle_affects_ws2_only() {
    // Explicit workspace tiling stays a segment boundary: after the
    // select cut applies, the toggle acts on ws2's tiling mode, never
    // ws1's.
    let mut fx = fifo_seeded("select-tiling");
    seed_ws2_window(&mut fx);
    // The neutral toggle resolves core's retained active output,
    // never the adapter cache, and the seed ticks ran cursorless.
    // Latch core's active output to DEV1 with one in-bounds cursor
    // observation so the outcome cannot depend on where the host
    // pointer happens to sit when the cut samples it live.
    fifo_inject(&fx.observed, 101);
    let latched = super::world_tick::run_observation_tick(
        &mut fx.state,
        &fx.me,
        &fx.store,
        &fx.dir,
        &fx.observed,
        &[],
        &fx.areas,
        0,
        &fx.fulls,
        Some((100, 100)),
    )
    .expect("cursor latch converges");
    assert!(latched.ready, "cursor latch converges received");
    let s = stamp(101, 0);
    fifo_dispatch(&mut fx, 101, vec![select_intent(2, s), tiling_intent(s)]);
    let (homing, _, _) = fx.state.world.core_projections();
    let wire = fifo_wire(&fx);
    let ws_b = homing["w-b"].1.clone();
    let ws_a = homing["w-a"].1.clone();
    assert_eq!(
        fx.state.world.engine().logical_tiling(&wire, &ws_b),
        TilingMode::Floating,
        "ws2 must toggle to floating"
    );
    assert_eq!(
        fx.state.world.engine().logical_tiling(&wire, &ws_a),
        TilingMode::Tiled,
        "ws1 must stay tiled"
    );
    fifo_teardown(fx);
}

#[test]
fn fifo_launch_splits_at_exact_position() {
    // [Focus, Launch, Focus] same stamp: the launch segment splits the
    // stream at its exact position - two cuts apply (one native apply
    // each) with the launch settle between them. The suspended seam
    // makes the launch gate refuse, so nothing spawns.
    let mut fx = fifo_seeded("launch-position");
    let before = fx.state.world.next_command_seq();
    super::world_tick::reset_command_apply_count();
    let s = stamp(101, 0);
    super::inject_pending_observe(fx.observed.clone(), Vec::new(), false);
    super::inject_pending_suspend(Some(true));
    super::inject_pending_elevated(Some(false));
    super::inject_pending_foreground(Some(101));
    super::fifo::dispatch_fifo(
        &mut fx.state,
        &fx.me,
        &fx.store,
        &fx.dir,
        &fx.fulls,
        &fx.areas,
        vec![
            focus_origin(SnapOp::Focus, Some(origin_a()), s),
            launch_intent(s),
            focus_origin(SnapOp::Focus, Some(origin_a()), s),
        ],
        None,
        false,
        false,
    );
    assert_eq!(
        fx.state.world.next_command_seq() - before,
        2,
        "both focus presses allocated, one per cut"
    );
    assert_eq!(
        super::world_tick::command_apply_count(),
        2,
        "launch boundary splits into two applying cuts"
    );
    let lines = fifo_log_lines(&fx);
    let snap_positions: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter(|(_, line)| line["event"] == serde_json::json!("snap"))
        .map(|(index, _)| index)
        .collect();
    let launch_position = lines
        .iter()
        .position(|line| line["event"] == serde_json::json!("launch"))
        .expect("launch settle logged");
    assert_eq!(snap_positions.len(), 2, "two snap settles: {lines:?}");
    assert!(
        snap_positions[0] < launch_position && launch_position < snap_positions[1],
        "launch must settle between the two focus cuts: {lines:?}"
    );
    fifo_teardown(fx);
}

#[test]
fn fifo_merged_float_uses_execution_subject_frame() {
    // B1: floating A (rect R_A) -> Focus Right to B -> Float in one
    // cut. The merged float must carry no explicit rect (core resolves
    // the execution subject's own geometry) and finish must cache the
    // executed window B, not stamped A. (Float-origin focus targets
    // floating candidates only, so B is seeded floating; unfloating
    // it at execution is the discriminating toggle.)
    let mut fx = fifo_seeded("merged-float");
    seed_floating_a(&mut fx);
    seed_floating_b(&mut fx);
    // Foreground back on A, as if focus returned to floating A.
    fifo_inject(&fx.observed, 101);
    let a_rect = fx.observed[0].visible;
    assert_eq!(
        fx.state.float_rects.get("w-a"),
        Some(&a_rect),
        "seed caches A's rect under A"
    );
    let before = fx.state.world.next_command_seq();
    super::world_tick::reset_command_apply_count();
    let s = stamp(101, 0);
    fifo_dispatch(
        &mut fx,
        101,
        vec![
            focus_dir(
                SnapOp::Focus,
                tiler_core::directional::Direction::Right,
                Some(origin_a()),
                s,
            ),
            float_intent(Some(origin_a()), s),
        ],
    );
    assert_eq!(
        fx.state.world.next_command_seq() - before,
        2,
        "focus and float allocated in one cut: {:?}",
        fifo_log_lines(&fx)
    );
    assert_eq!(super::world_tick::command_apply_count(), 1, "one apply");
    assert!(
        floating_of(&fx, "w-a"),
        "A stays floating: {:?}",
        fifo_log_lines(&fx)
    );
    assert!(
        !floating_of(&fx, "w-b"),
        "execution subject B toggled (unfloated): {:?}",
        fifo_log_lines(&fx)
    );
    let lines = fifo_log_lines(&fx);
    let float_line = lines
        .iter()
        .rev()
        .find(|line| line["event"] == serde_json::json!("float-toggle"))
        .expect("float settle line");
    assert_eq!(
        float_line["window"],
        serde_json::json!("w-b"),
        "float settle keys on executed B, not stamped A: {lines:?}"
    );
    let b_frame = effective_of(&fx, "w-b").expect("B row frame after toggle");
    assert_ne!(
        b_frame, a_rect,
        "B's frame is its own post-toggle slot, not R_A"
    );
    assert_eq!(
        fx.state.float_rects.get("w-b"),
        Some(&b_frame),
        "finish caches the executed window B under B"
    );
    assert_eq!(
        fx.state.float_rects.get("w-a"),
        Some(&a_rect),
        "A's cached rect is not overwritten by B's toggle"
    );
    fifo_teardown(fx);
}

#[test]
fn fifo_select_then_float_settled_ws2_uses_b_frame() {
    // B1 float direction: A is intentionally floating (cached R_A),
    // B is a settled tiled member of ws2 at its own distinct observed
    // rect. [Select ws2, Float stamped A] in one cut must float the
    // executed B at B's geometry, keyed on B. (The unfloat-direction
    // merged-float test above cannot prove this: unfloating discards
    // the rect, so a stale R_A payload would pass unnoticed.)
    let mut fx = fifo_seeded("select-float-settled");
    seed_ws2_window(&mut fx);
    seed_settled_ws2_b(&mut fx);
    seed_floating_a(&mut fx);
    let a_rect = fx.observed[0].visible;
    assert_eq!(
        fx.state.float_rects.get("w-a"),
        Some(&a_rect),
        "seed caches A's rect under A"
    );
    let b_rect = fx
        .observed
        .iter()
        .find(|window| window.token == "w-b")
        .expect("w-b observed row")
        .visible;
    assert_ne!(
        b_rect, a_rect,
        "precondition: B's observed geometry is distinct from R_A"
    );
    assert!(floating_of(&fx, "w-a"), "A intentionally floating");
    assert!(
        !floating_of(&fx, "w-b"),
        "B settled tiled precondition: {:?}",
        fifo_log_lines(&fx)
    );
    assert_eq!(workspace_of(&fx, "w-b"), Some("ws-2".to_owned()));
    let before = fx.state.world.next_command_seq();
    super::world_tick::reset_command_apply_count();
    let s = stamp(101, 0);
    fifo_dispatch(
        &mut fx,
        101,
        vec![select_intent(2, s), float_intent(Some(origin_a()), s)],
    );
    assert_eq!(
        fx.state.world.next_command_seq() - before,
        2,
        "select and float both allocated in one cut: {:?}",
        fifo_log_lines(&fx)
    );
    assert_eq!(super::world_tick::command_apply_count(), 1, "one apply");
    assert_eq!(fifo_view(&fx), Some("ws-2".to_owned()));
    assert!(
        floating_of(&fx, "w-b"),
        "executed B floated: {:?}",
        fifo_log_lines(&fx)
    );
    assert!(
        floating_of(&fx, "w-a"),
        "stamped A not toggled (already floating): {:?}",
        fifo_log_lines(&fx)
    );
    let lines = fifo_log_lines(&fx);
    let float_line = lines
        .iter()
        .rev()
        .find(|line| line["event"] == serde_json::json!("float-toggle"))
        .expect("float settle line");
    assert_eq!(
        float_line["window"],
        serde_json::json!("w-b"),
        "float result keys on executed B, not stamped A: {lines:?}"
    );
    assert_eq!(
        float_line["outcome"],
        serde_json::json!("float-applied"),
        "tiled B floated (not an unfloat): {lines:?}"
    );
    let b_frame = effective_of(&fx, "w-b").expect("B row frame after float");
    assert_eq!(
        b_frame, b_rect,
        "B floats at its own observed geometry, not R_A: {lines:?}"
    );
    assert_ne!(b_frame, a_rect, "B's frame is not R_A: {lines:?}");
    assert_eq!(
        fx.state.float_rects.get("w-b"),
        Some(&b_frame),
        "finish caches the executed window B under B"
    );
    assert_eq!(
        fx.state.float_rects.get("w-a"),
        Some(&a_rect),
        "A's cached rect is not overwritten by B's float"
    );
    fifo_teardown(fx);
}

#[test]
fn fifo_unfloat_then_orientation_same_cut() {
    // B2: [Float (unfloat A), ToggleOrientation] - the trailing
    // orientation must not veto on A's pre-cut floating state. The
    // actual flip is proven against an unfloat-only control fixture
    // (horizontal row -> vertical stack), never by attributing the
    // cut's earlier allocation change to orientation: every slot
    // shares the final reply and no typed orientation witness exists,
    // so the merged settle is the conservative `orientation-unverified`.
    let mut control = fifo_seeded("unfloat-orientation-control");
    seed_floating_a(&mut control);
    fifo_dispatch(
        &mut control,
        101,
        vec![float_intent(Some(origin_a()), stamp(101, 0))],
    );
    assert!(
        !floating_of(&control, "w-a"),
        "control unfloated A: {:?}",
        fifo_log_lines(&control)
    );
    let control_allocs = allocations_map(&control);
    fifo_teardown(control);

    let mut fx = fifo_seeded("unfloat-orientation");
    seed_floating_a(&mut fx);
    let before = fx.state.world.next_command_seq();
    let s = stamp(101, 0);
    fifo_dispatch(
        &mut fx,
        101,
        vec![
            float_intent(Some(origin_a()), s),
            orientation_intent(Some(origin_a()), s),
        ],
    );
    assert_eq!(
        fx.state.world.next_command_seq() - before,
        2,
        "unfloat and orientation both allocated: {:?}",
        fifo_log_lines(&fx)
    );
    assert!(
        !floating_of(&fx, "w-a"),
        "A unfloated back to tiled: {:?}",
        fifo_log_lines(&fx)
    );
    let lines = fifo_log_lines(&fx);
    assert!(
        !lines
            .iter()
            .any(|line| line["outcome"] == "orientation-refused-floating"),
        "no pre-cut floating veto: {lines:?}"
    );
    assert!(
        lines.iter().any(|line| {
            line["event"] == serde_json::json!("orientation-toggle")
                && line["outcome"] == serde_json::json!("orientation-unverified")
        }),
        "merged orientation settle stays conservative (shared final reply \
         cannot attribute the allocation change): {lines:?}"
    );
    assert!(
        !lines.iter().any(|line| {
            line["event"] == serde_json::json!("orientation-toggle")
                && line["outcome"] == serde_json::json!("orientation-applied")
        }),
        "no applied claim from the ambiguous shared reply: {lines:?}"
    );
    let after_allocs = allocations_map(&fx);
    // The master window (w-b) keeps its slot either way; the flip is in
    // the w-c/w-a pair: side-by-side in the control row, stacked in the
    // flipped layout.
    let (control_a, control_c) = (
        control_allocs.get("w-a").expect("control A allocation"),
        control_allocs.get("w-c").expect("control C allocation"),
    );
    assert!(
        control_a.x != control_c.x && control_a.y == control_c.y,
        "control (unfloat only) keeps w-c/w-a side by side: {control_allocs:?}"
    );
    let (after_a, after_c) = (
        after_allocs.get("w-a").expect("A allocation"),
        after_allocs.get("w-c").expect("C allocation"),
    );
    assert!(
        after_a.x == after_c.x && after_a.y != after_c.y && after_a.h < control_a.h,
        "orientation actually flipped w-c/w-a into a vertical stack: \
         {control_allocs:?} -> {after_allocs:?}"
    );
    fifo_teardown(fx);
}

#[test]
fn fifo_unfloat_then_resize_same_cut() {
    // B2: [Float (unfloat A), Resize stamped A] in one cut - the
    // trailing resize must apply to the just-unfloated A (per-seq
    // resize-applied settle with its repeat cycle at press 0) and
    // move the split A shares with its neighbour. An unfloat-only
    // control fixture proves the allocation change is the resize's,
    // never the unfloat's alone.
    // A is the rightmost tile after unfloat: resize left to reach a
    // neighbour. Resizing right refuses on geometry, not float state.
    let mut control = fifo_seeded("unfloat-resize-control");
    seed_floating_a(&mut control);
    fifo_dispatch(
        &mut control,
        101,
        vec![float_intent(Some(origin_a()), stamp(101, 0))],
    );
    assert!(
        !floating_of(&control, "w-a"),
        "control unfloated A: {:?}",
        fifo_log_lines(&control)
    );
    let control_allocs = allocations_map(&control);
    fifo_teardown(control);

    let mut fx = fifo_seeded("unfloat-resize");
    seed_floating_a(&mut fx);
    let before = fx.state.world.next_command_seq();
    let s = stamp(101, 0);
    fifo_dispatch(
        &mut fx,
        101,
        vec![
            float_intent(Some(origin_a()), s),
            resize_intent_dir(
                tiler_core::directional::Direction::Left,
                Some(origin_a()),
                s,
            ),
        ],
    );
    assert_eq!(
        fx.state.world.next_command_seq() - before,
        2,
        "unfloat and resize both allocated: {:?}",
        fifo_log_lines(&fx)
    );
    assert!(
        !floating_of(&fx, "w-a"),
        "A unfloated back to tiled: {:?}",
        fifo_log_lines(&fx)
    );
    let lines = fifo_log_lines(&fx);
    assert!(
        !lines
            .iter()
            .any(|line| line["outcome"] == "resize-refused-floating"),
        "no pre-cut floating veto: {lines:?}"
    );
    let resize_line = lines
        .iter()
        .rev()
        .find(|line| line["event"] == serde_json::json!("resize"))
        .expect("resize settle line");
    assert_eq!(
        resize_line["outcome"],
        serde_json::json!("resize-applied"),
        "trailing resize applies to the just-unfloated A: {lines:?}"
    );
    assert_eq!(
        resize_line["press_index"],
        serde_json::json!(0),
        "trailing resize counts from press 0: {lines:?}"
    );
    assert!(
        fx.state.resize_repeat.is_none(),
        "no stale resize-repeat churn keyed on stamped A"
    );
    let after_allocs = allocations_map(&fx);
    assert!(
        after_allocs.get("w-a") != control_allocs.get("w-a"),
        "resize moved A's split: control={control_allocs:?} after={after_allocs:?} lines={lines:?}"
    );
    assert!(
        after_allocs.get("w-b") != control_allocs.get("w-b")
            || after_allocs.get("w-c") != control_allocs.get("w-c"),
        "a neighbour allocation moved with A's resize: control={control_allocs:?} after={after_allocs:?}"
    );
    fifo_teardown(fx);
}

#[test]
fn fifo_origin_none_select_then_focus_right() {
    // B2: the cut is stamped on a nonzero unmanaged foreground
    // (origin None). After Select ws2 focuses its remembered window,
    // the trailing origin-None Focus Right rides CurrentFocus instead
    // of degrading to a NoFocus direction-only command (which never
    // selects a current-workspace window).
    let mut fx = fifo_seeded("origin-none-focus");
    seed_ws2_window(&mut fx);
    fifo_dispatch(
        &mut fx,
        103,
        vec![send_intent(2, origin_c(), stamp(103, 0))],
    );
    assert_eq!(workspace_of(&fx, "w-c"), workspace_of(&fx, "w-b"));
    let before = fx.state.world.next_command_seq();
    super::world_tick::reset_command_apply_count();
    let desktop = stamp(999, 0);
    fifo_dispatch(
        &mut fx,
        999,
        vec![
            select_intent(2, desktop),
            focus_dir(
                SnapOp::Focus,
                tiler_core::directional::Direction::Right,
                None,
                desktop,
            ),
        ],
    );
    assert_eq!(
        fx.state.world.next_command_seq() - before,
        2,
        "select and focus both allocated: {:?}",
        fifo_log_lines(&fx)
    );
    assert_eq!(
        super::world_tick::command_apply_count(),
        1,
        "one cut, one apply"
    );
    assert_eq!(fifo_view(&fx).as_deref(), Some("ws-2"));
    assert_eq!(
        fx.state
            .world
            .last_reply()
            .expect("reply retained")
            .focus_request
            .as_ref()
            .and_then(|request| request.target.window_id().map(|window| window.0.clone())),
        Some("w-c".to_owned()),
        "trailing focus moves ws2 focus B->C via CurrentFocus: {:?}",
        fifo_log_lines(&fx)
    );
    fifo_teardown(fx);
}

#[test]
fn fifo_focus_from_floating_then_resize_refused_honest() {
    // B2 refusal honesty: [Focus Right (float A -> float B), Resize]
    // - the trailing resize is submitted (no pre-cut veto on A's
    // floating state) but core refuses a floating subject, and the
    // settle must say so from the typed per-entry result instead of
    // claiming applied on slot presence. (Float-origin focus targets
    // floating candidates only, so B is seeded floating.)
    let mut fx = fifo_seeded("focus-floating-resize-refused");
    seed_floating_a(&mut fx);
    seed_floating_b(&mut fx);
    fifo_inject(&fx.observed, 101);
    let before = fx.state.world.next_command_seq();
    let s = stamp(101, 0);
    fifo_dispatch(
        &mut fx,
        101,
        vec![
            focus_dir(
                SnapOp::Focus,
                tiler_core::directional::Direction::Right,
                Some(origin_a()),
                s,
            ),
            resize_intent(Some(origin_a()), s),
        ],
    );
    assert_eq!(
        fx.state.world.next_command_seq() - before,
        2,
        "focus and resize both allocated: {:?}",
        fifo_log_lines(&fx)
    );
    let lines = fifo_log_lines(&fx);
    assert!(
        !lines
            .iter()
            .any(|line| line["outcome"] == "resize-refused-floating"),
        "no pre-cut floating veto: {lines:?}"
    );
    assert!(
        !lines.iter().any(|line| {
            line["event"] == serde_json::json!("resize")
                && line["outcome"] == serde_json::json!("resize-applied")
        }),
        "a core refusal must not be reported applied: {lines:?}"
    );
    let resize_line = lines
        .iter()
        .find(|line| line["event"] == serde_json::json!("resize"))
        .expect("resize settle line");
    assert_eq!(
        resize_line["outcome"],
        serde_json::json!("resize-refused"),
        "settle consults the typed Rejected result: {lines:?}"
    );
    // Core's layout refusal token ("not-tiled") has no typed
    // CommandRejectKind parse arm, so the sequencer maps it to the
    // closed fallback; the cause still comes from the typed result.
    assert_eq!(
        resize_line["cause"],
        serde_json::json!("operation-refused"),
        "narrow cause from the typed result: {lines:?}"
    );
    assert_eq!(
        resize_line["press_index"],
        serde_json::json!(0),
        "trailing resize counts from press 0: {lines:?}"
    );
    assert!(
        fx.state.resize_repeat.is_none(),
        "no stale resize-repeat churn keyed on stamped A"
    );
    assert!(floating_of(&fx, "w-b"), "B still floating: core refused");
    fifo_teardown(fx);
}

#[test]
fn fifo_select_then_resize_applies_to_settled_ws2_window() {
    // B2 success path: [Select ws2, Resize] against settled tiled
    // ws2 windows reaches a tiled execution subject in one cut; the
    // trailing resize must actually apply there (allocation changes),
    // with its repeat cycle at press 0 and no stale churn. (The
    // float-unfloat chain is covered separately by
    // `fifo_unfloat_then_resize_same_cut`.)
    let mut fx = fifo_seeded("select-resize-settled");
    seed_ws2_window(&mut fx);
    fifo_dispatch(
        &mut fx,
        103,
        vec![send_intent(2, origin_c(), stamp(103, 0))],
    );
    // Settle both ws2 flights via recorded accepted attempts (same
    // offline note as the settled-maximize test; no new seam).
    for retained in fx.state.world.engine().retained_transfers() {
        let tiler_core::world_report::TransferKind::Window(window) = &retained.kind else {
            continue;
        };
        fx.state
            .world
            .note_member_attempt(tiler_core::world_report::MemberAttempt {
                operation_id: retained.operation_id.clone(),
                window: window.clone(),
                target_output: retained.target_output.clone(),
                target_workspace: retained.target_workspace.clone(),
                disposition: tiler_core::world_report::MemberDisposition::Called(
                    tiler_core::world_report::FrameSetter::Accepted,
                ),
                pre: Some(tiler_core::world_report::WorkspaceRef::Logical {
                    output: retained.target_output.clone(),
                    workspace: tiler_core::directional::WorkspaceId("ws-1".to_owned()),
                }),
                post: Some(tiler_core::world_report::WorkspaceRef::Logical {
                    output: retained.target_output.clone(),
                    workspace: tiler_core::directional::WorkspaceId(
                        retained.target_workspace.clone(),
                    ),
                }),
                attempt_ms: 0,
            });
    }
    for window in &mut fx.observed {
        if window.token == "w-b" {
            window.visible = Rect {
                x: 8,
                y: 8,
                w: 788,
                h: 584,
            };
            window.outer = window.visible;
            window.insets = crate::tiling::FrameInsets::measure(window.outer, window.visible);
        }
        if window.token == "w-c" {
            window.visible = Rect {
                x: 804,
                y: 8,
                w: 788,
                h: 584,
            };
            window.outer = window.visible;
            window.insets = crate::tiling::FrameInsets::measure(window.outer, window.visible);
        }
    }
    for _ in 0..2 {
        fifo_inject(&fx.observed, 101);
        let settled = super::world_tick::run_observation_tick(
            &mut fx.state,
            &fx.me,
            &fx.store,
            &fx.dir,
            &fx.observed,
            &[],
            &fx.areas,
            0,
            &fx.fulls,
            None,
        )
        .expect("settle observation");
        assert!(settled.ready, "settle observation converges");
    }
    assert_eq!(workspace_of(&fx, "w-b"), Some("ws-2".to_owned()));
    assert_eq!(workspace_of(&fx, "w-c"), Some("ws-2".to_owned()));
    assert!(
        fx.state.world.engine().retained_transfers().is_empty(),
        "settled precondition: no retained flights: {:?}",
        fifo_log_lines(&fx)
    );
    // A singleton select names ws2's remembered focus deterministically
    // for the resize axis choice below.
    let s = stamp(101, 0);
    fifo_dispatch(&mut fx, 101, vec![select_intent(2, s)]);
    let focused_ws2 = fx
        .state
        .world
        .last_reply()
        .and_then(|reply| reply.focus_request.as_ref())
        .and_then(|request| request.target.window_id().map(|window| window.0.clone()))
        .expect("select names ws2 focus");
    assert!(
        focused_ws2 == "w-b" || focused_ws2 == "w-c",
        "ws2 focus is a settled window: {focused_ws2}"
    );
    let before_allocs = allocations_map(&fx);
    let (direction, mode) = if focused_ws2 == "w-b" {
        (
            tiler_core::directional::Direction::Right,
            crate::snapkey::ResizeMode::Outwards,
        )
    } else {
        (
            tiler_core::directional::Direction::Left,
            crate::snapkey::ResizeMode::Inwards,
        )
    };
    let before = fx.state.world.next_command_seq();
    super::world_tick::reset_command_apply_count();
    fifo_dispatch(
        &mut fx,
        101,
        vec![
            select_intent(2, s),
            QueuedSnapEvent::Resize(crate::snapkey::QueuedResizeIntent {
                mode,
                direction,
                edge: SnapEdge::Down,
                origin: Some(origin_a()),
                consumed: true,
                announce: true,
                stamp: s,
                tick: std::time::Instant::now(),
            }),
        ],
    );
    assert_eq!(
        fx.state.world.next_command_seq() - before,
        2,
        "select and resize both allocated: {:?}",
        fifo_log_lines(&fx)
    );
    assert_eq!(super::world_tick::command_apply_count(), 1, "one apply");
    let lines = fifo_log_lines(&fx);
    let resize_line = lines
        .iter()
        .rev()
        .find(|line| line["event"] == serde_json::json!("resize"))
        .expect("resize settle line");
    assert_eq!(
        resize_line["outcome"],
        serde_json::json!("resize-applied"),
        "per-seq successful resize on the settled tiled subject: {lines:?}"
    );
    assert_eq!(
        resize_line["press_index"],
        serde_json::json!(0),
        "trailing resize counts from press 0: {lines:?}"
    );
    assert!(
        fx.state.resize_repeat.is_none(),
        "no stale resize-repeat churn keyed on stamped A"
    );
    let allocs = allocations_map(&fx);
    assert!(
        allocs.get("w-b") != before_allocs.get("w-b")
            || allocs.get("w-c") != before_allocs.get("w-c"),
        "resize changed the ws2 layout: before={before_allocs:?} now={allocs:?} lines={lines:?}"
    );
    assert_eq!(
        allocs.get("w-a"),
        before_allocs.get("w-a"),
        "stamped A untouched by the trailing resize"
    );
    fifo_teardown(fx);
}

/// Turn 1: focus Right A->B, then arm the owned advance the way a
/// proved production finish would (real FFI foreground verify is
/// unavailable offline, so the fixture seam sets it directly).
fn fifo_advance_a_to_b(fx: &mut FifoFixture) {
    fifo_dispatch(
        fx,
        101,
        vec![focus_dir(
            SnapOp::Focus,
            tiler_core::directional::Direction::Right,
            Some(origin_a()),
            stamp(101, 0),
        )],
    );
    fx.state.snap_advance = Some(origin_b());
}

#[test]
fn fifo_send_numbered_continues_across_turns() {
    // B3: Turn-2 numbered send still stamped on A, foreground now B.
    let mut fx = fifo_seeded("send-numbered-continuation");
    fifo_advance_a_to_b(&mut fx);
    let a_home = workspace_of(&fx, "w-a");
    let before = fx.state.world.next_command_seq();
    fifo_dispatch(
        &mut fx,
        102,
        vec![send_intent(2, origin_a(), stamp(101, 0))],
    );
    assert_eq!(
        fx.state.world.next_command_seq() - before,
        1,
        "continued send allocates: {:?}",
        fifo_log_lines(&fx)
    );
    assert_eq!(
        workspace_of(&fx, "w-a"),
        a_home,
        "stamped A is not the send subject"
    );
    assert_eq!(
        workspace_of(&fx, "w-b"),
        Some("ws-2".to_owned()),
        "guard window B was sent to ws2: {:?}",
        fifo_log_lines(&fx)
    );
    fifo_teardown(fx);
}

#[test]
fn fifo_send_relative_continues_across_turns() {
    // B3: Turn-2 relative send still stamped on A, foreground now B.
    let mut fx = fifo_seeded("send-relative-continuation");
    fifo_advance_a_to_b(&mut fx);
    let a_home = workspace_of(&fx, "w-a");
    let before = fx.state.world.next_command_seq();
    fifo_dispatch(
        &mut fx,
        102,
        vec![send_relative_intent(1, origin_a(), stamp(101, 0))],
    );
    assert_eq!(
        fx.state.world.next_command_seq() - before,
        1,
        "continued relative send allocates: {:?}",
        fifo_log_lines(&fx)
    );
    assert_eq!(workspace_of(&fx, "w-a"), a_home, "stamped A stays home");
    assert_ne!(
        workspace_of(&fx, "w-b"),
        a_home,
        "guard window B moved workspace: {:?}",
        fifo_log_lines(&fx)
    );
    fifo_teardown(fx);
}

#[test]
fn fifo_send_directional_continues_across_turns() {
    // B3: Turn-2 directional send still stamped on A, foreground now
    // B. Single-output fixture: core may refuse the cross-output send,
    // but the entry must allocate through the owned guard instead of
    // settling unmanaged at prepare.
    let mut fx = fifo_seeded("send-directional-continuation");
    fifo_advance_a_to_b(&mut fx);
    let before = fx.state.world.next_command_seq();
    fifo_dispatch(
        &mut fx,
        102,
        vec![send_directional_intent(
            tiler_core::directional::Direction::Right,
            origin_a(),
            stamp(101, 0),
        )],
    );
    assert_eq!(
        fx.state.world.next_command_seq() - before,
        1,
        "continued directional send allocates: {:?}",
        fifo_log_lines(&fx)
    );
    let lines = fifo_log_lines(&fx);
    assert!(
        !lines.iter().any(
            |line| line["event"] == serde_json::json!("workspace-output")
                && line["outcome"] == "unmanaged"
        ),
        "owned continuation must not settle unmanaged: {lines:?}"
    );
    fifo_teardown(fx);
}

#[test]
fn fifo_select_then_history_supersedes_select() {
    // N4: an earlier Select superseded by a later History in one cut
    // settles superseded, not ok.
    let mut fx = fifo_seeded("select-history-superseded");
    let before = fx.state.world.next_command_seq();
    let s = stamp(101, 0);
    fifo_dispatch(
        &mut fx,
        101,
        vec![
            select_intent(2, s),
            history_intent(WorkspaceHistoryOp::Next, s),
        ],
    );
    assert_eq!(
        fx.state.world.next_command_seq() - before,
        2,
        "select and history both allocated: {:?}",
        fifo_log_lines(&fx)
    );
    let lines = fifo_log_lines(&fx);
    assert!(
        lines.iter().any(|line| {
            line["event"] == serde_json::json!("workspace")
                && line["outcome"] == serde_json::json!("superseded")
        }),
        "earlier select superseded by later history: {lines:?}"
    );
    assert!(
        lines.iter().any(|line| {
            line["event"] == serde_json::json!("workspace-history")
                && line["outcome"] == serde_json::json!("ok")
        }),
        "later history settles ok: {lines:?}"
    );
    fifo_teardown(fx);
}

#[test]
fn fifo_select_then_maximize_settled_ws2_maximizes_b() {
    // N5 settled counterpart: once w-b's ws2 flight proves, [Select
    // ws2, Maximize] in one cut maximizes w-b; stamped w-a is
    // untouched. Offline, the send's FFI member-attempt readback is
    // unavailable, so the accepted arrival attempt is recorded
    // through the same `note_member_attempt` API command apply uses
    // (no new seam), correlated to the retained transfer itself;
    // the observation tick then settles the flight on raw proof.
    let mut fx = fifo_seeded("select-maximize-settled");
    seed_ws2_window(&mut fx);
    seed_settled_ws2_b(&mut fx);
    let before = fx.state.world.next_command_seq();
    super::world_tick::reset_command_apply_count();
    let s = stamp(101, 0);
    fifo_dispatch(
        &mut fx,
        101,
        vec![select_intent(2, s), maximize_intent(Some(origin_a()), s)],
    );
    assert_eq!(
        fx.state.world.next_command_seq() - before,
        2,
        "select and maximize both allocated in one cut: {:?}",
        fifo_log_lines(&fx)
    );
    assert_eq!(
        super::world_tick::command_apply_count(),
        1,
        "one cut applies once"
    );
    assert_eq!(
        maximized_tokens(&fx),
        vec!["w-b".to_owned()],
        "settled ws2 focus w-b maximizes; w-a unaffected: {:?}",
        fifo_log_lines(&fx)
    );
    assert_eq!(fifo_view(&fx), Some("ws-2".to_owned()));
    let lines = fifo_log_lines(&fx);
    let refusal = lines
        .iter()
        .find(|line| line["event"] == serde_json::json!("maximize-toggle"))
        .expect("maximize settle line");
    assert_eq!(
        refusal["outcome"],
        serde_json::json!("maximized"),
        "{lines:?}"
    );
    assert_eq!(refusal["window"], serde_json::json!("w-b"), "{lines:?}");
    fifo_teardown(fx);
}

/// Arm the stamped-A discriminator for the trailing-bypass tests.
/// A's stored tag and identity stay intact, so
/// `ensure_workspace_assignments` neither drops nor heals A (deleting
/// either is repaired there before prepare runs, which made the old
/// sabotage vacuous). Instead A becomes listed host `a.exe` with no
/// live `child.exe`, while B is the non-host `b.exe`: the former
/// pre-cut revalidation of stamped A fails closed at the hosted
/// gate (`scope-excluded`; fullscreen via `revalidate_target`
/// after its live pid check - offline that check fails closed
/// first on the fake HWND), while the trailing `CurrentFocus`
/// path never revalidates A and executes on B. Observed rows,
/// admitted member identities, and the fake process identities all
/// carry the new exes so every gate reads the same discriminator.
fn arm_stamped_a_hosted_discriminator(fx: &mut FifoFixture) -> crate::native_guards::WindowKey {
    let a_key = fx
        .state
        .member_tokens
        .keys()
        .find(|key| key.hwnd == 101)
        .expect("w-a member key")
        .clone();
    let b_key = fx
        .state
        .member_tokens
        .keys()
        .find(|key| key.hwnd == 102)
        .expect("w-b member key")
        .clone();
    for (key, exe) in [(&a_key, "a.exe"), (&b_key, "b.exe")] {
        fx.state
            .member_identity
            .get_mut(key)
            .expect("seeded member identity intact")
            .exe_path = exe.to_owned();
        fx.observed
            .iter_mut()
            .find(|window| window.hwnd == key.hwnd)
            .expect("seeded observed row")
            .identity
            .exe_path = exe.to_owned();
        crate::product_hide::sys::fake::with_mut(key.hwnd, |window| {
            window.process.exe_path = exe.to_owned();
        })
        .expect("seeded fake window");
    }
    fx.state.scope_hosts = vec![crate::tiling::ScopeHostChild {
        host: "a.exe".to_owned(),
        child: "child.exe".to_owned(),
    }];
    assert_eq!(
        fx.state.member_tags.get(&a_key).map(String::as_str),
        Some("tag-101"),
        "precondition: A's stored tag intact, so assignment reconciliation does not drop/heal A"
    );
    a_key
}

/// Exact intact member state for stamped A after a bypassed cut: the
/// original token, tag, identity (now `a.exe`), and home, not merely
/// a re-admitted `member_tokens` entry under a fresh token.
fn assert_stamped_a_intact(fx: &FifoFixture, a_key: &crate::native_guards::WindowKey) {
    assert_eq!(
        fx.state.member_tokens.get(a_key).map(String::as_str),
        Some("w-a"),
        "A's token exact: {:?}",
        fifo_log_lines(fx)
    );
    assert_eq!(
        fx.state.member_tags.get(a_key).map(String::as_str),
        Some("tag-101"),
        "A's stored tag exact: {:?}",
        fifo_log_lines(fx)
    );
    let identity = fx
        .state
        .member_identity
        .get(a_key)
        .expect("A's identity intact");
    assert_eq!(
        (
            identity.pid,
            identity.process_creation.as_str(),
            identity.exe_path.as_str(),
            identity.user_sid.as_str(),
            identity.session_id,
        ),
        (
            9101,
            "c-101",
            "a.exe",
            fx.me.user_sid.as_str(),
            fx.me.session_id
        ),
        "A's identity exact: {:?}",
        fifo_log_lines(fx)
    );
    let home = fx.state.member_home(a_key).expect("A's home intact");
    assert_eq!(
        (home.output.as_str(), home.workspace.as_str(), home.hidden),
        ("DEV1", "ws-1", false),
        "A's home exact: {:?}",
        fifo_log_lines(fx)
    );
}

#[test]
fn fifo_select_then_fullscreen_bypasses_stamped_a_revalidation() {
    // [Select ws2, Fullscreen(Some(A))] in one cut: the trailing
    // fullscreen goes straight to CurrentFocus after the cut fence, so
    // eligible settled B is toggled even though A would fail pre-cut
    // revalidation (listed host a.exe, no live child.exe; offline
    // `revalidate_target` fails closed at its pid check first) - and
    // A's intact member state is NOT dropped by the bypassed check.
    let mut fx = fifo_seeded("select-fullscreen-bypass");
    seed_ws2_window(&mut fx);
    seed_settled_ws2_b(&mut fx);
    let a_key = arm_stamped_a_hosted_discriminator(&mut fx);
    let before = fx.state.world.next_command_seq();
    super::world_tick::reset_command_apply_count();
    let s = stamp(101, 0);
    fifo_dispatch(
        &mut fx,
        101,
        vec![select_intent(2, s), fullscreen_intent(Some(origin_a()), s)],
    );
    assert_eq!(
        fx.state.world.next_command_seq() - before,
        2,
        "select and fullscreen both allocated: {:?}",
        fifo_log_lines(&fx)
    );
    assert_eq!(super::world_tick::command_apply_count(), 1, "one apply");
    assert_eq!(fifo_view(&fx), Some("ws-2".to_owned()));
    assert_eq!(
        tokens_with_property(&fx, StateProperty::Fullscreen),
        vec!["w-b".to_owned()],
        "executed B fullscreened, stamped A untouched: {:?}",
        fifo_log_lines(&fx)
    );
    assert_stamped_a_intact(&fx, &a_key);
    let lines = fifo_log_lines(&fx);
    assert!(
        !lines
            .iter()
            .any(|line| line["outcome"] == "identity-changed"),
        "no pre-cut A identity veto in this cut: {lines:?}"
    );
    let fs_line = lines
        .iter()
        .rev()
        .find(|line| line["event"] == serde_json::json!("fullscreen-toggle"))
        .expect("fullscreen settle line");
    assert_eq!(
        fs_line["outcome"],
        serde_json::json!("accepted"),
        "{lines:?}"
    );
    assert_eq!(
        fs_line["target"],
        serde_json::json!("fullscreen"),
        "{lines:?}"
    );
    assert_eq!(fs_line["window"], serde_json::json!("w-b"), "{lines:?}");
    assert_eq!(
        fs_line["origin"],
        serde_json::json!("w-a"),
        "stamped origin kept as log provenance: {lines:?}"
    );
    fifo_teardown(fx);
}

#[test]
fn fifo_select_then_sticky_bypasses_stamped_a_revalidation() {
    // Same authority shape as fullscreen: [Select ws2, Sticky(Some(A))]
    // must make B sticky and preserve A's intact member state. The
    // reply has no Sticky state target, so the settle does not name a
    // window. The old chord resolver would fail closed
    // `scope-excluded` on stamped A (listed host a.exe, no child.exe).
    let mut fx = fifo_seeded("select-sticky-bypass");
    seed_ws2_window(&mut fx);
    seed_settled_ws2_b(&mut fx);
    let a_key = arm_stamped_a_hosted_discriminator(&mut fx);
    let before = fx.state.world.next_command_seq();
    let s = stamp(101, 0);
    fifo_dispatch(
        &mut fx,
        101,
        vec![select_intent(2, s), sticky_intent(Some(origin_a()), s)],
    );
    assert_eq!(
        fx.state.world.next_command_seq() - before,
        2,
        "select and sticky both allocated: {:?}",
        fifo_log_lines(&fx)
    );
    // Sticky-on converts the tiled B into a floating Above row in this
    // fixture (no Sticky-property state target is published), so the
    // reply witness is Above+floating on B, untouched A.
    assert_eq!(
        tokens_with_property(&fx, StateProperty::Above),
        vec!["w-b".to_owned()],
        "executed B stickied (Above), stamped A untouched: {:?}",
        fifo_log_lines(&fx)
    );
    assert!(
        floating_of(&fx, "w-b") && !floating_of(&fx, "w-a"),
        "B converted to the sticky float, A still tiled: {:?}",
        fifo_log_lines(&fx)
    );
    assert_stamped_a_intact(&fx, &a_key);
    let lines = fifo_log_lines(&fx);
    let sticky_line = lines
        .iter()
        .rev()
        .find(|line| line["event"] == serde_json::json!("sticky-toggle"))
        .expect("sticky settle line");
    assert_eq!(
        sticky_line["outcome"],
        serde_json::json!("accepted"),
        "{lines:?}"
    );
    // No Sticky state target with this entry's command_seq exists in
    // the shared reply, so no executed window is claimed and the
    // target stays the generic toggle label (the Above/floating reply
    // witness above proves B was the sticky subject).
    assert_eq!(
        sticky_line["target"],
        serde_json::json!("sticky"),
        "{lines:?}"
    );
    assert_eq!(
        sticky_line["origin"],
        serde_json::json!("w-a"),
        "stamped origin kept as log provenance: {lines:?}"
    );
    fifo_teardown(fx);
}

#[test]
fn fifo_recycled_origin_behind_raw_head_refuses_whole_cut() {
    // Raw-head fence: the head is origin-None stamped on the live raw
    // foreground, so raw equality passes - but a later entry's stamped
    // origin is recycled (fresh triple gone). That later provenance
    // failure refuses the WHOLE cut foreground-changed, allocates
    // nothing, and clears any owned advance: a recycled managed stamp
    // cannot hide behind the raw-matching head. Stamp identity only -
    // no eligibility check on the stamped window is involved.
    let mut fx = fifo_seeded("recycled-behind-raw-head");
    let before = fx.state.world.next_command_seq();
    super::world_tick::reset_command_apply_count();
    fx.state.snap_advance = Some(origin_c());
    let s = stamp(101, 0);
    let recycled_a = SnapOrigin {
        hwnd: 101,
        token: "w-a".to_owned(),
        pid: 9101,
        creation: "c-recycled".to_owned(),
    };
    fifo_dispatch(
        &mut fx,
        101,
        vec![select_intent(2, s), fullscreen_intent(Some(recycled_a), s)],
    );
    assert_eq!(
        fx.state.world.next_command_seq() - before,
        0,
        "recycled origin behind a raw head must refuse the whole cut"
    );
    assert_eq!(
        super::world_tick::command_apply_count(),
        0,
        "refused cut applies nothing"
    );
    assert!(
        fx.state.snap_advance.is_none(),
        "whole-cut refusal clears the owned advance"
    );
    let lines = fifo_log_lines(&fx);
    assert_eq!(
        lines
            .iter()
            .filter(|line| line["outcome"] == "foreground-changed")
            .count(),
        2,
        "both entries settle foreground-changed: {lines:?}"
    );
    fifo_teardown(fx);
}

#[test]
fn fifo_fresh_head_trailing_recycled_origin_still_executes() {
    // With a fresh Some(origin) head there is no per-trailing
    // provenance re-check: a trailing entry whose stamped origin is
    // recycled still executes on CurrentFocus (the head fence already
    // established cut authority; the trailing stamp is provenance only).
    let mut fx = fifo_seeded("fresh-head-trailing-recycled");
    let before = fx.state.world.next_command_seq();
    let s = stamp(101, 0);
    let recycled_a = SnapOrigin {
        hwnd: 101,
        token: "w-a".to_owned(),
        pid: 9101,
        creation: "c-recycled".to_owned(),
    };
    fifo_dispatch(
        &mut fx,
        101,
        vec![
            focus_origin(SnapOp::Focus, Some(origin_a()), s),
            focus_dir(
                SnapOp::Focus,
                tiler_core::directional::Direction::Right,
                Some(recycled_a),
                s,
            ),
        ],
    );
    assert_eq!(
        fx.state.world.next_command_seq() - before,
        2,
        "both focuses allocated despite the trailing recycled stamp: {:?}",
        fifo_log_lines(&fx)
    );
    let lines = fifo_log_lines(&fx);
    assert!(
        !lines.iter().any(|line| {
            line["event"] == serde_json::json!("snap")
                && matches!(
                    line["outcome"].as_str(),
                    Some("foreground-changed" | "origin-vanished")
                )
        }),
        "no trailing provenance veto behind a fresh head: {lines:?}"
    );
    fifo_teardown(fx);
}

#[test]
fn fifo_history_then_select_supersedes_history() {
    // N6: merged [History, Select] - the earlier history settles
    // superseded by the admitted later select; the select settles ok.
    let mut fx = fifo_seeded("history-select-superseded");
    let before = fx.state.world.next_command_seq();
    let s = stamp(101, 0);
    fifo_dispatch(
        &mut fx,
        101,
        vec![
            history_intent(WorkspaceHistoryOp::Next, s),
            select_intent(2, s),
        ],
    );
    assert_eq!(
        fx.state.world.next_command_seq() - before,
        2,
        "history and select both allocated: {:?}",
        fifo_log_lines(&fx)
    );
    let lines = fifo_log_lines(&fx);
    assert!(
        lines.iter().any(|line| {
            line["event"] == serde_json::json!("workspace-history")
                && line["outcome"] == serde_json::json!("superseded")
        }),
        "earlier history superseded by later select: {lines:?}"
    );
    assert!(
        lines.iter().any(|line| {
            line["event"] == serde_json::json!("workspace")
                && line["outcome"] == serde_json::json!("ok")
        }),
        "later select settles ok: {lines:?}"
    );
    assert_eq!(fifo_view(&fx), Some("ws-2".to_owned()));
    fifo_teardown(fx);
}

#[test]
fn fifo_rejected_later_select_does_not_supersede_earlier() {
    // N1: [Select ws2, Select ws9] - the later select is typed-Rejected
    // by core (unknown selection), so it must NOT supersede the earlier
    // admitted select: the earlier settles ok, the later rejected with
    // its typed cause.
    let mut fx = fifo_seeded("rejected-later-select");
    let before = fx.state.world.next_command_seq();
    let s = stamp(101, 0);
    fifo_dispatch(&mut fx, 101, vec![select_intent(2, s), select_intent(9, s)]);
    assert_eq!(
        fx.state.world.next_command_seq() - before,
        2,
        "both selects allocated: {:?}",
        fifo_log_lines(&fx)
    );
    let lines = fifo_log_lines(&fx);
    let earlier = lines
        .iter()
        .find(|line| line["event"] == serde_json::json!("workspace") && line["index"] == 2)
        .expect("earlier select line");
    assert_eq!(
        earlier["outcome"],
        serde_json::json!("ok"),
        "rejected later select cannot supersede the earlier admitted one: {lines:?}"
    );
    let later = lines
        .iter()
        .find(|line| line["event"] == serde_json::json!("workspace") && line["index"] == 9)
        .expect("later select line");
    assert_eq!(later["outcome"], serde_json::json!("rejected"), "{lines:?}");
    assert_eq!(
        later["cause"],
        serde_json::json!("selection-unknown"),
        "typed core rejection cause by command slot: {lines:?}"
    );
    assert_eq!(fifo_view(&fx), Some("ws-2".to_owned()));
    fifo_teardown(fx);
}

#[test]
fn fifo_migrate_refusal_logs_typed_cause() {
    // N5: a core-refused migrate carries the typed rejection cause on
    // its settle line (outcome vocabulary stays migrate-unverified,
    // shared with the CLI route), never a bare unverified guess.
    let mut fx = fifo_seeded("migrate-refused-cause");
    let s = stamp(101, 0);
    fifo_dispatch(
        &mut fx,
        101,
        vec![migrate_intent(tiler_core::directional::Direction::Right, s)],
    );
    let lines = fifo_log_lines(&fx);
    let migrate_line = lines
        .iter()
        .rev()
        .find(|line| line["event"] == serde_json::json!("workspace-migrate"))
        .expect("migrate settle line");
    assert_eq!(
        migrate_line["outcome"],
        serde_json::json!("migrate-unverified"),
        "shared tick/CLI settle vocabulary: {lines:?}"
    );
    assert_eq!(
        migrate_line["cause"],
        serde_json::json!("migration-refused"),
        "typed core refusal cause: {lines:?}"
    );
    fifo_teardown(fx);
}

#[test]
fn fifo_nonfinal_focus_settles_focus_ok_not_unchanged() {
    // N2: [Focus Left, Focus Left] on stamped A in one cut (layout
    // order B-C-A, so Left moves A->C->B and both presses admit). The
    // non-final focus is admitted, but the shared final reply
    // correlates its focus request only to the final entry, so the
    // first settle must be focus-ok on admission - never "unchanged"
    // guessed from the missing correlation (and no native verification
    // is claimed for it; the final entry's settle owns that).
    let mut fx = fifo_seeded("nonfinal-focus-ok");
    let before = fx.state.world.next_command_seq();
    let s = stamp(101, 0);
    let left = tiler_core::directional::Direction::Left;
    fifo_dispatch(
        &mut fx,
        101,
        vec![
            focus_dir(SnapOp::Focus, left, Some(origin_a()), s),
            focus_dir(SnapOp::Focus, left, Some(origin_a()), s),
        ],
    );
    assert_eq!(
        fx.state.world.next_command_seq() - before,
        2,
        "both focuses allocated: {:?}",
        fifo_log_lines(&fx)
    );
    let lines = fifo_log_lines(&fx);
    let snap_lines: Vec<_> = lines
        .iter()
        .filter(|line| line["event"] == serde_json::json!("snap"))
        .collect();
    assert_eq!(snap_lines.len(), 2, "two focus settles: {lines:?}");
    assert_eq!(
        snap_lines[0]["outcome"],
        serde_json::json!("focus-ok"),
        "non-final admitted focus: {lines:?}"
    );
    assert!(
        !snap_lines.iter().any(|line| line["outcome"] == "unchanged"),
        "no unchanged guess from the shared reply: {lines:?}"
    );
    fifo_teardown(fx);
}

#[test]
fn fifo_final_select_clears_advance() {
    // N4: [Float A, Select ws2] presets an owned advance; the float
    // finish never touches it, but the final command (Select) verifies
    // no directional focus/move target, so no advance survives the cut.
    let mut fx = fifo_seeded("final-select-clears-advance");
    fx.state.snap_advance = Some(origin_b());
    let before = fx.state.world.next_command_seq();
    let s = stamp(101, 0);
    fifo_dispatch(
        &mut fx,
        101,
        vec![float_intent(Some(origin_a()), s), select_intent(2, s)],
    );
    assert_eq!(
        fx.state.world.next_command_seq() - before,
        2,
        "float and select both allocated: {:?}",
        fifo_log_lines(&fx)
    );
    assert!(
        fx.state.snap_advance.is_none(),
        "final non-directional command clears the owned advance"
    );
    assert_eq!(fifo_view(&fx), Some("ws-2".to_owned()));
    fifo_teardown(fx);
}
