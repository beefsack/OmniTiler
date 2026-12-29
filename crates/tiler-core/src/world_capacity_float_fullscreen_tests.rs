//! Capacity-float fullscreen bystander regressions.
//!
//! A window admitted as a capacity float (slotless exception,
//! `FloatOrigin::Capacity`) later truthfully reports fullscreen /
//! non-floating. That observation mismatch must not refuse sibling
//! operations: only the capacity float's own retained provenance
//! reconciles the two shapes. The genuine-float control pins the
//! opposite: a float with no capacity provenance observed
//! non-floating fullscreen still refuses. The subject fences pin
//! that the capacity-fullscreen window itself does not newly execute
//! send or cross-output focus after any matcher expansion.
//!
//! Fixture (proven probe): 20 plain windows on a 50x50 `out-a` plus
//! `win-t` on an 800x600 `out-b`, outer gap 0. Exhaustion admits
//! win-0/7/8/9 as capacity floats; holders echo floating through
//! `transient`. The sibling mover is tiled win-1.

use crate::boundary::CoreCommand;
use crate::connection::{HostCapabilities, RawSettingValue};
use crate::directional::{Direction, SameAxisMove, WindowId, WindowSubject};
use crate::geometry::Rect;
use crate::gesture::{GestureIngress, GestureKind, GesturePhase};
use crate::size_hints::WindowSizeHints;
use crate::world_diagnostics::{DiagnosticKind, VecSink};
use crate::world_engine::WorldEngine;
use crate::world_report::{
    CommandDisposition, CommandRejectKind, CommandResult, FloatOrigin, FocusDirectionalSubject,
    ScopeAuthority, ScreenReport, TransferKind, WindowFact, WorldCommand, WorldReplyV4,
    WorldReportV4,
};
use crate::world_v4_support_tests::{
    accepted, accepted_with_settlements, accepted_with_sink, desire, fact, float_fact, rect,
    report_full, screen,
};

fn sized_screen(output: &str, x: i32, w: i32, h: i32) -> ScreenReport {
    ScreenReport {
        full_rect: Some(rect(x, 0, w, h)),
        work_area: Some(rect(x, 0, w, h)),
        ..screen(output, x)
    }
}

fn two_screens() -> Vec<ScreenReport> {
    vec![
        sized_screen("out-a", 0, 50, 50),
        sized_screen("out-b", 50, 800, 600),
    ]
}

fn engine() -> WorldEngine {
    WorldEngine::new_test_bound_with_initial_settings(
        "gen-1",
        "adapter-1",
        HostCapabilities {
            native_sticky: true,
            maximize: true,
            ..Default::default()
        },
        vec![("outer".to_owned(), RawSettingValue::Number(0.0))],
    )
    .expect("generation")
}

fn seed_windows() -> Vec<WindowFact> {
    let mut windows: Vec<WindowFact> = (0..20)
        .map(|i| fact(&format!("win-{i}"), "out-a", 0))
        .collect();
    windows.push(fact("win-t", "out-b", 50));
    windows
}

/// Step-2 fact shape. Staying-floating: every capacity float echoes
/// floating via `transient`. Fullscreen variant: only win-0 reports
/// truthfully fullscreen (non-floating, full-screen rect).
fn variant_windows(fullscreen: bool) -> Vec<WindowFact> {
    let mut windows = seed_windows();
    for w in &mut windows {
        if w.window.0 == "win-0" {
            if fullscreen {
                w.fullscreen = Some(true);
                w.rect = Some(rect(0, 0, 50, 50));
            } else {
                w.transient = Some(true);
            }
        } else if ["win-7", "win-8", "win-9"].contains(&w.window.0.as_str()) {
            w.transient = Some(true);
        }
    }
    windows
}

fn report_at(
    seq: u64,
    windows: Vec<WindowFact>,
    focused: &str,
    command: Option<WorldCommand>,
) -> WorldReportV4 {
    let command_seq = command.as_ref().map(|_| seq);
    report_full(
        seq,
        seq,
        two_screens(),
        windows,
        Vec::new(),
        focused,
        command_seq,
        command,
    )
}

fn drive(eng: &mut WorldEngine, report: &WorldReportV4) -> (WorldReplyV4, CommandDisposition) {
    let (reply, settlements) = accepted_with_settlements(eng, report);
    let disposition = settlements
        .first()
        .map(|s| s.disposition.clone())
        .unwrap_or(CommandDisposition::NotRun);
    (reply, disposition)
}

/// Fresh engine through seed (seq 1) + observation (seq 2), asserting
/// authentic capacity admission and exception retention. Returns the
/// engine and win-1's bound allocation before any sibling operation.
fn prepared(fullscreen: bool) -> (WorldEngine, Rect) {
    let mut eng = engine();
    let (seed, _) = drive(&mut eng, &report_at(1, seed_windows(), "", None));
    let mut caps: Vec<String> = seed
        .windows
        .iter()
        .filter(|r| r.float_origin == Some(FloatOrigin::Capacity))
        .map(|r| r.lifetime.0.clone())
        .collect();
    caps.sort();
    assert_eq!(
        caps,
        ["win-0", "win-7", "win-8", "win-9"],
        "50x50 exhaustion admits exactly these capacity floats: {seed:?}"
    );
    for id in ["win-0", "win-7", "win-8", "win-9"] {
        let row = desire(&seed, id);
        assert!(
            row.floating && row.allocation.is_none(),
            "capacity float {id} is a slotless exception at seed: {row:?}"
        );
    }
    let before = desire(&seed, "win-1")
        .allocation
        .expect("win-1 tiles at seed");
    assert_eq!(before, rect(0, 0, 6, 6), "win-1 bound allocation at seed");

    let (step2, _) = drive(
        &mut eng,
        &report_at(2, variant_windows(fullscreen), "win-1", None),
    );
    let held = desire(&step2, "win-0");
    assert!(
        held.floating && held.allocation.is_none(),
        "win-0 stays a slotless exception after observation: {held:?}"
    );
    assert_eq!(
        held.float_origin,
        Some(FloatOrigin::Capacity),
        "win-0 keeps capacity origin after observation: {held:?}"
    );
    assert_eq!(
        desire(&step2, "win-1").allocation,
        Some(before),
        "mover allocation is unchanged by the observation"
    );
    (eng, before)
}

/// The capacity-fullscreen bystander rode along untouched: still a
/// slotless capacity exception homed on out-a, with no transfer or
/// focus targeting it. On the fullscreen variant its desire row also
/// carries no frame, authority, operation, or state target (the
/// staying-floating control may legitimately differ there).
fn assert_capacity_bystander_untouched(reply: &WorldReplyV4, fullscreen: bool) {
    let held = desire(reply, "win-0");
    assert_eq!(held.output.0, "out-a", "bystander home: {held:?}");
    assert!(
        held.floating && held.allocation.is_none(),
        "bystander stays a slotless exception: {held:?}"
    );
    assert_eq!(
        held.float_origin,
        Some(FloatOrigin::Capacity),
        "bystander keeps capacity origin: {held:?}"
    );
    if fullscreen {
        assert_eq!(
            held.effective_frame, None,
            "fullscreen bystander gains no frame: {held:?}"
        );
        assert_eq!(
            held.frame_authority,
            ScopeAuthority::Untouched,
            "fullscreen bystander frame authority stays untouched: {held:?}"
        );
        assert_eq!(
            held.frame_operation, None,
            "fullscreen bystander gains no frame operation: {held:?}"
        );
        assert!(
            held.state.is_empty(),
            "fullscreen bystander gains no state target: {held:?}"
        );
    }
    assert!(
        reply
            .transfers
            .iter()
            .all(|t| t.kind != TransferKind::Window(WindowId("win-0".to_owned()))),
        "no transfer targets the bystander: {:?}",
        reply.transfers
    );
    assert!(
        reply.focus_request.as_ref().is_none_or(|r| r
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone()
            != "win-0"),
        "no focus request targets the bystander: {:?}",
        reply.focus_request
    );
}

fn subject(window: &str) -> WindowSubject {
    WindowSubject::Window(WindowId(window.to_owned()))
}

fn send_right(window: &str) -> WorldCommand {
    WorldCommand::SendDirectional {
        window: subject(window),
        direction: Direction::Right,
        follow: false,
    }
}

#[test]
fn capacity_float_fullscreen_sibling_send_executes() {
    for fullscreen in [false, true] {
        let (mut eng, _before) = prepared(fullscreen);
        let (reply, disposition) = drive(
            &mut eng,
            &report_at(
                3,
                variant_windows(fullscreen),
                "win-1",
                Some(send_right("win-1")),
            ),
        );
        assert!(
            matches!(disposition, CommandDisposition::Executed(_)),
            "fullscreen={fullscreen}: sibling send of win-1 must execute, \
             got {disposition:?} transfers={:?}",
            reply.transfers
        );
        assert_eq!(
            reply.transfers.len(),
            1,
            "fullscreen={fullscreen}: send retains one transfer: {:?}",
            reply.transfers
        );
        assert_eq!(
            reply.transfers[0].kind,
            TransferKind::Window(WindowId("win-1".to_owned())),
            "fullscreen={fullscreen}: transfer names the mover"
        );
        assert_eq!(
            reply.transfers[0].target_output.0, "out-b",
            "fullscreen={fullscreen}: mover transfers to out-b"
        );
        assert_capacity_bystander_untouched(&reply, fullscreen);
    }
}

#[test]
fn capacity_float_fullscreen_float_sibling_deferred_send_executes() {
    // Deferred route: the mover is itself a floating capacity exception
    // (win-7), so the send goes through `pair_observed_rest_match`, which
    // excepts the subject but still binds the capacity-fullscreen
    // bystander as rest.
    for fullscreen in [false, true] {
        let (mut eng, _before) = prepared(fullscreen);
        let (reply, disposition) = drive(
            &mut eng,
            &report_at(
                3,
                variant_windows(fullscreen),
                "win-7",
                Some(send_right("win-7")),
            ),
        );
        assert!(
            matches!(disposition, CommandDisposition::Executed(_)),
            "fullscreen={fullscreen}: deferred send of float sibling win-7 \
             must execute, got {disposition:?} transfers={:?}",
            reply.transfers
        );
        assert_eq!(
            reply.transfers.len(),
            1,
            "fullscreen={fullscreen}: deferred send retains one transfer: {:?}",
            reply.transfers
        );
        assert_eq!(
            reply.transfers[0].kind,
            TransferKind::Window(WindowId("win-7".to_owned())),
            "fullscreen={fullscreen}: transfer names the float mover"
        );
        assert_eq!(
            reply.transfers[0].target_output.0, "out-b",
            "fullscreen={fullscreen}: float mover transfers to out-b"
        );
        assert_capacity_bystander_untouched(&reply, fullscreen);
    }
}

#[test]
fn capacity_float_fullscreen_sibling_move_executes() {
    for fullscreen in [false, true] {
        let (mut eng, before) = prepared(fullscreen);
        let (reply, disposition) = drive(
            &mut eng,
            &report_at(
                3,
                variant_windows(fullscreen),
                "win-1",
                Some(WorldCommand::MoveDirectional {
                    window: subject("win-1"),
                    direction: Direction::Right,
                    same_axis: SameAxisMove::GroupWithNeighbor,
                }),
            ),
        );
        assert!(
            matches!(disposition, CommandDisposition::Executed(_)),
            "fullscreen={fullscreen}: sibling move of win-1 must execute, \
             got {disposition:?} allocation={:?}",
            desire(&reply, "win-1").allocation
        );
        assert_eq!(
            desire(&reply, "win-1").allocation,
            Some(rect(14, 0, 7, 6)),
            "fullscreen={fullscreen}: move commits the neighbour swap \
             (was {before:?})"
        );
        assert_capacity_bystander_untouched(&reply, fullscreen);
    }
}

fn ingress(phase: GesturePhase, cursor: (i32, i32)) -> GestureIngress {
    GestureIngress {
        id: 1,
        window: WindowId("win-1".to_owned()),
        kind: GestureKind::Move,
        cursor: Some(cursor),
        start_cursor: None,
        phase,
        esc: false,
        modal_move: true,
        start_frame: rect(0, 0, 40, 90),
    }
}

#[test]
fn capacity_float_fullscreen_sibling_drag_previews_and_commits() {
    // Cursor (20,3) sits at the right edge of win-3's allocation
    // (14,0,7,6): the edge band classifies a placement side, whereas
    // the centre dead-zone refuses Unchanged even when staying
    // floating.
    let cursor = (20, 3);
    for fullscreen in [false, true] {
        let (mut eng, before) = prepared(fullscreen);
        let mut update = report_at(3, variant_windows(fullscreen), "win-1", None);
        update.gesture = Some(ingress(GesturePhase::Updated, cursor));
        update.gesture_barrier = true;
        let previewed = accepted(&mut eng, &update);
        assert_eq!(
            previewed.drag_preview.as_ref().map(|p| p.rect),
            Some(rect(14, 0, 7, 6)),
            "fullscreen={fullscreen}: drag previews the neighbour slot"
        );
        let mut release_facts = variant_windows(fullscreen);
        for w in &mut release_facts {
            if w.window.0 == "win-1" {
                w.rect = Some(rect(14, 0, 40, 90));
            }
        }
        let mut release = report_at(4, release_facts, "win-1", None);
        release.gesture = Some(ingress(GesturePhase::Released, cursor));
        release.gesture_barrier = true;
        let released = accepted(&mut eng, &release);
        assert_eq!(
            released.gesture_settled.as_ref().map(|s| s.committed),
            Some(true),
            "fullscreen={fullscreen}: drag release commits (was {before:?})"
        );
        assert_eq!(
            desire(&released, "win-1").allocation,
            Some(rect(14, 0, 7, 6)),
            "fullscreen={fullscreen}: drag commits the previewed slot"
        );
        assert_capacity_bystander_untouched(&released, fullscreen);
    }
}

/// Exit fact set: win-0 truthfully plain (non-fullscreen,
/// non-floating) after its fullscreen observation; the other
/// capacity holders keep their floating echo.
fn exit_windows() -> Vec<WindowFact> {
    let mut windows = variant_windows(true);
    for w in &mut windows {
        if w.window.0 == "win-0" {
            *w = fact("win-0", "out-a", 0);
        }
    }
    windows
}

#[test]
fn capacity_float_fullscreen_exit_plain_converges() {
    let (mut eng, _before) = prepared(true);
    let (exit_reply, _) = drive(&mut eng, &report_at(3, exit_windows(), "win-1", None));
    let exited = desire(&exit_reply, "win-0").clone();
    assert_eq!(
        exited.output.0, "out-a",
        "exited win-0 stays homed on out-a: {exited:?}"
    );
    // Actual plain-exit convergence on this exhausted domain: the
    // truthful non-floating plain fact is an explicit external intent
    // that convergence re-admits as a capacity float (no slot frees),
    // so no incidental allocation is pinned. The retained
    // exception is geometry-free either way.
    assert!(
        exited.floating && exited.allocation.is_none(),
        "plain exit re-admits win-0 as a slotless capacity float: {exited:?}"
    );
    assert_eq!(
        exited.float_origin,
        Some(FloatOrigin::Capacity),
        "plain exit keeps capacity provenance on the exhausted domain: {exited:?}"
    );

    // Subsequent convergence: the same plain facts again reach a
    // fixed point. Unlike the staying-floating control, the plain
    // fact still mismatches the retained exception on the command
    // report, so the sibling send beside the exited window keeps
    // refusing on base; its partial-observation reason proves the
    // refusal is the plain-exit mismatch, not a stale fullscreen
    // hold. (The fullscreen sibling tests separately pin execution
    // once the capacity-fullscreen shape itself is reconciled.)
    let (settled_reply, _) = drive(&mut eng, &report_at(4, exit_windows(), "win-1", None));
    let settled = desire(&settled_reply, "win-0");
    assert_eq!(
        (settled.floating, settled.allocation, settled.float_origin),
        (exited.floating, exited.allocation, exited.float_origin),
        "repeated plain observation converges to the same win-0 row"
    );
    let mut sink = VecSink::new(true);
    let send = report_at(5, exit_windows(), "win-1", Some(send_right("win-1")));
    let reply = accepted_with_sink(&mut eng, &send, &mut sink);
    let lines = sink.lines(DiagnosticKind::CommandRefused);
    assert!(
        lines
            .iter()
            .any(|l| l.contains("internal=partial-observation")),
        "plain-exit sibling send keeps the partial-observation refusal: {lines:?} \
         transfers={:?}",
        reply.transfers
    );
    assert!(
        reply.transfers.is_empty(),
        "plain-exit sibling send mints no transfer on base: {:?}",
        reply.transfers
    );
}

#[test]
fn capacity_float_fullscreen_genuine_float_fullscreen_still_refuses() {
    // Negative control: a genuine float (never a capacity hold) now
    // observed non-floating fullscreen has no provenance to reconcile
    // the shapes, so a sibling send still refuses.
    let mut eng = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let screens = vec![screen("out-a", 0), screen("out-b", 800)];
    let seed = accepted(
        &mut eng,
        &report_full(
            1,
            1,
            screens.clone(),
            vec![
                fact("win-a", "out-a", 0),
                fact("win-b", "out-a", 100),
                float_fact("win-f", "out-a", 200, 100),
                fact("win-t", "out-b", 800),
            ],
            Vec::new(),
            "",
            None,
            None,
        ),
    );
    let genuine = desire(&seed, "win-f");
    assert!(
        genuine.floating && genuine.allocation.is_none(),
        "seed floats win-f: {genuine:?}"
    );
    assert_ne!(
        genuine.float_origin,
        Some(FloatOrigin::Capacity),
        "win-f is a genuine float, never a capacity hold: {genuine:?}"
    );

    let windows = vec![
        fact("win-a", "out-a", 0),
        fact("win-b", "out-a", 100),
        WindowFact {
            fullscreen: Some(true),
            transient: Some(false),
            rect: Some(rect(200, 0, 800, 600)),
            ..fact("win-f", "out-a", 200)
        },
        fact("win-t", "out-b", 800),
    ];
    let (reply, disposition) = drive(
        &mut eng,
        &report_full(
            2,
            2,
            screens,
            windows,
            Vec::new(),
            "win-a",
            Some(2),
            Some(send_right("win-a")),
        ),
    );
    assert_eq!(
        disposition,
        CommandDisposition::Refused(CommandRejectKind::OperationRefused),
        "send beside a mismatched genuine float must refuse as operation-refused"
    );
    assert!(
        reply.transfers.is_empty(),
        "refused send mints no transfer: {:?}",
        reply.transfers
    );
    assert_eq!(
        desire(&reply, "win-a").output.0,
        "out-a",
        "mover stays homed on the source output"
    );
    let float_row = desire(&reply, "win-f");
    assert!(
        float_row.floating && float_row.allocation.is_none(),
        "genuine float stays an exception: {float_row:?}"
    );
    assert_ne!(
        float_row.float_origin,
        Some(FloatOrigin::Capacity),
        "genuine float never gains capacity provenance: {float_row:?}"
    );
}

#[test]
fn capacity_float_fullscreen_subject_send_fenced() {
    // Subject fence: the capacity-fullscreen window itself must not
    // newly execute a directional send. Pins the existing exact
    // disposition and that no transfer is minted for it.
    let (mut eng, _before) = prepared(true);
    let (reply, disposition) = drive(
        &mut eng,
        &report_at(3, variant_windows(true), "win-0", Some(send_right("win-0"))),
    );
    assert_eq!(
        disposition,
        CommandDisposition::Refused(CommandRejectKind::OperationRefused),
        "send of the capacity-fullscreen subject itself must refuse"
    );
    assert!(
        reply.transfers.is_empty(),
        "fenced subject send mints no transfer: {:?}",
        reply.transfers
    );
    assert_capacity_bystander_untouched(&reply, true);
}

#[test]
fn capacity_float_fullscreen_subject_cross_focus_fenced() {
    // Subject fence: the capacity-fullscreen window itself must not
    // newly execute a cross-output directional focus. Pins the
    // existing exact disposition/reply and that the command produces
    // no transfer and no focus request.
    let (mut eng, _before) = prepared(true);
    let (reply, disposition) = drive(
        &mut eng,
        &report_at(
            3,
            variant_windows(true),
            "win-0",
            Some(WorldCommand::FocusDirectional {
                window: crate::world_report::FocusDirectionalSubject::Window(WindowId(
                    "win-0".to_owned(),
                )),
                direction: Direction::Right,
            }),
        ),
    );
    assert_eq!(
        disposition,
        CommandDisposition::Refused(CommandRejectKind::OperationRefused),
        "cross-output focus of the capacity-fullscreen subject itself \
         must refuse, got {disposition:?} focus_request={:?}",
        reply.focus_request
    );
    assert!(
        reply.transfers.is_empty(),
        "fenced subject focus mints no transfer: {:?}",
        reply.transfers
    );
    assert!(
        reply.focus_request.is_none(),
        "fenced subject focus requests no focus: {:?}",
        reply.focus_request
    );
    assert_capacity_bystander_untouched(&reply, true);
}

#[test]
fn capacity_float_fullscreen_target_domain_send_executes() {
    // Target-domain route: the capacity-fullscreen bystander sits on
    // out-a, the destination of win-t's leftward pair send, not on the
    // source domain out-b.
    let (mut eng, _before) = prepared(true);
    let (reply, disposition) = drive(
        &mut eng,
        &report_at(
            3,
            variant_windows(true),
            "win-t",
            Some(WorldCommand::SendDirectional {
                window: subject("win-t"),
                direction: Direction::Left,
                follow: false,
            }),
        ),
    );
    assert!(
        matches!(disposition, CommandDisposition::Executed(_)),
        "send into the bystander domain must execute, got {disposition:?} \
         transfers={:?}",
        reply.transfers
    );
    assert_eq!(
        reply.transfers.len(),
        1,
        "target-domain send retains one transfer: {:?}",
        reply.transfers
    );
    assert_eq!(
        reply.transfers[0].kind,
        TransferKind::Window(WindowId("win-t".to_owned())),
        "transfer names the mover"
    );
    assert_eq!(
        reply.transfers[0].target_output.0, "out-a",
        "mover transfers into the bystander domain"
    );
    assert_capacity_bystander_untouched(&reply, true);
}

#[test]
fn capacity_float_fullscreen_target_domain_cross_focus_executes() {
    // Target-domain route: cross-output focus from win-t on out-b
    // lands on out-a, whose domain holds the capacity-fullscreen
    // bystander.
    let (mut eng, _before) = prepared(true);
    let (reply, disposition) = drive(
        &mut eng,
        &report_at(
            3,
            variant_windows(true),
            "win-t",
            Some(WorldCommand::FocusDirectional {
                window: FocusDirectionalSubject::Window(WindowId("win-t".to_owned())),
                direction: Direction::Left,
            }),
        ),
    );
    assert!(
        matches!(disposition, CommandDisposition::Executed(_)),
        "cross-output focus into the bystander domain must execute, \
         got {disposition:?} focus_request={:?}",
        reply.focus_request
    );
    let request = reply
        .focus_request
        .as_ref()
        .expect("cross-output focus mints a request");
    assert_eq!(
        request.output.0, "out-a",
        "focus lands on the bystander domain: {request:?}"
    );
    assert_ne!(
        request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-t",
        "focus leaves the mover: {request:?}"
    );
    assert!(
        reply.transfers.is_empty(),
        "cross-output focus mints no transfer: {:?}",
        reply.transfers
    );
    assert_capacity_bystander_untouched(&reply, true);
}

#[test]
fn capacity_float_fullscreen_sibling_toggle_float_executes() {
    // Sibling float toggle beside the holder: floating tiled win-1
    // validates the whole source-domain observation, capacity-
    // fullscreen bystander included.
    let (mut eng, _before) = prepared(true);
    let (reply, disposition) = drive(
        &mut eng,
        &report_at(
            3,
            variant_windows(true),
            "win-1",
            Some(WorldCommand::Operation(CoreCommand::ToggleFloat {
                window: subject("win-1"),
                float_rect: None,
            })),
        ),
    );
    match &disposition {
        CommandDisposition::Executed(Some(CommandResult::Float { window, .. })) => {
            assert_eq!(window.0, "win-1", "float result names the subject");
        }
        other => panic!(
            "toggle-float of sibling win-1 must execute, got {other:?} \
             win-1={:?}",
            desire(&reply, "win-1")
        ),
    }
    let toggled = desire(&reply, "win-1");
    assert!(
        toggled.floating && toggled.allocation.is_none(),
        "win-1 becomes a slotless float: {toggled:?}"
    );
    assert_ne!(
        toggled.float_origin,
        Some(FloatOrigin::Capacity),
        "explicit sibling float carries no capacity provenance: {toggled:?}"
    );
    assert_capacity_bystander_untouched(&reply, true);
}

#[test]
fn capacity_float_fullscreen_sibling_local_focus_executes() {
    // Local directional focus beside the holder: the single-domain
    // focus validation binds the capacity-fullscreen bystander
    // without disturbing it.
    let (mut eng, _before) = prepared(true);
    let (reply, disposition) = drive(
        &mut eng,
        &report_at(
            3,
            variant_windows(true),
            "win-1",
            Some(WorldCommand::FocusDirectional {
                window: FocusDirectionalSubject::Window(WindowId("win-1".to_owned())),
                direction: Direction::Right,
            }),
        ),
    );
    assert!(
        matches!(disposition, CommandDisposition::Executed(_)),
        "local focus beside the bystander must execute, got {disposition:?} \
         focus_request={:?}",
        reply.focus_request
    );
    let request = reply
        .focus_request
        .as_ref()
        .expect("local focus mints a request");
    assert_eq!(
        request.output.0, "out-a",
        "local focus stays on out-a: {request:?}"
    );
    assert_ne!(
        request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-1",
        "local focus moves off the subject: {request:?}"
    );
    assert!(
        reply.transfers.is_empty(),
        "local focus mints no transfer: {:?}",
        reply.transfers
    );
    assert_capacity_bystander_untouched(&reply, true);
}

#[test]
fn capacity_float_fullscreen_subject_toggle_float_fenced() {
    // Subject fence: float-toggle of the capacity-fullscreen holder
    // itself keeps its strict subject binding (the unfloat branch is
    // not a bystander route) and refuses with no disturbance.
    let (mut eng, _before) = prepared(true);
    let (reply, disposition) = drive(
        &mut eng,
        &report_at(
            3,
            variant_windows(true),
            "win-0",
            Some(WorldCommand::Operation(CoreCommand::ToggleFloat {
                window: subject("win-0"),
                float_rect: None,
            })),
        ),
    );
    assert_eq!(
        disposition,
        CommandDisposition::Refused(CommandRejectKind::OperationRefused),
        "toggle-float of the capacity-fullscreen subject itself must \
         refuse as operation-refused"
    );
    assert!(
        reply.transfers.is_empty(),
        "fenced subject toggle mints no transfer: {:?}",
        reply.transfers
    );
    assert!(
        reply.focus_request.is_none(),
        "fenced subject toggle requests no focus: {:?}",
        reply.focus_request
    );
    assert_capacity_bystander_untouched(&reply, true);
}

/// Fact set once space frees on the unchanged 50x50 screens: most
/// tiled windows have departed, leaving win-1/win-2 tiled, win-0
/// truthfully plain, and win-7/8/9 keeping their floating echo.
/// Later phases replace win-0 only.
fn freed_base_windows() -> Vec<WindowFact> {
    exit_windows()
        .into_iter()
        .filter(|w| {
            [
                "win-0", "win-1", "win-2", "win-7", "win-8", "win-9", "win-t",
            ]
            .contains(&w.window.0.as_str())
        })
        .collect()
}

#[test]
fn capacity_float_fullscreen_plain_exit_freed_then_genuine_float_fullscreen_refuses() {
    // Same-lifetime marker-removal proof, without any fixed-size
    // hints: once departures free slots on the unchanged domain,
    // win-0's plain exit actually retiles it and drops its capacity
    // provenance, so when the same lifetime later floats genuinely
    // and is observed non-floating fullscreen, a sibling send
    // refuses again.
    let (mut eng, _before) = prepared(true);

    let (exit_reply, _) = drive(&mut eng, &report_at(3, freed_base_windows(), "win-1", None));
    let exited = desire(&exit_reply, "win-0");
    assert!(
        !exited.floating && exited.allocation.is_some(),
        "plain exit with room actually retiles win-0: {exited:?}"
    );
    assert_ne!(
        exited.float_origin,
        Some(FloatOrigin::Capacity),
        "retile drops capacity provenance: {exited:?}"
    );

    let mut float_windows = freed_base_windows();
    for w in &mut float_windows {
        if w.window.0 == "win-0" {
            *w = float_fact("win-0", "out-a", 0, 0);
        }
    }
    let (float_reply, _) = drive(&mut eng, &report_at(4, float_windows, "win-1", None));
    let floated = desire(&float_reply, "win-0");
    assert!(
        floated.floating && floated.allocation.is_none(),
        "win-0 becomes a genuine float: {floated:?}"
    );
    assert_ne!(
        floated.float_origin,
        Some(FloatOrigin::Capacity),
        "genuine float carries no capacity provenance: {floated:?}"
    );

    let mut mismatch_windows = freed_base_windows();
    for w in &mut mismatch_windows {
        if w.window.0 == "win-0" {
            *w = WindowFact {
                fullscreen: Some(true),
                rect: Some(rect(0, 0, 50, 50)),
                ..fact("win-0", "out-a", 0)
            };
        }
    }
    let (reply, disposition) = drive(
        &mut eng,
        &report_at(5, mismatch_windows, "win-1", Some(send_right("win-1"))),
    );
    assert_eq!(
        disposition,
        CommandDisposition::Refused(CommandRejectKind::OperationRefused),
        "send beside the same-lifetime genuine float observed fullscreen \
         must refuse as operation-refused"
    );
    assert!(
        reply.transfers.is_empty(),
        "refused send mints no transfer: {:?}",
        reply.transfers
    );
    assert_eq!(
        desire(&reply, "win-1").output.0,
        "out-a",
        "mover stays homed on the source output"
    );
    let float_row = desire(&reply, "win-0");
    assert!(
        float_row.floating && float_row.allocation.is_none(),
        "genuine float stays an exception: {float_row:?}"
    );
    assert_ne!(
        float_row.float_origin,
        Some(FloatOrigin::Capacity),
        "genuine float never regains capacity provenance: {float_row:?}"
    );
}

#[test]
fn capacity_float_reclassified_automatic_publishes_no_capacity_origin() {
    // Review note 1 at the report layer: known capacity float win-0
    // newly proves fixed size with no float origin of its own
    // (`transient` explicitly false below; a transient echo would make
    // `float_member` true and the classifier would suppress
    // `fixed_auto`). `classify_window` then asserts
    // `floating && fixed_auto`, convergence adopts the automatic lane
    // and spends the capacity provenance, so the published diagnostic
    // origin drops while win-0 stays a slotless float. The untouched
    // capacity holders keep their origin as the control.
    let (mut eng, _before) = prepared(false);
    let mut windows = variant_windows(false);
    for w in &mut windows {
        if w.window.0 == "win-0" {
            w.transient = Some(false);
            w.hints = Some(WindowSizeHints {
                min_w: Some(40),
                min_h: Some(90),
                max_w: Some(40),
                max_h: Some(90),
            });
        }
    }
    let (reply, _) = drive(&mut eng, &report_at(3, windows, "win-1", None));
    let row = desire(&reply, "win-0");
    assert!(
        row.floating && row.allocation.is_none(),
        "reclassified win-0 stays a slotless float: {row:?}"
    );
    assert_eq!(
        row.float_origin, None,
        "automatic reclassification drops the published capacity origin: {row:?}"
    );
    for id in ["win-7", "win-8", "win-9"] {
        assert_eq!(
            desire(&reply, id).float_origin,
            Some(FloatOrigin::Capacity),
            "{id} keeps capacity provenance as control"
        );
    }
}
