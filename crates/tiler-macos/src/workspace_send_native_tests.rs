//! Native send trace-line tests: the metadata-only leg/event/readback
//! lines carry exact IDs, geometry, and elapsed timing — never
//! titles, content, or paths. Every line joins the fixed product route plus
//! the operation identity and both clocks (leg-relative `t_ms` plus the
//! process-common `now_ms`), so admission, proof, drag, release, settle,
//! topology, reread, and reconcile phases correlate across threads.
//! No live touch: every line is pure over explicit inputs.

use std::cell::Cell;
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crate::dock_swipe_select::{FullRow, PairsPosted, PinnedLegs, SwipePoster, SwipeTopology};
use crate::ffi::SpaceSelectWake;
use crate::space_drag_transfer::DragStep;
use crate::workspace_select::{DispatchError, SelectGates, SelectionSnapshot};
use crate::workspace_send_native::{
    SEND_ROUTE_BRIDGED, SEND_ROUTE_DRAG, execute_send_select_tail, format_native_key_line,
    format_native_leg_begin_line, format_native_mouse_line, format_native_phase_line,
    format_native_readback_line, native_step_name, send_now_ms,
};
use tiler_core::world_report::FrameSetter;

fn frame() -> crate::ffi::AxFrame {
    crate::ffi::AxFrame {
        x: 100.0,
        y: 200.0,
        w: 800.0,
        h: 600.0,
    }
}

#[test]
fn step_names_match_the_diagnostic_kind_vocabulary() {
    assert_eq!(native_step_name(DragStep::MouseMove), "mouse-move");
    assert_eq!(native_step_name(DragStep::MouseDown), "mouse-down");
    assert_eq!(native_step_name(DragStep::MouseDragged), "mouse-dragged");
    assert_eq!(native_step_name(DragStep::MouseUp), "mouse-up");
    // Chord steps never travel the mouse vocabulary here.
    assert_eq!(native_step_name(DragStep::ChordDown), "mouse-unknown");
    assert_eq!(native_step_name(DragStep::ChordUp), "mouse-unknown");
}

#[test]
fn product_routes_are_fixed_drag_and_bridged() {
    // Drag is the legacy route; bridged is the fast route (exactly one
    // direct native move plus the Dock-swipe exact-SID selection, no
    // mouse/key posts). Both are fixed literals so log joins never guess.
    assert_eq!(SEND_ROUTE_DRAG, "drag");
    assert_eq!(SEND_ROUTE_BRIDGED, "bridged");
}

#[test]
fn bridged_phase_lines_join_route_op_revision_and_both_clocks() {
    assert_eq!(
        format_native_phase_line("bridged", "dispatch", "op-3", Some(77), 12, 9112),
        "tiler-macos send route=bridged phase=dispatch op=op-3 revision=Some(77) t_ms=12 now_ms=9112",
    );
    assert_eq!(
        format_native_phase_line("bridged", "select", "op-3", Some(77), 200, 9300),
        "tiler-macos send route=bridged phase=select op=op-3 revision=Some(77) t_ms=200 now_ms=9300",
    );
    assert_eq!(
        format_native_phase_line("bridged", "arrival", "op-3", Some(77), 900, 9900),
        "tiler-macos send route=bridged phase=arrival op=op-3 revision=Some(77) t_ms=900 now_ms=9900",
    );
}

#[test]
fn phase_line_joins_route_phase_op_revision_and_both_clocks() {
    assert_eq!(
        format_native_phase_line("drag", "proof", "op-3", Some(77), 0, 9100),
        "tiler-macos send route=drag phase=proof op=op-3 revision=Some(77) t_ms=0 now_ms=9100",
    );
    assert_eq!(
        format_native_phase_line("drag", "reread", "op-3", Some(77), 34, 9134),
        "tiler-macos send route=drag phase=reread op=op-3 revision=Some(77) t_ms=34 now_ms=9134",
    );
    // Pre-selection topology lines carry no op, no leg clock, and no route
    // claim (the owner chooses bridged-first with drag fallback later).
    assert_eq!(
        format_native_phase_line("unselected", "topology", "none", Some(77), 0, 9000),
        "tiler-macos send route=unselected phase=topology op=none revision=Some(77) t_ms=0 now_ms=9000",
    );
    // Unknown revision renders explicit (never guessed).
    assert_eq!(
        format_native_phase_line("drag", "reconcile", "op-3", None, 1200, 9200),
        "tiler-macos send route=drag phase=reconcile op=op-3 revision=None t_ms=1200 now_ms=9200",
    );
}

#[test]
fn leg_begin_pins_goal_grab_frame_and_relative_offset() {
    assert_eq!(
        format_native_leg_begin_line(277, (500.0, 400.0), frame(), "op-3", Some(77), 0, 9100),
        "tiler-macos send native route=drag phase=drag-start op=op-3 revision=Some(77) goal=277 grab=(500,400) frame=(100,200,800,600) rel=(400,200) t_ms=0 now_ms=9100",
    );
}

#[test]
fn mouse_line_carries_elapsed_point_and_frame_relative_offset() {
    assert_eq!(
        format_native_mouse_line(
            "mouse-down",
            12,
            (500.0, 400.0),
            Some(frame()),
            "op-3",
            9112
        ),
        "tiler-macos send native route=drag phase=drag ev=mouse-down op=op-3 t_ms=12 now_ms=9112 pt=(500,400) rel=(400,200)",
    );
    // Frameless posts still trace the point (never a guessed relative).
    assert_eq!(
        format_native_mouse_line("mouse-move", 3, (500.0, 400.0), None, "op-3", 9103),
        "tiler-macos send native route=drag phase=drag ev=mouse-move op=op-3 t_ms=3 now_ms=9103 pt=(500,400)",
    );
}

#[test]
fn key_line_carries_only_lifecycle_operation_and_timing() {
    assert_eq!(
        format_native_key_line("chord-down", 63, "op-3", 9163),
        "tiler-macos send native route=drag phase=chord ev=chord-down op=op-3 t_ms=63 now_ms=9163",
    );
    assert_eq!(
        format_native_key_line("key-up", 470, "op-3", 9570),
        "tiler-macos send native route=drag phase=chord ev=key-up op=op-3 t_ms=470 now_ms=9570",
    );
}

#[test]
fn readback_line_distinguishes_baseline_from_change() {
    assert_eq!(
        format_native_readback_line(
            "drag",
            900,
            &Some(vec![1, 277]),
            &Some(1),
            false,
            "op-3",
            Some(77),
            9900
        ),
        "tiler-macos send native route=drag phase=settle op=op-3 revision=Some(77) t_ms=900 now_ms=9900 membership=Some([1, 277]) current=Some(1) changed=false",
    );
    assert_eq!(
        format_native_readback_line(
            "drag",
            1100,
            &Some(vec![277]),
            &Some(277),
            true,
            "op-3",
            Some(77),
            10100
        ),
        "tiler-macos send native route=drag phase=settle op=op-3 revision=Some(77) t_ms=1100 now_ms=10100 membership=Some([277]) current=Some(277) changed=true",
    );
    // Unreadable legs render as None (unknown, never guessed).
    assert_eq!(
        format_native_readback_line("drag", 3000, &None, &None, true, "op-3", None, 12000),
        "tiler-macos send native route=drag phase=settle op=op-3 revision=None t_ms=3000 now_ms=12000 membership=None current=None changed=true",
    );
    // The fast route joins on bridged, never a hardcoded drag.
    assert_eq!(
        format_native_readback_line(
            "bridged",
            900,
            &Some(vec![277]),
            &Some(277),
            false,
            "op-3",
            Some(77),
            9900
        ),
        "tiler-macos send native route=bridged phase=settle op=op-3 revision=Some(77) t_ms=900 now_ms=9900 membership=Some([277]) current=Some(277) changed=false",
    );
}

#[test]
fn process_clock_is_monotonic() {
    // The shared attribution clock never runs backwards across calls on
    // this thread (same origin as the eligibility store).
    let first = send_now_ms();
    let second = send_now_ms();
    assert!(second >= first);
    assert_eq!(send_now_ms(), crate::input_eligibility::now_ms());
}

#[test]
fn producer_path_emits_every_phase_with_both_clocks_and_no_new_unsafe() {
    // Phase attribution producer guard: the live backend emits the
    // topology/proof/reread/release/reconcile boundaries (drag) plus the
    // dispatch/select/arrival boundaries (fast bridged) on the
    // metadata-only lines with the shared clock, posts only through the
    // maintained HID wrappers, never touches the fixture post target, and
    // keeps the module unsafe ban.
    let source = include_str!("workspace_send_native.rs");
    for phase in [
        "topology",
        "proof",
        "reread",
        "release",
        "reconcile",
        "dispatch",
        "select",
        "arrival",
    ] {
        assert!(
            source.contains(&format!("\"{phase}\"")),
            "live backend must emit the {phase} phase boundary"
        );
    }
    for token in ["send_now_ms", "phase_op", "phase_revision"] {
        assert!(
            source.contains(token),
            "phase lines must join on op/revision plus the shared clock ({token})"
        );
    }
    assert!(
        source.contains("hid_mouse_post") && source.contains("hid_key_post"),
        "managed posts reuse the maintained ffi posting wrappers"
    );
    assert!(
        !source.contains("OwnedPostTarget::"),
        "managed product path must not touch the fixture post target"
    );
    assert!(
        source.contains("forbid(unsafe_code)") && !source.contains("unsafe "),
        "no new unsafe on the managed path"
    );
}

// -- macOS 27 zero-post Mission Control fallback fences ----------------------

const SEND_TAIL_UUID: &str = "550E8400-E29B-41D4-A716-446655440000";

/// One exact send-tail row, then no further reads. The targeted branch
/// fences this row and dispatches the scripted hook without a settle.
struct SendTailTopo {
    rows: VecDeque<Result<FullRow, String>>,
    /// Set the caller's stop flag inside the row read: models a cancel
    /// landing between the entry fence and the targeted post.
    cancel_on_row: Option<Arc<AtomicBool>>,
}

impl SwipeTopology for SendTailTopo {
    fn display_count(&mut self) -> Result<usize, String> {
        Ok(1)
    }

    fn fresh_full_row(&mut self) -> Result<FullRow, String> {
        if let Some(flag) = self.cancel_on_row.as_ref() {
            flag.store(true, Ordering::SeqCst);
        }
        self.rows.pop_front().expect("scripted send tail row")
    }

    fn revision(&mut self) -> Option<u64> {
        None
    }
}

struct SendTailPoster {
    reply: Option<Result<(), DispatchError>>,
    targeted_calls: Vec<(u64, u64)>,
    classic_posts: usize,
    /// Set the caller's stop flag during the targeted post: models a stop
    /// request arriving while the primary attempt is in flight.
    cancel_on_post: Option<Arc<AtomicBool>>,
    /// Cancel the shared job latch during the targeted post.
    cancel_latch_on_post: bool,
}

impl SwipePoster for SendTailPoster {
    fn post_pairs(&mut self, _sign: f64, _pairs: usize) -> PairsPosted {
        self.classic_posts += 1;
        PairsPosted {
            began_posted: 0,
            ended_posted: 0,
            pending_sign: None,
            error: None,
        }
    }

    fn release(&mut self, _sign: f64) -> Result<(), String> {
        Ok(())
    }

    fn fence(&mut self, _display_id: &str) -> Result<(), String> {
        Ok(())
    }

    fn post_targeted_27(
        &mut self,
        job: &crate::dock_swipe_select::TargetedSwipeJob<'_>,
        _topo: &mut dyn SwipeTopology,
        latch: &crate::ffi::SpaceSelectLatch,
        _cancel: &AtomicBool,
    ) -> Result<(), DispatchError> {
        self.targeted_calls.push((job.before.current, job.target));
        if let Some(flag) = self.cancel_on_post.as_ref() {
            flag.store(true, Ordering::SeqCst);
        }
        if self.cancel_latch_on_post {
            latch.cancel();
        }
        self.reply.take().expect("scripted targeted reply")
    }

    fn live_targeted_route(&self) -> bool {
        true
    }
}

fn send_tail_row() -> FullRow {
    FullRow {
        detached: None,
        display_id: SEND_TAIL_UUID.to_owned(),
        full_order: vec![11, 12],
        user_spaces: vec![11, 12],
        current: 11,
    }
}

fn send_tail_legs() -> PinnedLegs {
    PinnedLegs {
        display_index: 0,
        pinned_cgid: 7,
        pinned_uuid: SEND_TAIL_UUID.to_owned(),
        published_displays: vec![crate::topology::DisplayGeometry {
            cg_id: 7,
            uuid: Some(SEND_TAIL_UUID.to_owned()),
            cg_bounds: None,
            visible: None,
            scale: 2.0,
        }],
        published_separate: Some(true),
        settle_deadline: Duration::from_millis(100),
    }
}

fn open_send_tail_gates() -> SelectGates {
    SelectGates {
        session_unlocked: true,
        secure_active: false,
        lock_screen: false,
    }
}

/// A fresh gate closing after the primary refusal: Secure Input active.
fn secure_send_tail_gates() -> SelectGates {
    SelectGates {
        session_unlocked: true,
        secure_active: true,
        lock_screen: false,
    }
}

fn send_tail_topo(cancel_on_row: Option<Arc<AtomicBool>>) -> SendTailTopo {
    SendTailTopo {
        rows: VecDeque::from([Ok(send_tail_row())]),
        cancel_on_row,
    }
}

fn send_tail_poster(reply: Result<(), DispatchError>) -> SendTailPoster {
    SendTailPoster {
        reply: Some(reply),
        targeted_calls: Vec::new(),
        classic_posts: 0,
        cancel_on_post: None,
        cancel_latch_on_post: false,
    }
}

#[derive(Clone, Copy)]
enum StopScript {
    None,
    BeforeFlag,
    BeforeLatch,
    DuringRow,
    DuringPrimaryFlag,
    DuringPrimaryLatch,
    DuringProbe,
}

#[derive(Clone, Copy)]
enum GateScript {
    Open,
    ClosedFirst,
    ClosedSecond,
}

#[derive(Clone, Copy)]
enum ProbeScript {
    Closed,
    NotClosed,
    Unreadable,
}

struct TailRun {
    result: Result<(), DispatchError>,
    targeted: Vec<(u64, u64)>,
    classic: usize,
    rows_left: usize,
    probes: usize,
    fallback_calls: usize,
    fallback_current: Option<u64>,
}

#[allow(clippy::too_many_arguments)]
fn run_send_tail<C>(
    gates: &SelectGates,
    topo: &mut SendTailTopo,
    poster: &mut SendTailPoster,
    latch: &crate::ffi::SpaceSelectLatch,
    cancel: &AtomicBool,
    fresh_gates: &mut dyn FnMut() -> SelectGates,
    mc_closed: C,
    fallback: &mut dyn FnMut(&SelectionSnapshot) -> Result<(), DispatchError>,
) -> Result<(), DispatchError>
where
    C: FnOnce() -> Result<bool, crate::mc_probe::McError>,
{
    execute_send_select_tail(
        12,
        Some(27),
        &send_tail_legs(),
        gates,
        topo,
        poster,
        latch,
        cancel,
        fresh_gates,
        mc_closed,
        fallback,
    )
}

/// One scripted zero-post fallback scenario over the real tail: entry
/// gates, a primary targeted reply, the stop signal (before, during the
/// row read, during the primary attempt, or during the probe), the fresh
/// gate sequence, and the MC closed verdict.
fn run_send_tail_case(
    entry_gates: SelectGates,
    reply: Result<(), DispatchError>,
    stop: StopScript,
    gates: GateScript,
    probe: ProbeScript,
) -> TailRun {
    let cancel = Arc::new(AtomicBool::new(matches!(stop, StopScript::BeforeFlag)));
    let latch = SpaceSelectWake::new().subscribe();
    if matches!(stop, StopScript::BeforeLatch) {
        latch.cancel();
    }
    let cancel_on_row = matches!(stop, StopScript::DuringRow).then(|| Arc::clone(&cancel));
    let mut topo = send_tail_topo(cancel_on_row);
    let mut poster = send_tail_poster(reply);
    if matches!(stop, StopScript::DuringPrimaryFlag) {
        poster.cancel_on_post = Some(Arc::clone(&cancel));
    }
    poster.cancel_latch_on_post = matches!(stop, StopScript::DuringPrimaryLatch);
    let probes = Cell::new(0);
    let probe_counter = &probes;
    let probe_cancel = Arc::clone(&cancel);
    let fresh_reads = Cell::new(0);
    let fallback_calls = Cell::new(0);
    let fallback_current = Cell::new(None::<u64>);
    let result = run_send_tail(
        &entry_gates,
        &mut topo,
        &mut poster,
        &latch,
        &cancel,
        &mut || {
            fresh_reads.set(fresh_reads.get() + 1);
            match gates {
                GateScript::ClosedFirst => secure_send_tail_gates(),
                GateScript::ClosedSecond if fresh_reads.get() == 2 => secure_send_tail_gates(),
                GateScript::ClosedSecond | GateScript::Open => open_send_tail_gates(),
            }
        },
        move || {
            probe_counter.set(probe_counter.get() + 1);
            if matches!(stop, StopScript::DuringProbe) {
                probe_cancel.store(true, Ordering::SeqCst);
                return Ok(true);
            }
            match probe {
                ProbeScript::Closed => Ok(true),
                ProbeScript::NotClosed => Ok(false),
                ProbeScript::Unreadable => Err(crate::mc_probe::McError::Blocked(
                    "injected MC probe failure".to_owned(),
                )),
            }
        },
        &mut |before| {
            fallback_calls.set(fallback_calls.get() + 1);
            fallback_current.set(Some(before.current));
            Ok(())
        },
    );
    TailRun {
        result,
        targeted: poster.targeted_calls,
        classic: poster.classic_posts,
        rows_left: topo.rows.len(),
        probes: probes.get(),
        fallback_calls: fallback_calls.get(),
        fallback_current: fallback_current.get(),
    }
}

#[test]
fn send_tail_27_closed_entry_gates_refuse_without_posting() {
    // Every closed entry gate refuses zero-post: no targeted dispatch, no
    // classic payload, no row read, no MC probe, no fallback.
    let cases = [
        (
            "session-locked",
            SelectGates {
                session_unlocked: false,
                secure_active: false,
                lock_screen: false,
            },
        ),
        (
            "secure-active",
            SelectGates {
                session_unlocked: true,
                secure_active: true,
                lock_screen: false,
            },
        ),
        (
            "lock-screen",
            SelectGates {
                session_unlocked: true,
                secure_active: false,
                lock_screen: true,
            },
        ),
    ];
    for (name, gates) in cases {
        let run = run_send_tail_case(
            gates,
            Ok(()),
            StopScript::None,
            GateScript::Open,
            ProbeScript::Closed,
        );
        let error = run.result.expect_err(name);
        assert_eq!(error.setter, FrameSetter::Refused, "{name}");
        assert!(run.targeted.is_empty(), "{name}: no targeted dispatch");
        assert_eq!(run.classic, 0, "{name}: no classic payload");
        assert_eq!(run.rows_left, 1, "{name}: row untouched");
        assert_eq!(run.probes, 0, "{name}: no MC probe");
        assert_eq!(run.fallback_calls, 0, "{name}: no MC fallback");
    }
}

#[test]
fn send_tail_27_stop_signals_refuse_before_posting() {
    // Both stop signals refuse zero-post: before any read, and when the
    // flag lands inside the fresh row read before the poster.
    let cases = [
        ("flag-before-dispatch", StopScript::BeforeFlag, 1),
        ("latch-before-dispatch", StopScript::BeforeLatch, 1),
        ("flag-during-row-read", StopScript::DuringRow, 0),
    ];
    for (name, stop, rows_left) in cases {
        let run = run_send_tail_case(
            open_send_tail_gates(),
            Ok(()),
            stop,
            GateScript::Open,
            ProbeScript::Closed,
        );
        let error = run.result.expect_err(name);
        assert_eq!(error.setter, FrameSetter::Refused, "{name}");
        assert!(run.targeted.is_empty(), "{name}: no targeted dispatch");
        assert_eq!(run.classic, 0, "{name}: no classic payload");
        assert_eq!(run.rows_left, rows_left, "{name}: row-read fence");
        assert_eq!(run.probes, 0, "{name}: no MC probe");
        assert_eq!(run.fallback_calls, 0, "{name}: no MC fallback");
    }
}

#[test]
fn send_tail_27_refused_fence_requires_open_gates_and_stop_signals() {
    // Only a zero-post refusal is fallback-eligible, and then only with
    // fresh open gates plus both stop signals clear before the probe and
    // again at the actuator boundary.
    let cases = [
        (
            "fresh-gate-closed-before-probe",
            StopScript::None,
            GateScript::ClosedFirst,
            0,
        ),
        (
            "fresh-gate-closed-before-fallback",
            StopScript::None,
            GateScript::ClosedSecond,
            1,
        ),
        (
            "flag-during-primary",
            StopScript::DuringPrimaryFlag,
            GateScript::Open,
            0,
        ),
        (
            "latch-during-primary",
            StopScript::DuringPrimaryLatch,
            GateScript::Open,
            0,
        ),
        (
            "cancel-during-mc-probe",
            StopScript::DuringProbe,
            GateScript::Open,
            1,
        ),
    ];
    for (name, stop, gates, probes_expected) in cases {
        let run = run_send_tail_case(
            open_send_tail_gates(),
            Err(DispatchError::refused(
                "Dock swipe target row changed before dispatch",
            )),
            stop,
            gates,
            ProbeScript::Closed,
        );
        let error = run.result.expect_err(name);
        assert_eq!(error.setter, FrameSetter::Refused, "{name}");
        assert_eq!(run.targeted, vec![(11, 12)], "{name}: primary attempted");
        assert_eq!(run.probes, probes_expected, "{name}: probe fence");
        assert_eq!(run.fallback_calls, 0, "{name}: no MC fallback");
    }
}

#[test]
fn send_tail_27_refused_mc_closed_routes_pinned_fallback() {
    // The injected closed probe routes exactly one pinned fallback over
    // the frozen pre-row.
    let run = run_send_tail_case(
        open_send_tail_gates(),
        Err(DispatchError::refused(
            "Dock swipe target row changed before dispatch",
        )),
        StopScript::None,
        GateScript::Open,
        ProbeScript::Closed,
    );
    run.result
        .expect("the injected closed probe takes the pinned fallback");
    assert_eq!(run.targeted, vec![(11, 12)]);
    assert_eq!(run.probes, 1, "one MC closed probe");
    assert_eq!(run.fallback_calls, 1, "exactly one MC fallback");
    assert_eq!(
        run.fallback_current,
        Some(11),
        "the fallback receives the frozen pre-row"
    );
}

#[test]
fn send_tail_27_refused_nonclosed_probe_never_falls_back() {
    // A reported-open or unreadable probe refuses without the actuator.
    let cases = [
        ("reported-open", ProbeScript::NotClosed),
        ("unreadable", ProbeScript::Unreadable),
    ];
    for (name, probe) in cases {
        let run = run_send_tail_case(
            open_send_tail_gates(),
            Err(DispatchError::refused(
                "Dock swipe target row changed before dispatch",
            )),
            StopScript::None,
            GateScript::Open,
            probe,
        );
        let error = run.result.expect_err(name);
        assert_eq!(error.setter, FrameSetter::Refused, "{name}");
        assert_eq!(run.probes, 1, "{name}: one probe");
        assert_eq!(run.fallback_calls, 0, "{name}: no MC fallback");
    }
}

#[test]
fn send_tail_27_posted_outcomes_never_probe_or_fall_back() {
    // Accepted and thrown attempts return directly: no replay, no probe,
    // no zero-post fallback.
    let cases = [
        (
            "accepted",
            Err(DispatchError::accepted(
                "posted send targeted select unproven",
            )),
            FrameSetter::Accepted,
        ),
        (
            "threw",
            Err(DispatchError::threw("posted send targeted select threw")),
            FrameSetter::Threw,
        ),
    ];
    for (name, reply, setter) in cases {
        let run = run_send_tail_case(
            open_send_tail_gates(),
            reply,
            StopScript::None,
            GateScript::Open,
            ProbeScript::Closed,
        );
        let error = run.result.expect_err(name);
        assert_eq!(error.setter, setter, "{name}");
        assert_eq!(run.targeted, vec![(11, 12)], "{name}: primary attempted");
        assert_eq!(run.probes, 0, "{name}: no MC probe");
        assert_eq!(run.fallback_calls, 0, "{name}: no MC fallback");
    }
}
