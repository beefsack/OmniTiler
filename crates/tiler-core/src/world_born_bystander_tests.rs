//! Born-fullscreen bystander misrefusal regressions.
//!
//! A born-fullscreen window is held as a slotless exception whose retained
//! flags carry the floating placeholder (`floating: true`), while its
//! truthful native observation is `floating: false, fullscreen: true`.
//! Operations on *other* windows must not refuse with
//! `PartialObservation` merely because that bystander is present in the
//! source or target domain: only the deferred-send route (which excepts
//! the subject) and cross-output focus (which passes a fullscreen-origin
//! tolerance) reconciled the two shapes; the tiled-send, pair/local move,
//! drag, and float-toggle validations compare the placeholder strictly.
//!
//! Every test drives [`WorldEngine::handle_report`] with the truthful
//! born-fullscreen fact repeated in the command report. Guards pin the
//! shapes production convergence already reconciles (a real float now
//! observed tiled, and a holder now truthfully plain).

use crate::boundary::CoreCommand;
use crate::directional::{Direction, OutputId, SameAxisMove, WindowId, WindowSubject};
use crate::gesture::{GestureIngress, GestureKind, GesturePhase};
use crate::size_hints::WindowSizeHints;
use crate::world_engine::WorldEngine;
use crate::world_report::{
    CommandDisposition, CommandRejectKind, CommandResult, FocusDirectionalSubject, ScopeAuthority,
    ScreenReport, SendSource, TransferKind, WindowFact, WorldCommand, WorldReplyV4, WorldReportV4,
};
use crate::world_v4_support_tests::{
    accepted, accepted_with_settlements, fact, float_fact, rect, report_full, screen,
};

fn two_screens() -> Vec<ScreenReport> {
    vec![screen("out-a", 0), screen("out-b", 800)]
}

/// Truthful born-fullscreen fact: fullscreen over the full-screen frame,
/// explicitly not floating.
fn born_fs(window: &str, output: &str, x: i32) -> WindowFact {
    WindowFact {
        fullscreen: Some(true),
        rect: Some(rect(x, 0, 800, 600)),
        ..fact(window, output, x)
    }
}

/// Truthful born-fullscreen fact carrying the maximized overlay too.
fn born_max_fs(window: &str, output: &str, x: i32) -> WindowFact {
    WindowFact {
        maximized: Some(true),
        ..born_fs(window, output, x)
    }
}

fn fixed_hints() -> WindowSizeHints {
    WindowSizeHints {
        min_w: Some(400),
        min_h: Some(300),
        max_w: Some(400),
        max_h: Some(300),
    }
}

fn holder_x(output: &str) -> i32 {
    if output == "out-a" { 300 } else { 900 }
}

fn row_of<'a>(reply: &'a WorldReplyV4, window: &str) -> &'a crate::world_report::WindowDesire {
    reply
        .windows
        .iter()
        .find(|row| row.lifetime.0 == window)
        .unwrap_or_else(|| panic!("missing row {window}"))
}

/// Seed: win-a/win-b tiled on out-a, win-t tiled on out-b, optionally a
/// real float subject win-f on out-a and/or a born-fullscreen holder
/// win-fs on `bystander_output`.
fn seeded(bystander_output: Option<&str>, with_float_subject: bool) -> (WorldEngine, WorldReplyV4) {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let mut windows = vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 100)];
    if with_float_subject {
        windows.push(float_fact("win-f", "out-a", 200, 100));
    }
    if let Some(out) = bystander_output {
        windows.push(born_fs("win-fs", out, holder_x(out)));
    }
    windows.push(fact("win-t", "out-b", 800));
    let seed = accepted(
        &mut engine,
        &report_full(1, 1, two_screens(), windows, Vec::new(), "", None, None),
    );
    assert!(
        row_of(&seed, "win-a").allocation.is_some(),
        "seed tiles win-a: {:?}",
        seed.windows
    );
    if let Some(out) = bystander_output {
        let holder = row_of(&seed, "win-fs");
        assert_eq!(holder.output.0, out, "holder homes on {out}: {holder:?}");
        assert_eq!(
            holder.allocation, None,
            "born holder is slotless at seed: {holder:?}"
        );
    }
    if with_float_subject {
        assert!(
            row_of(&seed, "win-f").floating,
            "seed floats win-f: {:?}",
            row_of(&seed, "win-f")
        );
    }
    (engine, seed)
}

/// The repeated command-report fact set: same homes as the seed, with the
/// holder (when present) still truthfully born-fullscreen.
fn truthful_facts(bystander_output: Option<&str>, with_float_subject: bool) -> Vec<WindowFact> {
    let mut windows = vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 100)];
    if with_float_subject {
        windows.push(float_fact("win-f", "out-a", 200, 100));
    }
    if let Some(out) = bystander_output {
        windows.push(born_fs("win-fs", out, holder_x(out)));
    }
    windows.push(fact("win-t", "out-b", 800));
    windows
}

fn command_report(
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

fn run_command(
    engine: &mut WorldEngine,
    report: &WorldReportV4,
) -> (WorldReplyV4, CommandDisposition) {
    let (reply, settlements) = accepted_with_settlements(engine, report);
    let disposition = settlements
        .first()
        .map(|s| s.disposition.clone())
        .unwrap_or(CommandDisposition::NotRun);
    (reply, disposition)
}

fn send_right(window: &str) -> WorldCommand {
    WorldCommand::SendDirectional {
        window: WindowSubject::Window(WindowId(window.to_owned())),
        direction: Direction::Right,
        follow: false,
    }
}

/// The born holder (`win-fs`) rode the operation as a bystander only: it
/// stays homed on `expected_output`, slotless, and its desire row is
/// untouched (no frame, authority, operation, or state target), with no
/// transfer or focus request targeting it.
fn assert_bystander_untouched(reply: &WorldReplyV4, expected_output: &str) {
    let holder = row_of(reply, "win-fs");
    assert_eq!(
        holder.output.0, expected_output,
        "bystander stays homed on {expected_output}: {holder:?}"
    );
    assert_eq!(
        holder.allocation, None,
        "bystander stays slotless: {holder:?}"
    );
    assert_eq!(
        holder.effective_frame, None,
        "bystander gains no frame: {holder:?}"
    );
    assert_eq!(
        holder.frame_authority,
        ScopeAuthority::Untouched,
        "bystander frame authority stays untouched: {holder:?}"
    );
    assert_eq!(
        holder.frame_operation, None,
        "bystander gains no frame operation: {holder:?}"
    );
    assert!(
        holder.state.is_empty(),
        "bystander gains no state target: {holder:?}"
    );
    assert!(
        reply
            .transfers
            .iter()
            .all(|transfer| transfer.kind != TransferKind::Window(WindowId("win-fs".to_owned()))),
        "no transfer targets the bystander: {:?}",
        reply.transfers
    );
    assert!(
        reply.focus_request.as_ref().is_none_or(|request| request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone()
            != "win-fs"),
        "no focus request targets the bystander: {:?}",
        reply.focus_request
    );
}

fn assert_send_transferred(reply: &WorldReplyV4, disposition: &CommandDisposition, window: &str) {
    assert!(
        matches!(disposition, CommandDisposition::Executed(_)),
        "send of {window} must execute, got {disposition:?}"
    );
    assert_eq!(
        reply.transfers.len(),
        1,
        "send of {window} retains one transfer: {:?}",
        reply.transfers
    );
    assert_eq!(
        reply.transfers[0].kind,
        TransferKind::Window(WindowId(window.to_owned())),
        "transfer names the mover"
    );
}

#[test]
fn born_bystander_tiled_send_from_source_domain_executes() {
    // Holder on out-a (source); sending tiled win-a right must not refuse
    // on the holder's placeholder/observation flag mismatch.
    let (mut engine, _seed) = seeded(Some("out-a"), false);
    let report = command_report(
        2,
        truthful_facts(Some("out-a"), false),
        "win-a",
        Some(send_right("win-a")),
    );
    let (reply, disposition) = run_command(&mut engine, &report);
    assert_send_transferred(&reply, &disposition, "win-a");
    assert_bystander_untouched(&reply, "out-a");
}

#[test]
fn born_bystander_tiled_send_to_target_domain_executes() {
    // Holder on out-b (target); sending tiled win-a right must not refuse
    // on the target domain's placeholder/observation flag mismatch.
    let (mut engine, _seed) = seeded(Some("out-b"), false);
    let report = command_report(
        2,
        truthful_facts(Some("out-b"), false),
        "win-a",
        Some(send_right("win-a")),
    );
    let (reply, disposition) = run_command(&mut engine, &report);
    assert_send_transferred(&reply, &disposition, "win-a");
    assert_bystander_untouched(&reply, "out-b");
}

#[test]
fn born_bystander_float_send_other_window_executes() {
    // Real float win-f sends right while the holder sits on the source:
    // the deferred route excepts its subject, so the bystander mismatch
    // must not refuse the rest of the pair observation.
    let (mut engine, _seed) = seeded(Some("out-a"), true);
    let report = command_report(
        2,
        truthful_facts(Some("out-a"), true),
        "win-f",
        Some(send_right("win-f")),
    );
    let (reply, disposition) = run_command(&mut engine, &report);
    assert_send_transferred(&reply, &disposition, "win-f");
    assert_bystander_untouched(&reply, "out-a");
}

#[test]
fn born_bystander_float_send_to_holder_domain_executes() {
    // Same deferred float send, holder on the target domain instead.
    let (mut engine, _seed) = seeded(Some("out-b"), true);
    let report = command_report(
        2,
        truthful_facts(Some("out-b"), true),
        "win-f",
        Some(send_right("win-f")),
    );
    let (reply, disposition) = run_command(&mut engine, &report);
    assert_send_transferred(&reply, &disposition, "win-f");
    assert_bystander_untouched(&reply, "out-b");
}

#[test]
fn born_bystander_send_of_holder_subject_executes() {
    // Positive control: sending the born-fullscreen subject itself already
    // works through the deferred route, which excepts the subject.
    let (mut engine, _seed) = seeded(Some("out-a"), false);
    let report = command_report(
        2,
        truthful_facts(Some("out-a"), false),
        "win-fs",
        Some(send_right("win-fs")),
    );
    let (reply, disposition) = run_command(&mut engine, &report);
    assert_send_transferred(&reply, &disposition, "win-fs");
}

#[test]
fn born_bystander_move_other_window_executes() {
    // Local R1 move of win-a with the holder in the same domain. The pair
    // move shares the same strict pair match, so this pins the move lane.
    let (mut engine, seed) = seeded(Some("out-a"), false);
    let before = row_of(&seed, "win-a").allocation.expect("seed tile");
    let report = command_report(
        2,
        truthful_facts(Some("out-a"), false),
        "win-a",
        Some(WorldCommand::MoveDirectional {
            window: WindowSubject::Window(WindowId("win-a".to_owned())),
            direction: Direction::Down,
            same_axis: SameAxisMove::GroupWithNeighbor,
        }),
    );
    let (reply, disposition) = run_command(&mut engine, &report);
    assert!(
        matches!(disposition, CommandDisposition::Executed(_)),
        "move of win-a must execute, got {disposition:?}"
    );
    assert_ne!(
        row_of(&reply, "win-a").allocation,
        Some(before),
        "move commits the R1 wrap"
    );
    assert_bystander_untouched(&reply, "out-a");
}

#[test]
fn born_bystander_drag_other_window_previews_and_commits() {
    // Local drag of win-a with the holder in the same domain: the update
    // must preview and the release must commit. The pair drag shares the
    // same strict pair match, so this pins the drag lane.
    let (mut engine, seed) = seeded(Some("out-a"), false);
    let ra = rect(0, 0, 40, 90);
    let before = row_of(&seed, "win-a").allocation.expect("seed tile");
    let ingress = |phase: GesturePhase, cursor: Option<(i32, i32)>| GestureIngress {
        id: 1,
        window: WindowId("win-a".to_owned()),
        kind: GestureKind::Move,
        cursor,
        start_cursor: None,
        phase,
        esc: false,
        modal_move: true,
        start_frame: ra,
    };
    // Cursor inside win-b's allocation (win-a holds x=8..396), so the drop
    // resolves against the neighbour slot.
    let mut update = command_report(2, truthful_facts(Some("out-a"), false), "win-a", None);
    update.gesture = Some(ingress(GesturePhase::Updated, Some((500, 50))));
    update.gesture_barrier = true;
    let previewed = accepted(&mut engine, &update);
    assert!(
        previewed.drag_preview.is_some(),
        "drag update previews beside the holder: {previewed:?}"
    );
    assert_bystander_untouched(&previewed, "out-a");
    let mut moved = truthful_facts(Some("out-a"), false);
    moved[0].rect = Some(rect(100, 0, 40, 90));
    let mut release = command_report(3, moved, "win-a", None);
    release.gesture = Some(ingress(GesturePhase::Released, Some((500, 50))));
    release.gesture_barrier = true;
    let released = accepted(&mut engine, &release);
    assert_ne!(
        row_of(&released, "win-a").allocation,
        Some(before),
        "drag release commits beside the holder"
    );
    assert_bystander_untouched(&released, "out-a");
}

#[test]
fn born_bystander_toggle_float_other_window_executes() {
    // Intentional float of tiled win-a with the holder in the same domain:
    // the tiled-subject float branch validates the whole domain
    // observation strictly.
    let (mut engine, _seed) = seeded(Some("out-a"), false);
    let report = command_report(
        2,
        truthful_facts(Some("out-a"), false),
        "win-a",
        Some(WorldCommand::Operation(CoreCommand::ToggleFloat {
            window: WindowSubject::Window(WindowId("win-a".to_owned())),
            float_rect: None,
        })),
    );
    let (reply, disposition) = run_command(&mut engine, &report);
    match &disposition {
        CommandDisposition::Executed(Some(CommandResult::Float { window, .. })) => {
            assert_eq!(window.0, "win-a", "float result names the subject");
        }
        other => panic!("toggle-float of win-a must execute, got {other:?}"),
    }
    assert!(
        row_of(&reply, "win-a").floating,
        "win-a floats: {:?}",
        row_of(&reply, "win-a")
    );
    assert_bystander_untouched(&reply, "out-a");
}

#[test]
fn born_bystander_guard_real_float_now_tiled_reconciles() {
    // Guard: a real float exception now observed truthfully tiled is
    // reconciled by convergence (retiled) before pair validation, so a
    // tiled send beside it executes and the window holds a tile again.
    let (mut engine, _seed) = seeded(None, true);
    let mut windows = truthful_facts(None, true);
    for w in &mut windows {
        if w.window.0 == "win-f" {
            *w = fact("win-f", "out-a", 200);
        }
    }
    let report = command_report(2, windows, "win-a", Some(send_right("win-a")));
    let (reply, disposition) = run_command(&mut engine, &report);
    assert_send_transferred(&reply, &disposition, "win-a");
    assert!(
        row_of(&reply, "win-f").allocation.is_some(),
        "now-tiled float reconciles to a tile: {:?}",
        row_of(&reply, "win-f")
    );
}

#[test]
fn born_bystander_guard_holder_now_plain_reconciles() {
    // Guard: a holder now truthfully plain (non-fullscreen, non-floating)
    // exits its hold through convergence and takes a tile; sends beside
    // it execute on the retiled shape.
    let (mut engine, _seed) = seeded(Some("out-a"), false);
    let mut windows = truthful_facts(Some("out-a"), false);
    for w in &mut windows {
        if w.window.0 == "win-fs" {
            *w = fact("win-fs", "out-a", 300);
        }
    }
    let report = command_report(2, windows, "win-a", Some(send_right("win-a")));
    let (reply, disposition) = run_command(&mut engine, &report);
    assert_send_transferred(&reply, &disposition, "win-a");
    assert!(
        row_of(&reply, "win-fs").allocation.is_some(),
        "exited holder reconciles to a tile: {:?}",
        row_of(&reply, "win-fs")
    );
}

#[test]
fn born_bystander_guard_real_float_now_fullscreen_mismatches() {
    // Discriminating guard: a genuine float (never a born hold) now
    // observed non-floating fullscreen keeps its exception through
    // convergence, and a send of another window must still refuse
    // partial-observation. An observation-only exemption (tolerating any
    // fullscreen exception) would wrongly execute here.
    let (mut engine, _seed) = seeded(None, true);
    let mut windows = truthful_facts(None, true);
    for w in &mut windows {
        if w.window.0 == "win-f" {
            *w = born_fs("win-f", "out-a", 200);
        }
    }
    let report = command_report(2, windows, "win-a", Some(send_right("win-a")));
    let (reply, disposition) = run_command(&mut engine, &report);
    // The pair lane refuses on partial observation; that internal kind
    // is outside the wire catalog, so the disposition falls back to
    // `OperationRefused` (not `SendRefused`) on this route.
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
    let float_row = row_of(&reply, "win-f");
    assert!(
        float_row.floating && float_row.allocation.is_none(),
        "genuine float stays an exception: {float_row:?}"
    );
    assert_eq!(
        row_of(&reply, "win-a").output.0,
        "out-a",
        "mover stays homed on the source output"
    );
}

#[test]
fn born_bystander_numbered_send_same_output_source_executes() {
    // Same-output route: a numbered send moves win-a to the trailing
    // workspace on its own output (workspace pair, not the cross-output
    // send lane), with the holder in the source workspace.
    let (mut engine, _seed) = seeded(Some("out-a"), false);
    let report = command_report(
        2,
        truthful_facts(Some("out-a"), false),
        "win-a",
        Some(WorldCommand::SendNumbered {
            window: WindowSubject::Window(WindowId("win-a".to_owned())),
            source: SendSource::Explicit(OutputId("out-a".to_owned())),
            index: 0,
            follow: false,
        }),
    );
    let (reply, disposition) = run_command(&mut engine, &report);
    assert_send_transferred(&reply, &disposition, "win-a");
    assert_ne!(
        reply.transfers[0].target_workspace, "ws-1",
        "numbered send lands on the trailing workspace: {:?}",
        reply.transfers[0]
    );
    assert_eq!(
        reply.transfers[0].target_output.0, "out-a",
        "same-output send stays on out-a"
    );
    assert_bystander_untouched(&reply, "out-a");
}

fn cross_move_right(bystander_output: &str) {
    // The rightmost tile on out-a moves right; its command-report frame
    // touches the right edge, so the tiled move routes through the
    // cross-output pair move into out-b. (Which of win-a/win-b sits
    // rightmost depends on the seed variant, so read it off the seed.)
    let (mut engine, seed) = seeded(Some(bystander_output), false);
    let mover = seed
        .windows
        .iter()
        .filter(|w| w.lifetime.0 == "win-a" || w.lifetime.0 == "win-b")
        .max_by_key(|w| w.allocation.map(|a| a.x).unwrap_or(i32::MIN))
        .expect("seed tiles both windows")
        .lifetime
        .0
        .clone();
    let mut windows = truthful_facts(Some(bystander_output), false);
    for w in &mut windows {
        if w.window.0 == mover {
            w.rect = Some(rect(760, 0, 40, 90));
        }
    }
    let report = command_report(
        2,
        windows,
        &mover,
        Some(WorldCommand::MoveDirectional {
            window: WindowSubject::Window(WindowId(mover.clone())),
            direction: Direction::Right,
            same_axis: SameAxisMove::GroupWithNeighbor,
        }),
    );
    let (reply, disposition) = run_command(&mut engine, &report);
    assert!(
        matches!(disposition, CommandDisposition::Executed(_)),
        "cross-output move beside the holder must execute, got {disposition:?}"
    );
    assert_eq!(
        row_of(&reply, &mover).output.0,
        "out-b",
        "mover crosses to out-b: {:?}",
        row_of(&reply, &mover)
    );
    assert_bystander_untouched(&reply, bystander_output);
}

#[test]
fn born_bystander_cross_move_from_source_domain_executes() {
    cross_move_right("out-a");
}

#[test]
fn born_bystander_cross_move_to_target_domain_executes() {
    cross_move_right("out-b");
}

fn pair_drag_to_out_b(bystander_output: &str) {
    // Drag win-a to a cursor over out-b: the pair preview/drop lane
    // validates both domains, holder on either side.
    let (mut engine, _seed) = seeded(Some(bystander_output), false);
    let ingress = |phase: GesturePhase, cursor: Option<(i32, i32)>| GestureIngress {
        id: 1,
        window: WindowId("win-a".to_owned()),
        kind: GestureKind::Move,
        cursor,
        start_cursor: None,
        phase,
        esc: false,
        modal_move: true,
        start_frame: rect(0, 0, 40, 90),
    };
    let cursor = (810, 280);
    let mut update = command_report(
        2,
        truthful_facts(Some(bystander_output), false),
        "win-a",
        None,
    );
    update.gesture = Some(ingress(GesturePhase::Updated, Some(cursor)));
    update.gesture_barrier = true;
    let previewed = accepted(&mut engine, &update);
    let preview = previewed
        .drag_preview
        .clone()
        .unwrap_or_else(|| panic!("pair drag previews beside the holder: {previewed:?}"));
    assert_eq!(
        preview.domain.output.0, "out-b",
        "pair preview resolves the pointer output: {preview:?}"
    );
    assert_bystander_untouched(&previewed, bystander_output);
    let slot = preview.rect;
    let mut release_facts = truthful_facts(Some(bystander_output), false);
    for w in &mut release_facts {
        if w.window.0 == "win-a" {
            *w = fact("win-a", "out-b", slot.x + 60);
            w.rect = Some(rect(slot.x + 60, slot.y + 60, 40, 90));
        }
    }
    let mut release = command_report(3, release_facts, "win-a", None);
    release.gesture = Some(ingress(GesturePhase::Released, Some(cursor)));
    release.gesture_barrier = true;
    let released = accepted(&mut engine, &release);
    let mover = row_of(&released, "win-a");
    assert_eq!(
        mover.output.0, "out-b",
        "pair drop lands the mover on out-b: {mover:?}"
    );
    assert_eq!(
        mover.allocation,
        Some(slot),
        "pair drop commits the previewed slot beside the holder"
    );
    assert_bystander_untouched(&released, bystander_output);
}

#[test]
fn born_bystander_pair_drag_from_source_domain_commits() {
    pair_drag_to_out_b("out-a");
}

#[test]
fn born_bystander_pair_drag_to_target_domain_commits() {
    pair_drag_to_out_b("out-b");
}

#[test]
fn born_bystander_holder_send_provenance_survives_transfer() {
    // After the holder itself is sent to out-b and that arrival is
    // observed, later commands beside it on the new output still
    // execute: the born-hold provenance travels with the exception
    // record across the move.
    let (mut engine, _seed) = seeded(Some("out-a"), false);
    let report = command_report(
        2,
        truthful_facts(Some("out-a"), false),
        "win-fs",
        Some(send_right("win-fs")),
    );
    let (_reply, disposition) = run_command(&mut engine, &report);
    assert!(
        matches!(disposition, CommandDisposition::Executed(_)),
        "holder send must execute first, got {disposition:?}"
    );
    let arrived = |seq| {
        let mut windows = truthful_facts(Some("out-a"), false);
        for w in &mut windows {
            if w.window.0 == "win-fs" {
                *w = born_fs("win-fs", "out-b", 900);
            }
        }
        command_report(seq, windows, "win-a", None)
    };
    let settled = accepted(&mut engine, &arrived(3));
    let holder = row_of(&settled, "win-fs");
    assert_eq!(
        holder.output.0, "out-b",
        "holder arrives on out-b: {holder:?}"
    );
    assert_eq!(
        holder.allocation, None,
        "holder stays an exception: {holder:?}"
    );
    let follow = command_report(
        4,
        {
            let mut windows = truthful_facts(Some("out-a"), false);
            for w in &mut windows {
                if w.window.0 == "win-fs" {
                    *w = born_fs("win-fs", "out-b", 900);
                }
            }
            windows
        },
        "win-a",
        Some(send_right("win-a")),
    );
    let (reply, disposition) = run_command(&mut engine, &follow);
    assert_send_transferred(&reply, &disposition, "win-a");
    assert_bystander_untouched(&reply, "out-b");
}

#[test]
fn born_bystander_toggle_float_holder_subject_refuses() {
    // The float exception branch is the unfloat SUBJECT path, not a
    // bystander binding: a stamped hold observed non-floating
    // fullscreen must keep its original strict subject binding and
    // refuse, never reach fullscreen-subject admission.
    let (mut engine, _seed) = seeded(Some("out-a"), false);
    let report = command_report(
        2,
        truthful_facts(Some("out-a"), false),
        "win-fs",
        Some(WorldCommand::Operation(CoreCommand::ToggleFloat {
            window: WindowSubject::Window(WindowId("win-fs".to_owned())),
            float_rect: None,
        })),
    );
    let (reply, disposition) = run_command(&mut engine, &report);
    assert_eq!(
        disposition,
        CommandDisposition::Refused(CommandRejectKind::OperationRefused),
        "toggle-float of the born holder subject must refuse as operation-refused"
    );
    let holder = row_of(&reply, "win-fs");
    assert_eq!(
        holder.allocation, None,
        "holder subject gains no tile: {holder:?}"
    );
}

#[test]
fn born_bystander_maximized_fullscreen_bystander_still_binds() {
    // Convergence stamps a hold for any non-sticky non-floating
    // fullscreen observation, maximized included. Such a hold must
    // still bind as a bystander (here: pair rest-match on a send of
    // another window), even though subject-send eligibility keeps its
    // stricter non-maximized requirement.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let seed_windows = vec![
        fact("win-a", "out-a", 0),
        fact("win-b", "out-a", 100),
        born_max_fs("win-fs", "out-a", holder_x("out-a")),
        fact("win-t", "out-b", 800),
    ];
    let seed = accepted(
        &mut engine,
        &report_full(
            1,
            1,
            two_screens(),
            seed_windows,
            Vec::new(),
            "",
            None,
            None,
        ),
    );
    let holder = row_of(&seed, "win-fs");
    assert_eq!(
        holder.allocation, None,
        "maximized fullscreen holder is slotless at seed: {holder:?}"
    );
    let windows = vec![
        fact("win-a", "out-a", 0),
        fact("win-b", "out-a", 100),
        born_max_fs("win-fs", "out-a", holder_x("out-a")),
        fact("win-t", "out-b", 800),
    ];
    let report = command_report(2, windows, "win-a", Some(send_right("win-a")));
    let (reply, disposition) = run_command(&mut engine, &report);
    assert_send_transferred(&reply, &disposition, "win-a");
    assert_bystander_untouched(&reply, "out-a");
}

/// Seed with a fullscreen+maximized born holder on out-a.
fn seeded_max_fs_holder() -> WorldEngine {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let seed = accepted(
        &mut engine,
        &report_full(
            1,
            1,
            two_screens(),
            max_fs_facts(),
            Vec::new(),
            "",
            None,
            None,
        ),
    );
    let holder = row_of(&seed, "win-fs");
    assert_eq!(
        holder.allocation, None,
        "maximized fullscreen holder is slotless at seed: {holder:?}"
    );
    engine
}

fn max_fs_facts() -> Vec<WindowFact> {
    vec![
        fact("win-a", "out-a", 0),
        fact("win-b", "out-a", 100),
        born_max_fs("win-fs", "out-a", holder_x("out-a")),
        fact("win-t", "out-b", 800),
    ]
}

#[test]
fn born_bystander_maximized_fullscreen_holder_focus_crosses_output() {
    // Focus-subject asymmetry: a slotless fullscreen holder is a valid
    // cross-output focus origin (`valid_origin = entry.fullscreen`),
    // maximized overlay included, so focusing right from the holder
    // crosses to out-b's window instead of refusing.
    let mut engine = seeded_max_fs_holder();
    let report = command_report(
        2,
        max_fs_facts(),
        "win-fs",
        Some(WorldCommand::FocusDirectional {
            window: FocusDirectionalSubject::Window(WindowId("win-fs".to_owned())),
            direction: Direction::Right,
        }),
    );
    let (reply, disposition) = run_command(&mut engine, &report);
    assert!(
        matches!(disposition, CommandDisposition::Executed(_)),
        "cross-output focus from the maximized holder must execute, got {disposition:?}"
    );
    let request = reply
        .focus_request
        .as_ref()
        .unwrap_or_else(|| panic!("cross focus mints a request: {reply:?}"));
    assert_eq!(
        request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-t",
        "focus crosses to out-b: {request:?}"
    );
    assert_eq!(
        request.output.0, "out-b",
        "focus lands on out-b: {request:?}"
    );
    assert_eq!(
        request.cmd_seq,
        Some(2),
        "focus names its command: {request:?}"
    );
    assert!(
        reply.transfers.is_empty(),
        "cross focus mints no transfer: {:?}",
        reply.transfers
    );
    let holder = row_of(&reply, "win-fs");
    assert_eq!(holder.output.0, "out-a", "holder stays homed: {holder:?}");
    assert_eq!(holder.allocation, None, "holder stays slotless: {holder:?}");
}

#[test]
fn born_bystander_maximized_fullscreen_holder_send_subject_refuses() {
    // Deferred-send asymmetry: subject-send eligibility for a born hold
    // additionally requires non-maximized, so the same holder that
    // crosses as a focus subject refuses as a send subject and stays
    // homed slotless. The internal refusal kind is outside the wire
    // catalog, so the disposition falls back to `OperationRefused`.
    let mut engine = seeded_max_fs_holder();
    let report = command_report(2, max_fs_facts(), "win-fs", Some(send_right("win-fs")));
    let (reply, disposition) = run_command(&mut engine, &report);
    assert_eq!(
        disposition,
        CommandDisposition::Refused(CommandRejectKind::OperationRefused),
        "maximized holder send subject must refuse as operation-refused"
    );
    assert!(
        reply.transfers.is_empty(),
        "refused holder send mints no transfer: {:?}",
        reply.transfers
    );
    let holder = row_of(&reply, "win-fs");
    assert_eq!(holder.output.0, "out-a", "holder stays homed: {holder:?}");
    assert_eq!(holder.allocation, None, "holder stays slotless: {holder:?}");
}

#[test]
fn born_bystander_fixed_exit_automatic_float_binds_on_reobservation() {
    // A later fullscreen observation of the automatic fixed float binds
    // through the portable floating flag, without disturbing the holder.
    let (mut engine, _seed) = seeded(Some("out-a"), false);
    let mut windows = truthful_facts(Some("out-a"), false);
    for w in &mut windows {
        if w.window.0 == "win-fs" {
            *w = WindowFact {
                maximized: Some(true),
                hints: Some(fixed_hints()),
                ..fact("win-fs", "out-a", 300)
            };
        }
    }
    let exited = accepted(&mut engine, &command_report(2, windows, "win-a", None));
    let holder = row_of(&exited, "win-fs");
    assert!(
        holder.floating && holder.allocation.is_none(),
        "fixed exit keeps the holder an automatic float exception: {holder:?}"
    );
    let report = command_report(
        3,
        truthful_facts(Some("out-a"), false),
        "win-a",
        Some(send_right("win-a")),
    );
    let (reply, disposition) = run_command(&mut engine, &report);
    assert_send_transferred(&reply, &disposition, "win-a");
    assert_bystander_untouched(&reply, "out-a");
}

#[test]
fn born_bystander_provenance_clear_commits_after_truthful_floating() {
    // Truthful floating: the holder observed actually floating spends
    // its born hold while its exception flags already match the
    // observation, so the cleared flag is the only candidate
    // difference convergence must commit. Re-observing it fullscreen
    // afterwards mismatches instead of riding the stale hold.
    let (mut engine, _seed) = seeded(Some("out-a"), false);
    let mut windows = truthful_facts(Some("out-a"), false);
    for w in &mut windows {
        if w.window.0 == "win-fs" {
            *w = float_fact("win-fs", "out-a", 300, 100);
        }
    }
    let floated = accepted(&mut engine, &command_report(2, windows, "win-a", None));
    let holder = row_of(&floated, "win-fs");
    assert!(
        holder.floating && holder.allocation.is_none(),
        "truthfully floating holder stays a float exception: {holder:?}"
    );

    let report = command_report(
        3,
        truthful_facts(Some("out-a"), false),
        "win-a",
        Some(send_right("win-a")),
    );
    let (reply, disposition) = run_command(&mut engine, &report);
    assert_eq!(
        disposition,
        CommandDisposition::Refused(CommandRejectKind::OperationRefused),
        "send beside a spent-hold fullscreen re-observation must refuse"
    );
    assert!(
        reply.transfers.is_empty(),
        "refused send mints no transfer: {:?}",
        reply.transfers
    );
    assert_eq!(
        row_of(&reply, "win-a").output.0,
        "out-a",
        "mover stays homed on the source output"
    );
}
