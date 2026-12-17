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

/// Move w-b into workspace 2 through the production FIFO (singleton
/// send), so ws2 has a remembered focused window to act on.
fn seed_ws2_window(fx: &mut FifoFixture) {
    fifo_dispatch(fx, 102, vec![send_intent(2, origin_b(), stamp(102, 0))]);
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
            .map(|request| request.target.0.clone()),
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
    // refuses a toggle while the select's retained transfer targets
    // that window (transfer-in-flight), so nothing maximizes yet and
    // crucially the stamped w-a is not toggled either.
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
    if fx.state.active_output.is_empty() {
        fx.state.active_output = "DEV1".to_owned();
    }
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
