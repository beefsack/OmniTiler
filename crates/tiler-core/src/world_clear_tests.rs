//! Directional maximize-clear lifecycle regressions: publication-first
//! admission/clear/continuation sequences, supersession ordering, focus and
//! view abandonment, held-domain deferral, and terminal observability.
//!
//! Split from [`crate::world_directional`] tests for source size: the
//! directional policy unit tests stay there; every test here drives the
//! retained clear lifecycle through [`crate::world_engine::WorldEngine`].
//! Shared report builders live in [`crate::world_v4_support_tests`].

use crate::directional::{OutputId, WindowId};
use crate::world_engine::{WorldEngine, WorldOutcome};
use crate::world_report::{
    CommandDisposition, CommandResult, ScopeAuthority, ScreenReport, WindowFact, WorldCommand,
    WorldReportV4,
};
use crate::world_v4_support_tests::{
    accepted, accepted_with_settlements, accepted_with_sink, desire, fact, float_fact, outcome_str,
    rect, report, report_full, screen,
};

fn retained_clears(engine: &WorldEngine) -> Vec<&crate::world_state::DirectionalClearMeta> {
    engine
        .world
        .settlement
        .retained_states
        .values()
        .filter_map(|b| match b.clear_meta() {
            Some(crate::world_state::ClearProvenance::Directional(meta)) => Some(meta),
            _ => None,
        })
        .collect()
}

fn clear_op(row: &crate::world_report::WindowDesire) -> Option<String> {
    row.state
        .iter()
        .find(|t| {
            t.property == crate::world_report::StateProperty::Maximized
                && !t.value
                && t.automatic_clear
                && t.authority == ScopeAuthority::Controlled
        })
        .map(|t| match t.command_seq {
            Some(seq) => format!("op-{seq}"),
            None => "op-born".to_owned(),
        })
}

fn clear_attempt_rev(
    revision: u64,
    window: &str,
    setter: crate::world_report::FrameSetter,
    pre: Option<bool>,
    post: Option<bool>,
) -> crate::world_report::StateAttempt {
    crate::world_report::StateAttempt {
        window: WindowId(window.to_owned()),
        property: crate::world_report::StateProperty::Maximized,
        target: false,
        revision,
        disposition: setter,
        pre,
        post,
        attempt_ms: 7,
    }
}

fn clear_attempt(
    operation_id: &str,
    window: &str,
    setter: crate::world_report::FrameSetter,
    pre: Option<bool>,
    post: Option<bool>,
) -> crate::world_report::StateAttempt {
    let revision = match operation_id {
        "op-forged" | "op-wrong" | "op-stale" => 999_999,
        _ => 2,
    };
    clear_attempt_rev(revision, window, setter, pre, post)
}

#[allow(clippy::too_many_arguments)]
fn report_clears(
    request_seq: u64,
    observation_seq: u64,
    screens: Vec<ScreenReport>,
    windows: Vec<WindowFact>,
    focused: &str,
    clears: Vec<crate::world_report::StateAttempt>,
) -> WorldReportV4 {
    let mut report = report_full(
        request_seq,
        observation_seq,
        screens,
        windows,
        Vec::new(),
        focused,
        None,
        None,
    );
    report.state_attempts = clears;
    report
}

#[test]
fn commandless_clear_continuation_float() {
    // Float route: the maximized move binds under op-13 and publishes
    // the one-shot clear desire; a commandless observation with
    // unmaximized facts plus the correlated accepted attempt resumes
    // the half-snap under the ORIGINAL op id. No second command, no
    // second clear, no replay.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let maximized = || WindowFact {
        maximized: Some(true),
        transient: Some(true),
        ..fact("win-max", "out-a", 100)
    };
    let cleared = || WindowFact {
        maximized: Some(false),
        ..maximized()
    };
    accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![maximized(), float_fact("win-target", "out-a", 300, 100)],
            None,
            None,
        ),
    );
    let (reply, settlements) = accepted_with_settlements(
        &mut engine,
        &report_full(
            2,
            2,
            vec![screen("out-a", 0)],
            vec![maximized(), float_fact("win-target", "out-a", 300, 100)],
            Vec::new(),
            "win-max",
            Some(13),
            Some(WorldCommand::MoveDirectional {
                window: crate::directional::WindowSubject::Window(WindowId("win-max".to_owned())),
                direction: crate::directional::Direction::Right,
                same_axis: crate::directional::SameAxisMove::default(),
            }),
        ),
    );
    assert_eq!(settlements.len(), 1);
    assert_eq!(
        outcome_str(&settlements[0].disposition),
        Some("move-maximize-clear")
    );
    assert_eq!(retained_clears(&engine).len(), 1);
    assert_eq!(retained_clears(&engine)[0].operation_id, "op-13");
    assert_eq!(
        clear_op(desire(&reply, "win-max")).as_deref(),
        Some("op-13"),
        "exactly one clear desire under the original op"
    );
    // Commandless continuation: unmaximized facts plus the correlated
    // accepted attempt. No command rides this report.
    let reply = accepted(
        &mut engine,
        &report_clears(
            3,
            3,
            vec![screen("out-a", 0)],
            vec![cleared(), float_fact("win-target", "out-a", 300, 100)],
            "win-max",
            vec![clear_attempt(
                "op-13",
                "win-max",
                crate::world_report::FrameSetter::Accepted,
                Some(true),
                Some(false),
            )],
        ),
    );
    assert!(
        retained_clears(&engine).is_empty(),
        "proof consumes the binding exactly once"
    );
    assert_eq!(engine.world.settlement.retained_floats.len(), 1);
    assert_eq!(
        engine.world.settlement.retained_floats[0].operation_id,
        "op-13"
    );
    let row = desire(&reply, "win-max");
    assert_eq!(row.frame_operation.as_deref(), Some("op-13"));
    assert_eq!(row.effective_frame, Some(rect(404, 8, 388, 544)));
    assert_eq!(
        clear_op(row),
        None,
        "spent before any second dispatch: no re-actuation"
    );
    assert!(
        reply.operation_settled.iter().any(|event| {
            event.operation_id == "op-13"
                && event.window.0 == "win-max"
                && event.outcome == crate::world_report::OperationOutcome::ClearContinuedFloat
        }),
        "continuation observable under original op (not frame proof), got {:?}",
        reply.operation_settled
    );
    // Frame arrival at the half settles the retained float under the
    // same op: the desire withdraws, proven by observation alone.
    // Retirement of the clear above is NOT proof the frame arrived:
    // only this arrival confirms the float.
    let arrived = || WindowFact {
        rect: Some(rect(404, 8, 388, 544)),
        maximized: Some(false),
        ..maximized()
    };
    let reply = accepted(
        &mut engine,
        &report_clears(
            4,
            4,
            vec![screen("out-a", 0)],
            vec![arrived(), float_fact("win-target", "out-a", 300, 100)],
            "win-max",
            Vec::new(),
        ),
    );
    assert!(
        engine.world.settlement.retained_floats.is_empty(),
        "arrival confirms the float"
    );
    assert_eq!(
        desire(&reply, "win-max").frame_operation,
        None,
        "confirmed desire withdraws"
    );
}

#[test]
fn tiled_maximize_publishes_clear_before_attempt() {
    // Production-shaped tiled discriminator: normal tile admission,
    // maximize retaining its slot, one directional intent, actionable
    // clear token under the original op BEFORE any attempt. The
    // production seam cannot stage an attempt from a reply without it.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let maximized = || WindowFact {
        maximized: Some(true),
        ..fact("win-max", "out-a", 0)
    };
    accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![screen("out-a", 0), screen("out-b", 800)],
            vec![maximized(), fact("win-b", "out-b", 900)],
            None,
            None,
        ),
    );
    let (reply, settlements) = accepted_with_settlements(
        &mut engine,
        &report_full(
            2,
            2,
            vec![screen("out-a", 0), screen("out-b", 800)],
            vec![maximized(), fact("win-b", "out-b", 900)],
            Vec::new(),
            "win-max",
            Some(13),
            Some(WorldCommand::MoveDirectional {
                window: crate::directional::WindowSubject::Window(WindowId("win-max".to_owned())),
                direction: crate::directional::Direction::Right,
                same_axis: crate::directional::SameAxisMove::default(),
            }),
        ),
    );
    assert_eq!(settlements.len(), 1);
    assert_eq!(
        outcome_str(&settlements[0].disposition),
        Some("move-maximize-clear")
    );
    assert_eq!(
        clear_op(desire(&reply, "win-max")).as_deref(),
        Some("op-13"),
        "tiled rows publish the retained pending-none clear token under the original op"
    );
}

#[test]
fn commandless_clear_continuation_tiled() {
    // Tiled route: the same commandless proof resumes the original
    // move tiled-as-tiled under the original op id (cross-output
    // transfer), with no directional result polluting the
    // observation-only reply.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let maximized = || WindowFact {
        maximized: Some(true),
        ..fact("win-max", "out-a", 0)
    };
    let cleared = || WindowFact {
        maximized: Some(false),
        ..fact("win-max", "out-a", 0)
    };
    accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![screen("out-a", 0), screen("out-b", 800)],
            vec![maximized(), fact("win-b", "out-b", 900)],
            None,
            None,
        ),
    );
    let (_reply, settlements) = accepted_with_settlements(
        &mut engine,
        &report_full(
            2,
            2,
            vec![screen("out-a", 0), screen("out-b", 800)],
            vec![maximized(), fact("win-b", "out-b", 900)],
            Vec::new(),
            "win-max",
            Some(13),
            Some(WorldCommand::MoveDirectional {
                window: crate::directional::WindowSubject::Window(WindowId("win-max".to_owned())),
                direction: crate::directional::Direction::Right,
                same_axis: crate::directional::SameAxisMove::default(),
            }),
        ),
    );
    assert_eq!(settlements.len(), 1);
    assert_eq!(
        outcome_str(&settlements[0].disposition),
        Some("move-maximize-clear")
    );
    assert!(!retained_clears(&engine)[0].float_route);
    let (reply, follow_settlements) = accepted_with_settlements(
        &mut engine,
        &report_clears(
            3,
            3,
            vec![screen("out-a", 0), screen("out-b", 800)],
            vec![cleared(), fact("win-b", "out-b", 900)],
            "win-max",
            vec![clear_attempt(
                "op-13",
                "win-max",
                crate::world_report::FrameSetter::Accepted,
                Some(true),
                Some(false),
            )],
        ),
    );
    assert!(
        retained_clears(&engine).is_empty(),
        "proof consumes the binding exactly once"
    );
    assert!(
        follow_settlements.is_empty(),
        "commandless continuation carries no directional settlement, got {:?}",
        follow_settlements
    );
    assert!(
        reply.transfers.iter().any(|transfer| {
            transfer.operation_id == "op-13" && transfer.target_output.0 == "out-b"
        }),
        "original intent resumes tiled-as-tiled under op-13, got {:?}",
        reply.transfers
    );
    assert!(
        reply.operation_settled.iter().any(|event| {
            event.operation_id == "op-13"
                && event.outcome == crate::world_report::OperationOutcome::ClearContinuedTiled
        }),
        "tiled continuation observable under original op, got {:?}",
        reply.operation_settled
    );
}

#[test]
fn clear_external_clear_alone_abandons_without_continuation() {
    // An externally cleared window (unmaximized facts, no correlated
    // accepted attempt) abandons the binding: never a continuation.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let maximized = || WindowFact {
        maximized: Some(true),
        transient: Some(true),
        ..fact("win-max", "out-a", 100)
    };
    let cleared = || WindowFact {
        maximized: Some(false),
        ..maximized()
    };
    accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![maximized(), float_fact("win-target", "out-a", 300, 100)],
            None,
            None,
        ),
    );
    accepted(
        &mut engine,
        &report_full(
            2,
            2,
            vec![screen("out-a", 0)],
            vec![maximized(), float_fact("win-target", "out-a", 300, 100)],
            Vec::new(),
            "win-max",
            Some(13),
            Some(WorldCommand::MoveDirectional {
                window: crate::directional::WindowSubject::Window(WindowId("win-max".to_owned())),
                direction: crate::directional::Direction::Right,
                same_axis: crate::directional::SameAxisMove::default(),
            }),
        ),
    );
    assert_eq!(retained_clears(&engine).len(), 1);
    let reply = accepted(
        &mut engine,
        &report_clears(
            3,
            3,
            vec![screen("out-a", 0)],
            vec![cleared(), float_fact("win-target", "out-a", 300, 100)],
            "win-max",
            Vec::new(),
        ),
    );
    assert!(
        retained_clears(&engine).is_empty(),
        "external clear abandons the binding"
    );
    assert!(
        engine.world.settlement.retained_floats.is_empty(),
        "no continuation without proof, got {:?}",
        engine.world.settlement.retained_floats
    );
    assert_eq!(
        desire(&reply, "win-max").frame_operation,
        None,
        "no half authorized from an external clear"
    );
    assert!(
        reply.operation_settled.iter().any(|event| {
            event.operation_id == "op-13"
                && event.outcome
                    == crate::world_report::OperationOutcome::ClearAbandonedExternalClear
        }),
        "abandonment observable with original op/window/reason, got {:?}",
        reply.operation_settled
    );
}

#[test]
fn clear_refusal_retires_and_still_maximized_holds() {
    // Proven native refusal retires the binding with no loop; a still-
    // maximized subject with accepted-but-unproven evidence holds
    // without ever counting as success.
    use crate::world_report::FrameSetter;
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let maximized = || WindowFact {
        maximized: Some(true),
        transient: Some(true),
        ..fact("win-max", "out-a", 100)
    };
    accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![maximized(), float_fact("win-target", "out-a", 300, 100)],
            None,
            None,
        ),
    );
    accepted(
        &mut engine,
        &report_full(
            2,
            2,
            vec![screen("out-a", 0)],
            vec![maximized(), float_fact("win-target", "out-a", 300, 100)],
            Vec::new(),
            "win-max",
            Some(13),
            Some(WorldCommand::MoveDirectional {
                window: crate::directional::WindowSubject::Window(WindowId("win-max".to_owned())),
                direction: crate::directional::Direction::Right,
                same_axis: crate::directional::SameAxisMove::default(),
            }),
        ),
    );
    // Explicit refusal with the unchanged maximized preimage retires.
    let reply = accepted(
        &mut engine,
        &report_clears(
            3,
            3,
            vec![screen("out-a", 0)],
            vec![maximized(), float_fact("win-target", "out-a", 300, 100)],
            "win-max",
            vec![clear_attempt(
                "op-13",
                "win-max",
                FrameSetter::Refused,
                Some(true),
                Some(true),
            )],
        ),
    );
    assert!(
        retained_clears(&engine).is_empty(),
        "proven refusal retires with no loop"
    );
    assert!(
        engine.world.settlement.retained_floats.is_empty(),
        "refusal authorizes nothing"
    );
    assert_eq!(
        clear_op(desire(&reply, "win-max")),
        None,
        "spent desire never re-actuates"
    );
    assert!(
        reply.operation_settled.iter().any(|event| {
            event.operation_id == "op-13"
                && event.outcome == crate::world_report::OperationOutcome::ClearRefusedProven
        }),
        "refusal observable with original op/window/reason, got {:?}",
        reply.operation_settled
    );
    // Rebind, then hold on still-maximized accepted evidence that
    // proves no transition: the binding stays, the desire withholds.
    let bind_reply = accepted(
        &mut engine,
        &report_full(
            4,
            4,
            vec![screen("out-a", 0)],
            vec![maximized(), float_fact("win-target", "out-a", 300, 100)],
            Vec::new(),
            "win-max",
            Some(15),
            Some(WorldCommand::MoveDirectional {
                window: crate::directional::WindowSubject::Window(WindowId("win-max".to_owned())),
                direction: crate::directional::Direction::Right,
                same_axis: crate::directional::SameAxisMove::default(),
            }),
        ),
    );
    let reply = accepted(
        &mut engine,
        &report_clears(
            5,
            5,
            vec![screen("out-a", 0)],
            vec![maximized(), float_fact("win-target", "out-a", 300, 100)],
            "win-max",
            vec![clear_attempt_rev(
                bind_reply.state_revision,
                "win-max",
                FrameSetter::Accepted,
                Some(true),
                Some(true),
            )],
        ),
    );
    assert_eq!(
        retained_clears(&engine).len(),
        1,
        "still-maximized holds with the binding intact"
    );
    assert_eq!(
        clear_op(desire(&reply, "win-max")),
        None,
        "no re-actuation after an attempt"
    );
    assert!(
        engine.world.settlement.retained_floats.is_empty(),
        "unchanged maximized is never success"
    );
}

#[test]
fn clear_ambiguous_throw_holds_without_retry_then_fresh_intent_supersedes() {
    // A throwing attempt latches ambiguity with no retry while still
    // maximized. A later unmaximized observation WITHOUT a new attempt
    // must NOT continue, yet must NOT abandon either: the correlated
    // attempt may be our own clear completing asynchronously, so the
    // binding holds with its staged evidence unchanged, no terminal,
    // no continuation, no second attempt. A fresh same-window intent
    // then supersedes the held binding and works independently.
    use crate::world_report::FrameSetter;
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let maximized = || WindowFact {
        maximized: Some(true),
        transient: Some(true),
        ..fact("win-max", "out-a", 100)
    };
    let cleared = || WindowFact {
        maximized: Some(false),
        ..maximized()
    };
    accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![maximized(), float_fact("win-target", "out-a", 300, 100)],
            None,
            None,
        ),
    );
    accepted(
        &mut engine,
        &report_full(
            2,
            2,
            vec![screen("out-a", 0)],
            vec![maximized(), float_fact("win-target", "out-a", 300, 100)],
            Vec::new(),
            "win-max",
            Some(13),
            Some(WorldCommand::MoveDirectional {
                window: crate::directional::WindowSubject::Window(WindowId("win-max".to_owned())),
                direction: crate::directional::Direction::Right,
                same_axis: crate::directional::SameAxisMove::default(),
            }),
        ),
    );
    let reply = accepted(
        &mut engine,
        &report_clears(
            3,
            3,
            vec![screen("out-a", 0)],
            vec![maximized(), float_fact("win-target", "out-a", 300, 100)],
            "win-max",
            vec![clear_attempt(
                "op-13",
                "win-max",
                FrameSetter::Threw,
                None,
                None,
            )],
        ),
    );
    assert_eq!(
        retained_clears(&engine).len(),
        1,
        "throw latches ambiguity with no retry"
    );
    assert!(retained_clears(&engine)[0].ambiguous);
    assert_eq!(
        clear_op(desire(&reply, "win-max")),
        None,
        "spent operation never re-actuates"
    );
    assert!(reply.operation_settled.is_empty(), "hold emits no terminal");
    // Later unmaximized facts with NO new attempt: the truthful spent
    // connector emits nothing more for op-13. No continuation, yet no
    // abandonment either: the held binding persists with its staged
    // Threw evidence unchanged.
    let reply = accepted(
        &mut engine,
        &report_clears(
            4,
            4,
            vec![screen("out-a", 0)],
            vec![cleared(), float_fact("win-target", "out-a", 300, 100)],
            "win-max",
            Vec::new(),
        ),
    );
    assert_eq!(
        retained_clears(&engine).len(),
        1,
        "ambiguous hold persists with binding and pending unchanged"
    );
    assert!(retained_clears(&engine)[0].ambiguous);
    assert_eq!(retained_clears(&engine)[0].operation_id, "op-13");
    assert!(
        engine.world.settlement.retained_floats.is_empty(),
        "no continuation without accepted proof, got {:?}",
        engine.world.settlement.retained_floats
    );
    assert_eq!(
        desire(&reply, "win-max").frame_operation,
        None,
        "no half authorized without proof"
    );
    assert!(
        reply.operation_settled.is_empty(),
        "hold emits no terminal, got {:?}",
        reply.operation_settled
    );
    // A fresh same-window intent supersedes the held binding and works
    // independently: old op-13 retires with one Superseded event and
    // never continues, while the fresh move authorizes its own half
    // under the new op.
    let mut fresh = report_full(
        5,
        5,
        vec![screen("out-a", 0)],
        vec![cleared(), float_fact("win-target", "out-a", 300, 100)],
        Vec::new(),
        "win-max",
        Some(15),
        Some(WorldCommand::MoveDirectional {
            window: crate::directional::WindowSubject::Window(WindowId("win-max".to_owned())),
            direction: crate::directional::Direction::Right,
            same_axis: crate::directional::SameAxisMove::default(),
        }),
    );
    fresh.state_attempts = Vec::new();
    let (outcome, settlements) = engine.handle_report(&fresh, &[]);
    let WorldOutcome::Accepted(reply) = outcome else {
        panic!("expected accepted report, got {outcome:?}");
    };
    assert!(
        reply.operation_settled.iter().any(|event| {
            event.operation_id == "op-13"
                && event.window.0 == "win-max"
                && event.outcome == crate::world_report::OperationOutcome::ClearSuperseded
        }),
        "held binding superseded with original op/window/reason, got {:?}",
        reply.operation_settled
    );
    assert!(
        !reply.operation_settled.iter().any(|event| {
            event.operation_id == "op-13"
                && matches!(
                    event.outcome,
                    crate::world_report::OperationOutcome::ClearContinuedTiled
                        | crate::world_report::OperationOutcome::ClearContinuedFloat
                )
        }),
        "superseded op-13 never continues, got {:?}",
        reply.operation_settled
    );
    assert_eq!(settlements.len(), 1);
    assert_eq!(
        outcome_str(&settlements[0].disposition),
        Some("move-float-applied"),
        "fresh intent works independently under its own op"
    );
    assert_eq!(retained_clears(&engine).len(), 0);
    assert_eq!(engine.world.settlement.retained_floats.len(), 1);
    assert_eq!(
        engine.world.settlement.retained_floats[0].operation_id,
        "op-15"
    );
}

#[test]
fn clear_unknown_current_focus_holds_not_abandons() {
    // Unknown CURRENT focus holds (cannot safely continue); only known
    // changed focus abandons. The binding persists with no terminal.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let maximized = || WindowFact {
        maximized: Some(true),
        transient: Some(true),
        ..fact("win-max", "out-a", 100)
    };
    let cleared = || WindowFact {
        maximized: Some(false),
        ..maximized()
    };
    accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![maximized(), float_fact("win-target", "out-a", 300, 100)],
            None,
            None,
        ),
    );
    accepted(
        &mut engine,
        &report_full(
            2,
            2,
            vec![screen("out-a", 0)],
            vec![maximized(), float_fact("win-target", "out-a", 300, 100)],
            Vec::new(),
            "win-max",
            Some(13),
            Some(WorldCommand::MoveDirectional {
                window: crate::directional::WindowSubject::Window(WindowId("win-max".to_owned())),
                direction: crate::directional::Direction::Right,
                same_axis: crate::directional::SameAxisMove::default(),
            }),
        ),
    );
    // Unknown current focus ("") with unmaximized + accepted proof:
    // holds, never continues, never abandons.
    let reply = accepted(
        &mut engine,
        &report_clears(
            3,
            3,
            vec![screen("out-a", 0)],
            vec![cleared(), float_fact("win-target", "out-a", 300, 100)],
            "",
            vec![clear_attempt(
                "op-13",
                "win-max",
                crate::world_report::FrameSetter::Accepted,
                Some(true),
                Some(false),
            )],
        ),
    );
    assert_eq!(
        retained_clears(&engine).len(),
        1,
        "unknown current focus holds with identities preserved"
    );
    assert!(
        engine.world.settlement.retained_floats.is_empty(),
        "no continuation on unknown focus"
    );
    assert!(
        reply.operation_settled.is_empty(),
        "hold emits no terminal, got {:?}",
        reply.operation_settled
    );
}

#[test]
fn clear_empty_original_focus_abandons_on_known_other() {
    // Unknown ORIGINAL focus with unknown current holds, but a known
    // current focus naming another window abandons: the native
    // exact-subject proof already ties the request, so no stale intent
    // survives known wrong focus to resume later. The retained baseline
    // is never guessed or latched.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let maximized = || WindowFact {
        maximized: Some(true),
        transient: Some(true),
        ..fact("win-max", "out-a", 100)
    };
    let cleared = || WindowFact {
        maximized: Some(false),
        ..maximized()
    };
    accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![maximized(), float_fact("win-target", "out-a", 300, 100)],
            None,
            None,
        ),
    );
    // Bind with empty original focus.
    accepted(
        &mut engine,
        &report_full(
            2,
            2,
            vec![screen("out-a", 0)],
            vec![maximized(), float_fact("win-target", "out-a", 300, 100)],
            Vec::new(),
            "",
            Some(13),
            Some(WorldCommand::MoveDirectional {
                window: crate::directional::WindowSubject::Window(WindowId("win-max".to_owned())),
                direction: crate::directional::Direction::Right,
                same_axis: crate::directional::SameAxisMove::default(),
            }),
        ),
    );
    assert_eq!(retained_clears(&engine)[0].focus, "");
    // Unknown current focus holds first (no contradiction yet).
    let reply = accepted(
        &mut engine,
        &report_clears(
            3,
            3,
            vec![screen("out-a", 0)],
            vec![cleared(), float_fact("win-target", "out-a", 300, 100)],
            "",
            vec![clear_attempt(
                "op-13",
                "win-max",
                crate::world_report::FrameSetter::Accepted,
                Some(true),
                Some(false),
            )],
        ),
    );
    assert_eq!(retained_clears(&engine).len(), 1, "unknown holds");
    assert_eq!(
        retained_clears(&engine)[0].focus,
        "",
        "retained focus stays immutable, never latched"
    );
    assert!(reply.operation_settled.is_empty());
    // Known current focus on another window abandons promptly with the
    // original op/window/reason; nothing resumes later.
    let reply = accepted(
        &mut engine,
        &report_clears(
            4,
            4,
            vec![screen("out-a", 0)],
            vec![cleared(), float_fact("win-target", "out-a", 300, 100)],
            "win-target",
            Vec::new(),
        ),
    );
    assert!(
        retained_clears(&engine).is_empty(),
        "known wrong focus retires promptly"
    );
    assert!(
        engine.world.settlement.retained_floats.is_empty(),
        "nothing resumes later"
    );
    assert!(
        reply.operation_settled.iter().any(|event| {
            event.operation_id == "op-13"
                && event.window.0 == "win-max"
                && event.outcome
                    == crate::world_report::OperationOutcome::ClearAbandonedFocusChanged
                && event.cause.as_deref() == Some("non-subject-focus")
        }),
        "abandonment observable with original op/window/reason, got {:?}",
        reply.operation_settled
    );
}

#[test]
fn clear_unknown_baseline_subject_focus_continues() {
    // Unknown baseline plus exact-subject current focus permits
    // continuation with accepted proof; the baseline stays immutable.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let maximized = || WindowFact {
        maximized: Some(true),
        transient: Some(true),
        ..fact("win-max", "out-a", 100)
    };
    let cleared = || WindowFact {
        maximized: Some(false),
        ..maximized()
    };
    accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![maximized(), float_fact("win-target", "out-a", 300, 100)],
            None,
            None,
        ),
    );
    accepted(
        &mut engine,
        &report_full(
            2,
            2,
            vec![screen("out-a", 0)],
            vec![maximized(), float_fact("win-target", "out-a", 300, 100)],
            Vec::new(),
            "",
            Some(13),
            Some(WorldCommand::MoveDirectional {
                window: crate::directional::WindowSubject::Window(WindowId("win-max".to_owned())),
                direction: crate::directional::Direction::Right,
                same_axis: crate::directional::SameAxisMove::default(),
            }),
        ),
    );
    let reply = accepted(
        &mut engine,
        &report_clears(
            3,
            3,
            vec![screen("out-a", 0)],
            vec![cleared(), float_fact("win-target", "out-a", 300, 100)],
            "win-max",
            vec![clear_attempt(
                "op-13",
                "win-max",
                crate::world_report::FrameSetter::Accepted,
                Some(true),
                Some(false),
            )],
        ),
    );
    assert!(retained_clears(&engine).is_empty());
    assert_eq!(engine.world.settlement.retained_floats.len(), 1);
    assert_eq!(
        engine.world.settlement.retained_floats[0].operation_id,
        "op-13"
    );
    assert!(
        reply.operation_settled.iter().any(|event| {
            event.operation_id == "op-13"
                && event.outcome == crate::world_report::OperationOutcome::ClearContinuedFloat
        }),
        "continuation observable, got {:?}",
        reply.operation_settled
    );
}

#[test]
fn clear_known_non_subject_baseline_retires_promptly() {
    // A KNOWN original focus naming a non-subject window retires
    // promptly with `baseline-non-subject`, even when unchanged: the
    // intent was never its subject's, so it must not linger to resume
    // later.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let maximized = || WindowFact {
        maximized: Some(true),
        transient: Some(true),
        ..fact("win-max", "out-a", 100)
    };
    let cleared = || WindowFact {
        maximized: Some(false),
        ..maximized()
    };
    accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![maximized(), float_fact("win-target", "out-a", 300, 100)],
            None,
            None,
        ),
    );
    // Bind with a known non-subject baseline focus.
    accepted(
        &mut engine,
        &report_full(
            2,
            2,
            vec![screen("out-a", 0)],
            vec![maximized(), float_fact("win-target", "out-a", 300, 100)],
            Vec::new(),
            "win-target",
            Some(13),
            Some(WorldCommand::MoveDirectional {
                window: crate::directional::WindowSubject::Window(WindowId("win-max".to_owned())),
                direction: crate::directional::Direction::Right,
                same_axis: crate::directional::SameAxisMove::default(),
            }),
        ),
    );
    assert_eq!(retained_clears(&engine)[0].focus, "win-target");
    // Unchanged non-subject focus still retires: never its subject's.
    let reply = accepted(
        &mut engine,
        &report_clears(
            3,
            3,
            vec![screen("out-a", 0)],
            vec![cleared(), float_fact("win-target", "out-a", 300, 100)],
            "win-target",
            vec![clear_attempt(
                "op-13",
                "win-max",
                crate::world_report::FrameSetter::Accepted,
                Some(true),
                Some(false),
            )],
        ),
    );
    assert!(
        retained_clears(&engine).is_empty(),
        "non-subject baseline retires promptly, never lingers"
    );
    assert!(
        engine.world.settlement.retained_floats.is_empty(),
        "nothing resumes"
    );
    assert!(
        reply.operation_settled.iter().any(|event| {
            event.operation_id == "op-13"
                && event.window.0 == "win-max"
                && event.outcome
                    == crate::world_report::OperationOutcome::ClearAbandonedFocusChanged
                && event.cause.as_deref() == Some("baseline-non-subject")
        }),
        "retirement observable with original op/window/reason, got {:?}",
        reply.operation_settled
    );
}

#[test]
fn clear_changed_focus_view_domain_abandons() {
    // Changed lifetime focus, displayed view, or homing abandons the
    // binding: the proof no longer names the bound intent.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let maximized = || WindowFact {
        maximized: Some(true),
        transient: Some(true),
        ..fact("win-max", "out-a", 100)
    };
    let cleared = || WindowFact {
        maximized: Some(false),
        ..maximized()
    };
    let bind = |engine: &mut WorldEngine, seq: u64, cmd: u64| {
        accepted(
            engine,
            &report(
                seq,
                seq,
                vec![screen("out-a", 0)],
                vec![maximized(), float_fact("win-target", "out-a", 300, 100)],
                None,
                None,
            ),
        );
        accepted(
            engine,
            &report_full(
                seq + 1,
                seq + 1,
                vec![screen("out-a", 0)],
                vec![maximized(), float_fact("win-target", "out-a", 300, 100)],
                Vec::new(),
                "win-max",
                Some(cmd),
                Some(WorldCommand::MoveDirectional {
                    window: crate::directional::WindowSubject::Window(WindowId(
                        "win-max".to_owned(),
                    )),
                    direction: crate::directional::Direction::Right,
                    same_axis: crate::directional::SameAxisMove::default(),
                }),
            ),
        );
    };
    // Focus change abandons with an observable terminal.
    bind(&mut engine, 1, 13);
    let reply = accepted(
        &mut engine,
        &report_clears(
            3,
            3,
            vec![screen("out-a", 0)],
            vec![cleared(), float_fact("win-target", "out-a", 300, 100)],
            "win-target",
            vec![clear_attempt(
                "op-13",
                "win-max",
                crate::world_report::FrameSetter::Accepted,
                Some(true),
                Some(false),
            )],
        ),
    );
    assert!(retained_clears(&engine).is_empty(), "focus change abandons");
    assert!(
        engine.world.settlement.retained_floats.is_empty(),
        "no continuation raced"
    );
    assert!(
        reply.operation_settled.iter().any(|event| {
            event.operation_id == "op-13"
                && event.outcome
                    == crate::world_report::OperationOutcome::ClearAbandonedFocusChanged
        }),
        "focus abandonment observable, got {:?}",
        reply.operation_settled
    );
    // Displayed-view change abandons. The logical-echo views lane is
    // inert native-free (and has no v4 slot), so the view move rides a
    // real SelectWorkspace command on its own report: settle runs
    // pre-command, so the proof report follows and observes the moved
    // view. The old views-echo setup never moved the view.
    bind(&mut engine, 5, 15);
    let spare = engine
        .world
        .workspace
        .mapping
        .get("out-a")
        .expect("ring retained")
        .iter()
        .find(|id| Some(*id) != retained_clears(&engine)[0].view.as_ref())
        .expect("spare workspace exists")
        .clone();
    let selected = report_full(
        7,
        7,
        vec![screen("out-a", 0)],
        vec![maximized(), float_fact("win-target", "out-a", 300, 100)],
        vec![],
        "win-max",
        Some(16),
        Some(WorldCommand::SelectWorkspace {
            output: OutputId("out-a".to_owned()),
            workspace: crate::directional::WorkspaceId(spare.clone()),
        }),
    );
    let _ = accepted(&mut engine, &selected);
    let reply = accepted(
        &mut engine,
        &report_clears(
            8,
            8,
            vec![screen("out-a", 0)],
            vec![cleared(), float_fact("win-target", "out-a", 300, 100)],
            "win-max",
            vec![clear_attempt(
                "op-15",
                "win-max",
                crate::world_report::FrameSetter::Accepted,
                Some(true),
                Some(false),
            )],
        ),
    );
    assert!(retained_clears(&engine).is_empty(), "view change abandons");
    assert!(
        engine.world.settlement.retained_floats.is_empty(),
        "no continuation raced"
    );
    assert!(
        reply.operation_settled.iter().any(|event| {
            event.operation_id == "op-15"
                && event.outcome == crate::world_report::OperationOutcome::ClearAbandonedViewChanged
        }),
        "view abandonment observable, got {:?}",
        reply.operation_settled
    );
    // Homing change abandons.
    bind(&mut engine, 9, 17);
    let cleared_b = || WindowFact {
        maximized: Some(false),
        transient: Some(true),
        ..fact("win-max", "out-b", 100)
    };
    let reply = accepted(
        &mut engine,
        &report_clears(
            11,
            11,
            vec![screen("out-a", 0), screen("out-b", 800)],
            vec![cleared_b(), float_fact("win-target", "out-a", 300, 100)],
            "win-max",
            vec![clear_attempt(
                "op-17",
                "win-max",
                crate::world_report::FrameSetter::Accepted,
                Some(true),
                Some(false),
            )],
        ),
    );
    assert!(
        retained_clears(&engine).is_empty(),
        "homing change abandons"
    );
    assert!(
        engine.world.settlement.retained_floats.is_empty(),
        "no continuation raced"
    );
    assert!(
        reply.operation_settled.iter().any(|event| {
            event.operation_id == "op-17"
                && event.outcome
                    == crate::world_report::OperationOutcome::ClearAbandonedHomingChanged
        }),
        "homing abandonment observable, got {:?}",
        reply.operation_settled
    );
}

#[test]
fn clear_close_prunes_and_abandoned_binding_never_reapplies() {
    // Explicit close prunes the binding; an abandoned binding can never
    // affect a later independent intent, including the same direction.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let maximized = || WindowFact {
        maximized: Some(true),
        transient: Some(true),
        ..fact("win-max", "out-a", 100)
    };
    accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![maximized(), float_fact("win-target", "out-a", 300, 100)],
            None,
            None,
        ),
    );
    accepted(
        &mut engine,
        &report_full(
            2,
            2,
            vec![screen("out-a", 0)],
            vec![maximized(), float_fact("win-target", "out-a", 300, 100)],
            Vec::new(),
            "win-max",
            Some(13),
            Some(WorldCommand::MoveDirectional {
                window: crate::directional::WindowSubject::Window(WindowId("win-max".to_owned())),
                direction: crate::directional::Direction::Right,
                same_axis: crate::directional::SameAxisMove::default(),
            }),
        ),
    );
    assert_eq!(retained_clears(&engine).len(), 1);
    // Explicit close prunes even with a correlated attempt attached.
    let mut closed = report_clears(
        3,
        3,
        vec![screen("out-a", 0)],
        vec![float_fact("win-target", "out-a", 300, 100)],
        "win-target",
        vec![clear_attempt(
            "op-13",
            "win-max",
            crate::world_report::FrameSetter::Accepted,
            Some(true),
            Some(false),
        )],
    );
    closed.closed = vec![WindowId("win-max".to_owned())];
    accepted(&mut engine, &closed);
    assert!(retained_clears(&engine).is_empty(), "close prunes");
    assert!(
        engine.world.settlement.retained_floats.is_empty(),
        "close settles"
    );
    // A later independent intent in the same direction binds fresh and
    // proceeds on its own proof, unaffected by the abandoned binding.
    let (_reply, settlements) = accepted_with_settlements(
        &mut engine,
        &report_full(
            4,
            4,
            vec![screen("out-a", 0)],
            vec![maximized(), float_fact("win-target", "out-a", 300, 100)],
            Vec::new(),
            "win-max",
            Some(15),
            Some(WorldCommand::MoveDirectional {
                window: crate::directional::WindowSubject::Window(WindowId("win-max".to_owned())),
                direction: crate::directional::Direction::Right,
                same_axis: crate::directional::SameAxisMove::default(),
            }),
        ),
    );
    assert_eq!(settlements.len(), 1);
    assert_eq!(
        outcome_str(&settlements[0].disposition),
        Some("move-maximize-clear")
    );
    assert_eq!(retained_clears(&engine).len(), 1);
    assert_eq!(retained_clears(&engine)[0].operation_id, "op-15");
}

#[test]
fn clear_same_window_new_intent_supersedes_without_consuming() {
    // No later user command consumes a pending binding: any same-window
    // new intent supersedes the old one and re-evaluates fresh.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let maximized = || WindowFact {
        maximized: Some(true),
        transient: Some(true),
        ..fact("win-max", "out-a", 100)
    };
    accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![maximized(), float_fact("win-target", "out-a", 300, 100)],
            None,
            None,
        ),
    );
    accepted(
        &mut engine,
        &report_full(
            2,
            2,
            vec![screen("out-a", 0)],
            vec![maximized(), float_fact("win-target", "out-a", 300, 100)],
            Vec::new(),
            "win-max",
            Some(13),
            Some(WorldCommand::MoveDirectional {
                window: crate::directional::WindowSubject::Window(WindowId("win-max".to_owned())),
                direction: crate::directional::Direction::Right,
                same_axis: crate::directional::SameAxisMove::default(),
            }),
        ),
    );
    assert_eq!(retained_clears(&engine)[0].operation_id, "op-13");
    // A same-window move in another direction supersedes: the old op
    // never continues, the fresh intent binds under its own op.
    let (_reply, settlements) = accepted_with_settlements(
        &mut engine,
        &report_full(
            3,
            3,
            vec![screen("out-a", 0)],
            vec![maximized(), float_fact("win-target", "out-a", 300, 100)],
            Vec::new(),
            "win-max",
            Some(14),
            Some(WorldCommand::MoveDirectional {
                window: crate::directional::WindowSubject::Window(WindowId("win-max".to_owned())),
                direction: crate::directional::Direction::Left,
                same_axis: crate::directional::SameAxisMove::default(),
            }),
        ),
    );
    assert_eq!(settlements.len(), 1);
    assert_eq!(
        outcome_str(&settlements[0].disposition),
        Some("move-maximize-clear")
    );
    assert_eq!(retained_clears(&engine).len(), 1);
    assert_eq!(retained_clears(&engine)[0].operation_id, "op-14");
    assert_eq!(retained_clears(&engine)[0].direction, "left");
    // Proof for the SUPERSEDED op-13 can never continue anything. The
    // subject is still maximized (op-14 never dispatched), so op-14
    // holds untouched while the stale op-13 proof reads as absent.
    let reply = accepted(
        &mut engine,
        &report_clears(
            4,
            4,
            vec![screen("out-a", 0)],
            vec![maximized(), float_fact("win-target", "out-a", 300, 100)],
            "win-max",
            vec![clear_attempt(
                "op-13",
                "win-max",
                crate::world_report::FrameSetter::Accepted,
                Some(true),
                Some(false),
            )],
        ),
    );
    assert_eq!(retained_clears(&engine).len(), 1, "op-14 survives");
    assert!(
        engine.world.settlement.retained_floats.is_empty(),
        "superseded op-13 proof authorizes nothing, got {:?}",
        engine.world.settlement.retained_floats
    );
    assert_eq!(
        desire(&reply, "win-max").frame_operation,
        None,
        "no continuation from a superseded op"
    );
}

#[test]
fn clear_same_report_proof_and_new_intent_supersedes_before_continuation() {
    // Ordering boundary: a single report carrying old accepted proof
    // (unmaximized + Accepted for op-13) AND a fresh same-window intent
    // must supersede the old binding BEFORE old continuation. No
    // unwanted old move; the new intent binds/proceeds on its own.
    // Covers WorldCommand intents; CoreCommand covered below.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let maximized = || WindowFact {
        maximized: Some(true),
        ..fact("win-max", "out-a", 0)
    };
    let cleared = || WindowFact {
        maximized: Some(false),
        ..fact("win-max", "out-a", 0)
    };
    accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![screen("out-a", 0), screen("out-b", 800)],
            vec![maximized(), fact("win-b", "out-b", 900)],
            None,
            None,
        ),
    );
    accepted(
        &mut engine,
        &report_full(
            2,
            2,
            vec![screen("out-a", 0), screen("out-b", 800)],
            vec![maximized(), fact("win-b", "out-b", 900)],
            Vec::new(),
            "win-max",
            Some(13),
            Some(WorldCommand::MoveDirectional {
                window: crate::directional::WindowSubject::Window(WindowId("win-max".to_owned())),
                direction: crate::directional::Direction::Right,
                same_axis: crate::directional::SameAxisMove::default(),
            }),
        ),
    );
    assert_eq!(retained_clears(&engine).len(), 1);
    // Same report: old proof + fresh same-window move right (op-14).
    // Facts unmaximized, so the fresh intent needs no clear and runs
    // tiled; the old op-13 must never resume.
    let mut both = report_full(
        3,
        3,
        vec![screen("out-a", 0), screen("out-b", 800)],
        vec![cleared(), fact("win-b", "out-b", 900)],
        Vec::new(),
        "win-max",
        Some(14),
        Some(WorldCommand::MoveDirectional {
            window: crate::directional::WindowSubject::Window(WindowId("win-max".to_owned())),
            direction: crate::directional::Direction::Right,
            same_axis: crate::directional::SameAxisMove::default(),
        }),
    );
    both.state_attempts = vec![clear_attempt(
        "op-13",
        "win-max",
        crate::world_report::FrameSetter::Accepted,
        Some(true),
        Some(false),
    )];
    let reply = accepted(&mut engine, &both);
    assert!(
        reply.operation_settled.iter().any(|event| {
            event.operation_id == "op-13"
                && event.window.0 == "win-max"
                && event.outcome == crate::world_report::OperationOutcome::ClearSuperseded
        }),
        "old binding superseded with original op/window/reason, got {:?}",
        reply.operation_settled
    );
    assert!(
        !reply.operation_settled.iter().any(|event| {
            event.operation_id == "op-13"
                && matches!(
                    event.outcome,
                    crate::world_report::OperationOutcome::ClearContinuedTiled
                        | crate::world_report::OperationOutcome::ClearContinuedFloat
                )
        }),
        "superseded op-13 never continues, got {:?}",
        reply.operation_settled
    );
    assert!(
        !reply.transfers.iter().any(|t| t.operation_id == "op-13"),
        "no unwanted old move, got {:?}",
        reply.transfers
    );
    assert!(
        retained_clears(&engine).is_empty(),
        "fresh unmaximized intent binds no clear, old superseded"
    );
}

#[test]
fn clear_same_report_core_command_supersedes_before_continuation() {
    // Same ordering boundary through the CoreCommand route
    // (`WorldCommand::Operation`): an old proof plus a fresh
    // same-window CoreCommand move supersedes before continuation.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let maximized = || WindowFact {
        maximized: Some(true),
        ..fact("win-max", "out-a", 0)
    };
    let cleared = || WindowFact {
        maximized: Some(false),
        ..fact("win-max", "out-a", 0)
    };
    accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![screen("out-a", 0), screen("out-b", 800)],
            vec![maximized(), fact("win-b", "out-b", 900)],
            None,
            None,
        ),
    );
    accepted(
        &mut engine,
        &report_full(
            2,
            2,
            vec![screen("out-a", 0), screen("out-b", 800)],
            vec![maximized(), fact("win-b", "out-b", 900)],
            Vec::new(),
            "win-max",
            Some(13),
            Some(WorldCommand::MoveDirectional {
                window: crate::directional::WindowSubject::Window(WindowId("win-max".to_owned())),
                direction: crate::directional::Direction::Right,
                same_axis: crate::directional::SameAxisMove::default(),
            }),
        ),
    );
    let mut both = report_full(
        3,
        3,
        vec![screen("out-a", 0), screen("out-b", 800)],
        vec![cleared(), fact("win-b", "out-b", 900)],
        Vec::new(),
        "win-max",
        Some(14),
        Some(WorldCommand::MoveDirectional {
            window: crate::directional::WindowSubject::Window(crate::directional::WindowId(
                "win-max".to_owned(),
            )),
            direction: crate::directional::Direction::Right,
            same_axis: crate::directional::SameAxisMove::default(),
        }),
    );
    both.state_attempts = vec![clear_attempt(
        "op-13",
        "win-max",
        crate::world_report::FrameSetter::Accepted,
        Some(true),
        Some(false),
    )];
    let reply = accepted(&mut engine, &both);
    assert!(
        reply.operation_settled.iter().any(|event| {
            event.operation_id == "op-13"
                && event.outcome == crate::world_report::OperationOutcome::ClearSuperseded
        }),
        "CoreCommand supersedes too, got {:?}",
        reply.operation_settled
    );
    assert!(
        !reply.transfers.iter().any(|t| t.operation_id == "op-13"),
        "no unwanted old move, got {:?}",
        reply.transfers
    );
}

#[test]
fn clear_consumed_replay_does_not_supersede() {
    // A consumed/replayed command (seq at or below the high-watermark)
    // must NOT supersede: the old proof still continues under op-13.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let maximized = || WindowFact {
        maximized: Some(true),
        ..fact("win-max", "out-a", 0)
    };
    let cleared = || WindowFact {
        maximized: Some(false),
        ..fact("win-max", "out-a", 0)
    };
    accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![screen("out-a", 0), screen("out-b", 800)],
            vec![maximized(), fact("win-b", "out-b", 900)],
            None,
            None,
        ),
    );
    accepted(
        &mut engine,
        &report_full(
            2,
            2,
            vec![screen("out-a", 0), screen("out-b", 800)],
            vec![maximized(), fact("win-b", "out-b", 900)],
            Vec::new(),
            "win-max",
            Some(13),
            Some(WorldCommand::MoveDirectional {
                window: crate::directional::WindowSubject::Window(WindowId("win-max".to_owned())),
                direction: crate::directional::Direction::Right,
                same_axis: crate::directional::SameAxisMove::default(),
            }),
        ),
    );
    // Replay op-13 (consumed) with old proof: must still continue.
    let mut replay = report_full(
        3,
        3,
        vec![screen("out-a", 0), screen("out-b", 800)],
        vec![cleared(), fact("win-b", "out-b", 900)],
        Vec::new(),
        "win-max",
        Some(13),
        Some(WorldCommand::MoveDirectional {
            window: crate::directional::WindowSubject::Window(WindowId("win-max".to_owned())),
            direction: crate::directional::Direction::Right,
            same_axis: crate::directional::SameAxisMove::default(),
        }),
    );
    replay.state_attempts = vec![clear_attempt(
        "op-13",
        "win-max",
        crate::world_report::FrameSetter::Accepted,
        Some(true),
        Some(false),
    )];
    let outcome = engine.handle_report(&replay, &[]).0;
    match outcome {
        WorldOutcome::CommandConsumed(reply) => {
            assert!(
                reply.transfers.iter().any(|t| t.operation_id == "op-13"),
                "consumed replay still continues old op-13, got {:?}",
                reply.transfers
            );
            assert!(
                !reply.operation_settled.iter().any(|event| {
                    event.operation_id == "op-13"
                        && event.outcome == crate::world_report::OperationOutcome::ClearSuperseded
                }),
                "consumed replay never supersedes, got {:?}",
                reply.operation_settled
            );
        }
        other => panic!("expected command-consumed, got {other:?}"),
    }
}

#[test]
fn clear_send_supersedes_without_consuming() {
    // Settlement is the sole supersession choke point for every
    // window-carrying command: an accepted same-window send supersedes
    // the pending clear binding before any continuation. A structurally
    // rejected report changes nothing transactionally (settlement is
    // discarded with the staged candidate), so only fresh accepted
    // reports supersede; consumed replays never do (see
    // `clear_consumed_replay_does_not_supersede`).
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let maximized = || WindowFact {
        maximized: Some(true),
        transient: Some(true),
        ..fact("win-max", "out-a", 0)
    };
    accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![screen("out-a", 0), screen("out-b", 800)],
            vec![maximized(), fact("win-target", "out-b", 900)],
            None,
            None,
        ),
    );
    accepted(
        &mut engine,
        &report_full(
            2,
            2,
            vec![screen("out-a", 0), screen("out-b", 800)],
            vec![maximized(), fact("win-target", "out-b", 900)],
            Vec::new(),
            "win-max",
            Some(13),
            Some(WorldCommand::MoveDirectional {
                window: crate::directional::WindowSubject::Window(WindowId("win-max".to_owned())),
                direction: crate::directional::Direction::Right,
                same_axis: crate::directional::SameAxisMove::default(),
            }),
        ),
    );
    assert_eq!(retained_clears(&engine).len(), 1);
    let reply = accepted(
        &mut engine,
        &report_full(
            3,
            3,
            vec![screen("out-a", 0), screen("out-b", 800)],
            vec![maximized(), fact("win-target", "out-b", 900)],
            Vec::new(),
            "win-max",
            Some(14),
            Some(WorldCommand::SendDirectional {
                window: crate::directional::WindowSubject::Window(WindowId("win-max".to_owned())),
                direction: crate::directional::Direction::Right,
                follow: false,
            }),
        ),
    );
    assert!(
        retained_clears(&engine).is_empty(),
        "same-window send supersedes the binding"
    );
    assert!(
        engine.world.settlement.retained_floats.is_empty(),
        "supersession authorizes no clear continuation"
    );
    assert!(
        reply
            .transfers
            .iter()
            .any(|transfer| transfer.operation_id == "op-14"),
        "the send itself retains under its own op, got {:?}",
        reply.transfers
    );
}

#[test]
fn clear_same_report_refused_intent_still_supersedes() {
    // Supersession precedes continuation for ANY fresh intent on a
    // structurally accepted report, even when the new command itself
    // refuses: one old Superseded event, no old continuation, and the
    // new refusal stays truthful. An unwanted old move is worse than a
    // refused new intent.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let maximized = || WindowFact {
        maximized: Some(true),
        transient: Some(true),
        ..fact("win-max", "out-a", 100)
    };
    accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![maximized(), float_fact("win-target", "out-a", 300, 100)],
            None,
            None,
        ),
    );
    accepted(
        &mut engine,
        &report_full(
            2,
            2,
            vec![screen("out-a", 0)],
            vec![maximized(), float_fact("win-target", "out-a", 300, 100)],
            Vec::new(),
            "win-max",
            Some(13),
            Some(WorldCommand::MoveDirectional {
                window: crate::directional::WindowSubject::Window(WindowId("win-max".to_owned())),
                direction: crate::directional::Direction::Right,
                same_axis: crate::directional::SameAxisMove::default(),
            }),
        ),
    );
    assert_eq!(retained_clears(&engine).len(), 1);
    // Same report: old accepted proof plus a fresh same-window move on
    // a now-fullscreen subject. The new command refuses
    // (`move-refused-fullscreen`), yet the old binding still
    // supersedes first and never continues.
    let fullscreened = || WindowFact {
        fullscreen: Some(true),
        maximized: Some(false),
        ..maximized()
    };
    let mut both = report_full(
        3,
        3,
        vec![screen("out-a", 0)],
        vec![fullscreened(), float_fact("win-target", "out-a", 300, 100)],
        Vec::new(),
        "win-max",
        Some(14),
        Some(WorldCommand::MoveDirectional {
            window: crate::directional::WindowSubject::Window(WindowId("win-max".to_owned())),
            direction: crate::directional::Direction::Right,
            same_axis: crate::directional::SameAxisMove::default(),
        }),
    );
    both.state_attempts = vec![clear_attempt(
        "op-13",
        "win-max",
        crate::world_report::FrameSetter::Accepted,
        Some(true),
        Some(false),
    )];
    let (reply, settlements) = accepted_with_settlements(&mut engine, &both);
    assert_eq!(settlements.len(), 1);
    assert_eq!(
        outcome_str(&settlements[0].disposition),
        Some("move-refused-fullscreen"),
        "new refusal stays truthful"
    );
    assert_eq!(
        reply.operation_settled.len(),
        1,
        "exactly one old event, got {:?}",
        reply.operation_settled
    );
    assert!(
        reply.operation_settled.iter().any(|event| {
            event.operation_id == "op-13"
                && event.window.0 == "win-max"
                && event.outcome == crate::world_report::OperationOutcome::ClearSuperseded
        }),
        "old binding superseded with original op/window/reason, got {:?}",
        reply.operation_settled
    );
    assert!(
        !reply.transfers.iter().any(|t| t.operation_id == "op-13"),
        "no unwanted old move, got {:?}",
        reply.transfers
    );
    assert!(
        engine.world.settlement.retained_floats.is_empty(),
        "refused continuation authorizes nothing"
    );
    assert!(
        retained_clears(&engine).is_empty(),
        "refused fresh intent binds no clear and old is gone"
    );
}

#[test]
fn clear_held_and_unreadable_withhold_without_weakening() {
    // Held scopes (gap inventory, gesture barrier) and unreadable
    // facts withhold the desire and hold the binding with identities
    // preserved; authority never weakens and nothing re-actuates.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let maximized = || WindowFact {
        maximized: Some(true),
        transient: Some(true),
        ..fact("win-max", "out-a", 100)
    };
    accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![maximized(), float_fact("win-target", "out-a", 300, 100)],
            None,
            None,
        ),
    );
    let reply = accepted(
        &mut engine,
        &report_full(
            2,
            2,
            vec![screen("out-a", 0)],
            vec![maximized(), float_fact("win-target", "out-a", 300, 100)],
            Vec::new(),
            "win-max",
            Some(13),
            Some(WorldCommand::MoveDirectional {
                window: crate::directional::WindowSubject::Window(WindowId("win-max".to_owned())),
                direction: crate::directional::Direction::Right,
                same_axis: crate::directional::SameAxisMove::default(),
            }),
        ),
    );
    assert_eq!(
        clear_op(desire(&reply, "win-max")).as_deref(),
        Some("op-13")
    );
    // Gap inventory holds with the desire withheld.
    let mut gapped = report_clears(
        3,
        3,
        vec![screen("out-a", 0)],
        vec![maximized(), float_fact("win-target", "out-a", 300, 100)],
        "win-max",
        vec![clear_attempt(
            "op-13",
            "win-max",
            crate::world_report::FrameSetter::Accepted,
            Some(true),
            Some(false),
        )],
    );
    gapped.inventory_complete = false;
    let reply = accepted(&mut engine, &gapped);
    assert_eq!(
        retained_clears(&engine).len(),
        1,
        "gap holds with identities preserved"
    );
    assert_eq!(
        clear_op(desire(&reply, "win-max")),
        None,
        "gap withholds the desire"
    );
    // Gesture barrier holds the same way.
    let mut gestured = report_clears(
        4,
        4,
        vec![screen("out-a", 0)],
        vec![maximized(), float_fact("win-target", "out-a", 300, 100)],
        "win-max",
        Vec::new(),
    );
    gestured.gesture_barrier = true;
    let reply = accepted(&mut engine, &gestured);
    assert_eq!(retained_clears(&engine).len(), 1);
    assert_eq!(
        clear_op(desire(&reply, "win-max")),
        None,
        "gesture withholds the desire"
    );
}

#[test]
fn clear_held_domain_defers_continuation_until_authority_returns() {
    // Held-domain defers both float and tiled continuation until
    // authority returns (never silently drops). An incomplete home
    // screen holds the proven clear; a later complete observation
    // resumes on the staged proof with no second attempt.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let maximized = || WindowFact {
        maximized: Some(true),
        transient: Some(true),
        ..fact("win-max", "out-a", 100)
    };
    let cleared = || WindowFact {
        maximized: Some(false),
        ..maximized()
    };
    accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![maximized(), float_fact("win-target", "out-a", 300, 100)],
            None,
            None,
        ),
    );
    accepted(
        &mut engine,
        &report_full(
            2,
            2,
            vec![screen("out-a", 0)],
            vec![maximized(), float_fact("win-target", "out-a", 300, 100)],
            Vec::new(),
            "win-max",
            Some(13),
            Some(WorldCommand::MoveDirectional {
                window: crate::directional::WindowSubject::Window(WindowId("win-max".to_owned())),
                direction: crate::directional::Direction::Right,
                same_axis: crate::directional::SameAxisMove::default(),
            }),
        ),
    );
    // Incomplete home screen with unmaximized + accepted proof: holds,
    // never continues, never retires.
    let mut held_screen = screen("out-a", 0);
    held_screen.complete = false;
    let reply = accepted(
        &mut engine,
        &report_clears(
            3,
            3,
            vec![held_screen],
            vec![cleared(), float_fact("win-target", "out-a", 300, 100)],
            "win-max",
            vec![clear_attempt(
                "op-13",
                "win-max",
                crate::world_report::FrameSetter::Accepted,
                Some(true),
                Some(false),
            )],
        ),
    );
    assert_eq!(
        retained_clears(&engine).len(),
        1,
        "held defers, never drops"
    );
    assert!(
        engine.world.settlement.retained_floats.is_empty(),
        "no continuation while held"
    );
    assert!(
        reply.operation_settled.is_empty(),
        "hold emits no terminal, got {:?}",
        reply.operation_settled
    );
    // Authority returns: the staged proof resumes with no second
    // attempt (production once-only lane cannot restage it).
    let reply = accepted(
        &mut engine,
        &report_clears(
            4,
            4,
            vec![screen("out-a", 0)],
            vec![cleared(), float_fact("win-target", "out-a", 300, 100)],
            "win-max",
            Vec::new(),
        ),
    );
    assert!(retained_clears(&engine).is_empty());
    assert_eq!(engine.world.settlement.retained_floats.len(), 1);
    assert!(
        reply.operation_settled.iter().any(|event| {
            event.operation_id == "op-13"
                && event.outcome == crate::world_report::OperationOutcome::ClearContinuedFloat
        }),
        "deferred continuation resumes, got {:?}",
        reply.operation_settled
    );
}

#[test]
fn clear_continuation_refusal_observable_with_original_op() {
    // Post-clear continuation refusal must be observable with the
    // original op id/window/reason, not silently disappearing. A proven
    // clear (unmaximized + Accepted) whose half violates declared
    // constraints retires with `continuation-refused` and authorizes
    // nothing.
    use crate::world_report::FrameSetter;
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let mut maximized = WindowFact {
        maximized: Some(true),
        transient: Some(true),
        ..fact("win-max", "out-a", 100)
    };
    // Declared minimum wider than any half: the half can never satisfy it.
    maximized.hints.as_mut().expect("hints").min_w = Some(10_000);
    let mut cleared = maximized.clone();
    cleared.maximized = Some(false);
    accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![
                maximized.clone(),
                float_fact("win-target", "out-a", 300, 100),
            ],
            None,
            None,
        ),
    );
    accepted(
        &mut engine,
        &report_full(
            2,
            2,
            vec![screen("out-a", 0)],
            vec![
                maximized.clone(),
                float_fact("win-target", "out-a", 300, 100),
            ],
            Vec::new(),
            "win-max",
            Some(13),
            Some(WorldCommand::MoveDirectional {
                window: crate::directional::WindowSubject::Window(WindowId("win-max".to_owned())),
                direction: crate::directional::Direction::Right,
                same_axis: crate::directional::SameAxisMove::default(),
            }),
        ),
    );
    let reply = accepted(
        &mut engine,
        &report_clears(
            3,
            3,
            vec![screen("out-a", 0)],
            vec![cleared, float_fact("win-target", "out-a", 300, 100)],
            "win-max",
            vec![clear_attempt(
                "op-13",
                "win-max",
                FrameSetter::Accepted,
                Some(true),
                Some(false),
            )],
        ),
    );
    assert!(retained_clears(&engine).is_empty(), "refusal retires");
    assert!(
        engine.world.settlement.retained_floats.is_empty(),
        "refused continuation authorizes nothing"
    );
    assert_eq!(
        desire(&reply, "win-max").frame_operation,
        None,
        "no half authorized"
    );
    assert!(
        reply.operation_settled.iter().any(|event| {
            event.operation_id == "op-13"
                && event.window.0 == "win-max"
                && event.outcome == crate::world_report::OperationOutcome::ClearContinuationRefused
                && event.cause.as_deref() == Some("constraints")
        }),
        "continuation refusal observable, got {:?}",
        reply.operation_settled
    );
}

#[test]
fn maximized_clear_continuation_binds_lifetime_domain_view_focus() {
    // Binding shape: the fresh maximized move binds window, direction,
    // home domain, displayed view, observed focus, and the original
    // observation sequence under the originating op. Focus fences
    // without binding a clear.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let maximized = || WindowFact {
        maximized: Some(true),
        transient: Some(true),
        ..fact("win-max", "out-a", 100)
    };
    accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![maximized(), float_fact("win-target", "out-a", 300, 100)],
            None,
            None,
        ),
    );
    let focus = || WorldCommand::FocusDirectional {
        window: crate::world_report::FocusDirectionalSubject::Window(WindowId(
            "win-max".to_owned(),
        )),
        direction: crate::directional::Direction::Right,
    };
    let (_reply, settlements) = accepted_with_settlements(
        &mut engine,
        &report(
            2,
            2,
            vec![screen("out-a", 0)],
            vec![maximized(), float_fact("win-target", "out-a", 300, 100)],
            Some(12),
            Some(focus()),
        ),
    );
    assert_eq!(settlements.len(), 1);
    assert_eq!(
        outcome_str(&settlements[0].disposition),
        Some("focus-float-retained")
    );
    assert!(
        retained_clears(&engine).is_empty(),
        "focus fences without binding a clear"
    );
    let (_reply, settlements) = accepted_with_settlements(
        &mut engine,
        &report_full(
            3,
            3,
            vec![screen("out-a", 0)],
            vec![maximized(), float_fact("win-target", "out-a", 300, 100)],
            Vec::new(),
            "win-max",
            Some(13),
            Some(WorldCommand::MoveDirectional {
                window: crate::directional::WindowSubject::Window(WindowId("win-max".to_owned())),
                direction: crate::directional::Direction::Right,
                same_axis: crate::directional::SameAxisMove::default(),
            }),
        ),
    );
    assert_eq!(settlements.len(), 1);
    assert_eq!(
        outcome_str(&settlements[0].disposition),
        Some("move-maximize-clear")
    );
    assert_eq!(retained_clears(&engine).len(), 1);
    let retained = retained_clears(&engine)[0];
    assert!(engine.world.settlement.retained_states.contains_key(&(
        WindowId("win-max".to_owned()),
        crate::world_report::StateProperty::Maximized
    )));
    assert_eq!(retained.direction, "right");
    assert_eq!(retained.operation_id, "op-13");
    // Unknown windows refuse stale with the preserved cause instead of
    // a bare rejection: focus and move share one vocabulary.
    let unknown = [
        (
            WorldCommand::FocusDirectional {
                window: crate::world_report::FocusDirectionalSubject::Window(WindowId(
                    "win-gone".to_owned(),
                )),
                direction: crate::directional::Direction::Right,
            },
            "focus-float-refused-stale",
        ),
        (
            WorldCommand::MoveDirectional {
                window: crate::directional::WindowSubject::Window(WindowId("win-gone".to_owned())),
                direction: crate::directional::Direction::Right,
                same_axis: crate::directional::SameAxisMove::default(),
            },
            "move-float-refused-stale",
        ),
    ];
    for (index, (command, outcome)) in unknown.into_iter().enumerate() {
        let seq = 20 + index as u64;
        let (reply, settlements) = accepted_with_settlements(
            &mut engine,
            &report(
                seq,
                seq,
                vec![screen("out-a", 0)],
                vec![
                    WindowFact {
                        maximized: Some(false),
                        ..maximized()
                    },
                    float_fact("win-target", "out-a", 300, 100),
                ],
                Some(40 + seq),
                Some(command),
            ),
        );
        assert!(reply.focus_request.is_none());
        assert_eq!(settlements.len(), 1);
        assert_eq!(outcome_str(&settlements[0].disposition), Some(outcome));
        assert_eq!(
            match &settlements[0].disposition {
                CommandDisposition::Executed(Some(CommandResult::Directional {
                    cause, ..
                })) => {
                    cause.clone()
                }
                _ => None,
            },
            Some("unknown-window".to_owned())
        );
    }
}

#[test]
fn sticky_maximize_publishes_clear_before_attempt() {
    // Sticky publication-first: a maximized sticky binds NeedClear and
    // publishes the one-shot token under the original op before any
    // attempt, through the same retained lane as floats.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let maximized_sticky = || WindowFact {
        sticky: Some(true),
        maximized: Some(true),
        transient: Some(true),
        ..fact("win-sticky", "out-a", 100)
    };
    accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![
                maximized_sticky(),
                float_fact("win-target", "out-a", 300, 100),
            ],
            None,
            None,
        ),
    );
    let (reply, settlements) = accepted_with_settlements(
        &mut engine,
        &report_full(
            2,
            2,
            vec![screen("out-a", 0)],
            vec![
                maximized_sticky(),
                float_fact("win-target", "out-a", 300, 100),
            ],
            Vec::new(),
            "win-sticky",
            Some(13),
            Some(WorldCommand::MoveDirectional {
                window: crate::directional::WindowSubject::Window(WindowId(
                    "win-sticky".to_owned(),
                )),
                direction: crate::directional::Direction::Right,
                same_axis: crate::directional::SameAxisMove::default(),
            }),
        ),
    );
    assert_eq!(settlements.len(), 1);
    assert_eq!(
        outcome_str(&settlements[0].disposition),
        Some("move-maximize-clear")
    );
    assert_eq!(
        clear_op(desire(&reply, "win-sticky")).as_deref(),
        Some("op-13"),
        "sticky rows publish the retained pending-none clear token"
    );
}

#[test]
fn float_settled_outcomes_retain_and_replay_cached() {
    // Float verdicts ride the retained `operation_settled`
    // carrier: native observation at the retained target confirms with
    // a `float-frame-proven` event (never setter success alone); the
    // next unrelated report retains the outcome; a duplicate delivery
    // repeats the cached reply.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![
                float_fact("win-subject", "out-a", 100, 100),
                float_fact("win-target", "out-a", 300, 100),
            ],
            None,
            None,
        ),
    );
    let (reply, settlements) = accepted_with_settlements(
        &mut engine,
        &report(
            2,
            2,
            vec![screen("out-a", 0)],
            vec![
                float_fact("win-subject", "out-a", 100, 100),
                float_fact("win-target", "out-a", 300, 100),
            ],
            Some(11),
            Some(WorldCommand::MoveDirectional {
                window: crate::directional::WindowSubject::Window(WindowId(
                    "win-subject".to_owned(),
                )),
                direction: crate::directional::Direction::Right,
                same_axis: crate::directional::SameAxisMove::default(),
            }),
        ),
    );
    assert_eq!(settlements.len(), 1);
    assert_eq!(
        outcome_str(&settlements[0].disposition),
        Some("move-float-applied")
    );
    assert!(reply.operation_settled.is_empty(), "bind emits nothing");
    // Native observation arrives at the retained half with no frame
    // attempts at all: observation alone proves the frame.
    let half = rect(404, 8, 388, 544);
    let arrived = || WindowFact {
        rect: Some(half),
        ..float_fact("win-subject", "out-a", 100, 100)
    };
    let confirming = report(
        3,
        3,
        vec![screen("out-a", 0)],
        vec![arrived(), float_fact("win-target", "out-a", 300, 100)],
        None,
        None,
    );
    let reply = accepted(&mut engine, &confirming);
    assert!(
        engine.world.settlement.retained_floats.is_empty(),
        "arrival confirms the float"
    );
    assert!(
        reply.operation_settled.iter().any(|event| {
            event.window.0 == "win-subject"
                && event.outcome == crate::world_report::OperationOutcome::FloatFrameProven
        }),
        "frame-proven event carries op/window/outcome, got {:?}",
        reply.operation_settled
    );
    // Replay of the identical report repeats the cached reply with its
    // events instead of settling twice.
    match engine.handle_report(&confirming, &[]).0 {
        WorldOutcome::Duplicate(cached) => {
            assert_eq!(cached.operation_settled, reply.operation_settled);
        }
        other => panic!("expected duplicate, got {other:?}"),
    }
    // The next unrelated observation retains the completed operation
    // outcome while the subject window remains present.
    let next_reply = accepted(
        &mut engine,
        &report(
            4,
            4,
            vec![screen("out-a", 0)],
            vec![arrived(), float_fact("win-target", "out-a", 300, 100)],
            None,
            None,
        ),
    );
    assert_eq!(
        next_reply.operation_settled, reply.operation_settled,
        "retained operation outcome stays visible across subsequent reports, got {:?}",
        next_reply.operation_settled
    );
}

#[test]
fn desire_cmdseq_explicit_clear_retained_across_observation_only_replies() {
    // Typed correlation: the published explicit clear token carries the
    // originating command sequence, retained across observation-only
    // replies. Never a parsed id, never the latest report sequence:
    // no published token means no sequence.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let maximized = || WindowFact {
        maximized: Some(true),
        ..fact("win-max", "out-a", 0)
    };
    accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![screen("out-a", 0), screen("out-b", 800)],
            vec![maximized(), fact("win-b", "out-b", 900)],
            None,
            None,
        ),
    );
    let reply = accepted(
        &mut engine,
        &report_full(
            2,
            2,
            vec![screen("out-a", 0), screen("out-b", 800)],
            vec![maximized(), fact("win-b", "out-b", 900)],
            Vec::new(),
            "win-max",
            Some(13),
            Some(WorldCommand::MoveDirectional {
                window: crate::directional::WindowSubject::Window(WindowId("win-max".to_owned())),
                direction: crate::directional::Direction::Right,
                same_axis: crate::directional::SameAxisMove::default(),
            }),
        ),
    );
    let row = desire(&reply, "win-max");
    let target = row
        .state
        .iter()
        .find(|t| {
            t.property == crate::world_report::StateProperty::Maximized
                && !t.value
                && t.automatic_clear
                && t.authority == ScopeAuthority::Controlled
        })
        .expect("controlled automatic maximized=false target");
    assert_eq!(
        target.command_seq,
        Some(13),
        "explicit token carries origin"
    );
    assert_eq!(row.command_seq, None, "frame command_seq stays empty");
    // No new visibility or non-clear state authority on any branch.
    for row in &reply.windows {
        assert_eq!(
            row.visibility, None,
            "no visibility target: {}",
            row.lifetime.0
        );
        assert_eq!(
            row.visibility_authority,
            ScopeAuthority::Untouched,
            "no visibility authority: {}",
            row.lifetime.0
        );
        if row.lifetime.0 != "win-max" {
            assert!(row.state.is_empty(), "no state targets: {}", row.lifetime.0);
        }
    }
    // Observation-only reply: same facts, no command. The token and its
    // typed sequence persist; nothing re-mints from the report sequence.
    let reply = accepted(
        &mut engine,
        &report(
            3,
            3,
            vec![screen("out-a", 0), screen("out-b", 800)],
            vec![maximized(), fact("win-b", "out-b", 900)],
            None,
            None,
        ),
    );
    let row = desire(&reply, "win-max");
    let target = row
        .state
        .iter()
        .find(|t| {
            t.property == crate::world_report::StateProperty::Maximized
                && !t.value
                && t.automatic_clear
                && t.authority == ScopeAuthority::Controlled
        })
        .expect("controlled automatic maximized=false target");
    assert_eq!(
        target.command_seq,
        Some(13),
        "retained across observation-only"
    );
    assert_eq!(row.command_seq, None);
    assert_eq!(row.visibility, None);
    assert_eq!(row.visibility_authority, ScopeAuthority::Untouched);
}

#[test]
fn desire_cmdseq_cleared_with_withheld_or_spent_token() {
    // Withheld (gap, gesture) and spent (dispatched, proof pending)
    // tokens publish no sequence while the binding survives.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let maximized = || WindowFact {
        maximized: Some(true),
        transient: Some(true),
        ..fact("win-max", "out-a", 100)
    };
    accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![maximized(), float_fact("win-target", "out-a", 300, 100)],
            None,
            None,
        ),
    );
    let reply = accepted(
        &mut engine,
        &report_full(
            2,
            2,
            vec![screen("out-a", 0)],
            vec![maximized(), float_fact("win-target", "out-a", 300, 100)],
            Vec::new(),
            "win-max",
            Some(13),
            Some(WorldCommand::MoveDirectional {
                window: crate::directional::WindowSubject::Window(WindowId("win-max".to_owned())),
                direction: crate::directional::Direction::Right,
                same_axis: crate::directional::SameAxisMove::default(),
            }),
        ),
    );
    assert_eq!(
        desire(&reply, "win-max")
            .state
            .iter()
            .find(|t| t.automatic_clear && t.authority == ScopeAuthority::Controlled)
            .and_then(|t| t.command_seq),
        Some(13)
    );
    // Gapped inventory stages the dispatched attempt as pending before
    // any hold and withholds the spent desire with identities preserved.
    let mut gapped = report_clears(
        3,
        3,
        vec![screen("out-a", 0)],
        vec![maximized(), float_fact("win-target", "out-a", 300, 100)],
        "win-max",
        vec![clear_attempt_rev(
            reply.state_revision,
            "win-max",
            crate::world_report::FrameSetter::Accepted,
            Some(true),
            Some(false),
        )],
    );
    gapped.inventory_complete = false;
    let reply = accepted(&mut engine, &gapped);
    assert_eq!(retained_clears(&engine).len(), 1, "gap keeps the binding");
    let row = desire(&reply, "win-max");
    assert_eq!(clear_op(row), None);
    assert_eq!(row.command_seq, None, "withheld token carries no sequence");
    // Gesture barrier withholds the same way.
    let mut gestured = report_clears(
        4,
        4,
        vec![screen("out-a", 0)],
        vec![maximized(), float_fact("win-target", "out-a", 300, 100)],
        "win-max",
        Vec::new(),
    );
    gestured.gesture_barrier = true;
    let reply = accepted(&mut engine, &gestured);
    assert_eq!(retained_clears(&engine).len(), 1);
    let row = desire(&reply, "win-max");
    assert_eq!(clear_op(row), None);
    assert_eq!(row.command_seq, None, "withheld token carries no sequence");
    // Dispatched attempt, still maximized (no proof): the token is spent
    // while the binding holds ambiguous, so no sequence publishes.
    let reply = accepted(
        &mut engine,
        &report_clears(
            5,
            5,
            vec![screen("out-a", 0)],
            vec![maximized(), float_fact("win-target", "out-a", 300, 100)],
            "win-max",
            vec![clear_attempt(
                "op-13",
                "win-max",
                crate::world_report::FrameSetter::Accepted,
                Some(true),
                Some(true),
            )],
        ),
    );
    assert_eq!(
        retained_clears(&engine).len(),
        1,
        "unproven holds, never retires"
    );
    let row = desire(&reply, "win-max");
    assert_eq!(clear_op(row), None, "spent token never re-actuates");
    assert_eq!(row.command_seq, None, "spent token carries no sequence");
}

#[test]
fn desire_cmdseq_float_continuation_preserves_original_seq() {
    // Float-route continuation resumes under the ORIGINAL operation id
    // and its original command sequence: no second command, no re-mint.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let maximized = || WindowFact {
        maximized: Some(true),
        transient: Some(true),
        ..fact("win-max", "out-a", 100)
    };
    let cleared = || WindowFact {
        maximized: Some(false),
        ..maximized()
    };
    accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![maximized(), float_fact("win-target", "out-a", 300, 100)],
            None,
            None,
        ),
    );
    let reply = accepted(
        &mut engine,
        &report_full(
            2,
            2,
            vec![screen("out-a", 0)],
            vec![maximized(), float_fact("win-target", "out-a", 300, 100)],
            Vec::new(),
            "win-max",
            Some(13),
            Some(WorldCommand::MoveDirectional {
                window: crate::directional::WindowSubject::Window(WindowId("win-max".to_owned())),
                direction: crate::directional::Direction::Right,
                same_axis: crate::directional::SameAxisMove::default(),
            }),
        ),
    );
    assert_eq!(
        desire(&reply, "win-max")
            .state
            .iter()
            .find(|t| t.automatic_clear && t.authority == ScopeAuthority::Controlled)
            .and_then(|t| t.command_seq),
        Some(13)
    );
    // Commandless proof resumes the half-snap: the spent clear withdraws
    // while the continued float keeps the original sequence.
    let reply = accepted(
        &mut engine,
        &report_clears(
            3,
            3,
            vec![screen("out-a", 0)],
            vec![cleared(), float_fact("win-target", "out-a", 300, 100)],
            "win-max",
            vec![clear_attempt_rev(
                reply.state_revision,
                "win-max",
                crate::world_report::FrameSetter::Accepted,
                Some(true),
                Some(false),
            )],
        ),
    );
    let row = desire(&reply, "win-max");
    assert_eq!(row.frame_operation.as_deref(), Some("op-13"));
    assert_eq!(row.command_seq, Some(13), "continuation keeps original seq");
    assert_eq!(clear_op(row), None, "spent clear never re-actuates");
    assert!(
        row.floating,
        "continued float still publishes floating: {row:?}"
    );
    assert_eq!(
        row.float_origin, None,
        "ordinary float carries no origin: {row:?}"
    );
    assert_eq!(row.visibility, None);
    assert_eq!(row.visibility_authority, ScopeAuthority::Untouched);
    assert!(row.state.is_empty());
    // Frame arrival confirms the float: both tokens withdraw, no sequence.
    let arrived = || WindowFact {
        rect: Some(rect(404, 8, 388, 544)),
        maximized: Some(false),
        ..maximized()
    };
    let reply = accepted(
        &mut engine,
        &report_clears(
            4,
            4,
            vec![screen("out-a", 0)],
            vec![arrived(), float_fact("win-target", "out-a", 300, 100)],
            "win-max",
            Vec::new(),
        ),
    );
    let row = desire(&reply, "win-max");
    assert_eq!(row.frame_operation, None);
    assert_eq!(clear_op(row), None);
    assert_eq!(row.command_seq, None, "confirmed desire withdraws sequence");
    assert!(
        row.floating,
        "confirmed float still publishes floating: {row:?}"
    );
    assert_eq!(
        row.float_origin, None,
        "ordinary float carries no origin: {row:?}"
    );
    assert_eq!(row.visibility, None);
    assert_eq!(row.visibility_authority, ScopeAuthority::Untouched);
    assert!(row.state.is_empty());
}

#[test]
fn desire_cmdseq_explicit_float_retained_then_withdrawn() {
    // Explicit float placement publishes its command sequence until the
    // placement settles; ordinary floats and withdrawals carry none.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let tiled = || vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 100)];
    accepted(
        &mut engine,
        &report(1, 1, vec![screen("out-a", 0)], tiled(), None, None),
    );
    let target = rect(10, 10, 200, 150);
    let reply = accepted(
        &mut engine,
        &report_full(
            2,
            2,
            vec![screen("out-a", 0)],
            tiled(),
            Vec::new(),
            "",
            Some(9),
            Some(WorldCommand::Operation(
                crate::boundary::CoreCommand::ToggleFloat {
                    window: crate::directional::WindowSubject::Window(
                        crate::directional::WindowId("win-a".to_owned()),
                    ),
                    float_rect: Some(target),
                },
            )),
        ),
    );
    let row = desire(&reply, "win-a");
    assert!(row.floating, "placement floats: {row:?}");
    assert_eq!(row.frame_operation.as_deref(), Some("op-9"));
    assert_eq!(row.command_seq, Some(9), "explicit token carries origin");
    assert_eq!(row.visibility, None);
    assert_eq!(row.visibility_authority, ScopeAuthority::Untouched);
    assert!(row.state.is_empty());
    // Observation-only reply retains the token and its sequence.
    let reply = accepted(
        &mut engine,
        &report(3, 3, vec![screen("out-a", 0)], tiled(), None, None),
    );
    let row = desire(&reply, "win-a");
    assert_eq!(row.frame_operation.as_deref(), Some("op-9"));
    assert_eq!(row.command_seq, Some(9), "retained across observation-only");
    // Unfloat withdraws the placement: no token, no sequence.
    let reply = accepted(
        &mut engine,
        &report_full(
            4,
            4,
            vec![screen("out-a", 0)],
            tiled(),
            Vec::new(),
            "",
            Some(10),
            Some(WorldCommand::Operation(
                crate::boundary::CoreCommand::ToggleFloat {
                    window: crate::directional::WindowSubject::Window(
                        crate::directional::WindowId("win-a".to_owned()),
                    ),
                    float_rect: None,
                },
            )),
        ),
    );
    let row = desire(&reply, "win-a");
    assert_eq!(row.frame_operation, None, "withdrawn: {row:?}");
    assert_eq!(row.command_seq, None, "withdrawn carries no sequence");
}

#[test]
fn desire_cmdseq_born_clear_is_commandless() {
    // Born commandless clears ride the token lane with no command
    // correlation: the binding id comes from the core born serial.
    let mut engine = WorldEngine::new_test_bound_with_capabilities(
        "gen-1",
        "adapter-1",
        crate::connection::HostCapabilities {
            birth_clear: true,
            native_sticky: true,
            maximize: true,
            ..Default::default()
        },
    )
    .expect("generation");
    accepted(
        &mut engine,
        &report(1, 1, vec![screen("out-a", 0)], Vec::new(), None, None),
    );
    let reply = accepted(
        &mut engine,
        &report(
            2,
            2,
            vec![screen("out-a", 0)],
            vec![WindowFact {
                maximized: Some(true),
                ..fact("win-born", "out-a", 100)
            }],
            None,
            None,
        ),
    );
    let row = desire(&reply, "win-born");
    let op = clear_op(row).expect("born binds a clear target");
    assert_eq!(op, "op-born");
    assert_eq!(row.command_seq, None, "born clear carries no sequence");
    assert_eq!(row.visibility, None);
    assert_eq!(row.visibility_authority, ScopeAuthority::Untouched);
    assert_eq!(row.state.len(), 1);
    // Observation-only reply retains the token, still commandless.
    let reply = accepted(
        &mut engine,
        &report(
            3,
            3,
            vec![screen("out-a", 0)],
            vec![WindowFact {
                maximized: Some(true),
                ..fact("win-born", "out-a", 100)
            }],
            None,
            None,
        ),
    );
    let row = desire(&reply, "win-born");
    assert_eq!(clear_op(row).as_deref(), Some(op.as_str()));
    assert_eq!(row.command_seq, None, "retained born stays commandless");
}

#[test]
fn state_property_wire_tokens_are_closed() {
    // Closed typed vocabulary for the outbound state lane, consistent
    // with the existing as_str conventions.
    use crate::world_report::StateProperty;
    assert_eq!(StateProperty::Fullscreen.as_str(), "fullscreen");
    assert_eq!(StateProperty::Maximized.as_str(), "maximized");
    assert_eq!(StateProperty::Sticky.as_str(), "sticky");
    assert_eq!(StateProperty::Above.as_str(), "above");
}

#[test]
fn newer_clear_intent_supersedes_retained_float_placement() {
    // Normative newer-intent supersession: both tokens clear on newer
    // intent, so a NeedClear for a window with an outstanding float
    // placement drops the stale placement at mint. The reply publishes
    // only the clear token under the new sequence, never a stale
    // placement alongside it.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let tiled = || vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 100)];
    // R1: admit tiles.
    accepted(
        &mut engine,
        &report(1, 1, vec![screen("out-a", 0)], tiled(), None, None),
    );
    // R2: cmd9 floats win-a with an explicit placement.
    let target = rect(10, 10, 200, 150);
    let reply = accepted(
        &mut engine,
        &report_full(
            2,
            2,
            vec![screen("out-a", 0)],
            tiled(),
            Vec::new(),
            "",
            Some(9),
            Some(WorldCommand::Operation(
                crate::boundary::CoreCommand::ToggleFloat {
                    window: crate::directional::WindowSubject::Window(
                        crate::directional::WindowId("win-a".to_owned()),
                    ),
                    float_rect: Some(target),
                },
            )),
        ),
    );
    assert_eq!(
        desire(&reply, "win-a").frame_operation.as_deref(),
        Some("op-9")
    );
    assert_eq!(engine.world.settlement.retained_floats.len(), 1);
    // R3: observation-only maximized report; the placement is still
    // outstanding with its frame unchanged.
    let maximized_a = || WindowFact {
        maximized: Some(true),
        ..fact("win-a", "out-a", 0)
    };
    let reply = accepted(
        &mut engine,
        &report(
            3,
            3,
            vec![screen("out-a", 0)],
            vec![maximized_a(), fact("win-b", "out-a", 100)],
            None,
            None,
        ),
    );
    assert_eq!(
        desire(&reply, "win-a").frame_operation.as_deref(),
        Some("op-9"),
        "placement survives observation-only"
    );
    // R4: cmd13 directional move needs a clear; the newer intent
    // supersedes the stale placement.
    let (reply, settlements) = accepted_with_settlements(
        &mut engine,
        &report_full(
            4,
            4,
            vec![screen("out-a", 0)],
            vec![maximized_a(), fact("win-b", "out-a", 100)],
            Vec::new(),
            "win-a",
            Some(13),
            Some(WorldCommand::MoveDirectional {
                window: crate::directional::WindowSubject::Window(WindowId("win-a".to_owned())),
                direction: crate::directional::Direction::Right,
                same_axis: crate::directional::SameAxisMove::default(),
            }),
        ),
    );
    assert_eq!(settlements.len(), 1);
    assert_eq!(
        outcome_str(&settlements[0].disposition),
        Some("move-maximize-clear")
    );
    assert!(
        engine.world.settlement.retained_floats.is_empty(),
        "newer clear intent drops the stale placement"
    );
    assert_eq!(retained_clears(&engine).len(), 1);
    let row = desire(&reply, "win-a");
    assert_eq!(
        row.frame_operation, None,
        "no stale placement alongside the new clear: {row:?}"
    );
    let target = row
        .state
        .iter()
        .find(|t| {
            t.property == crate::world_report::StateProperty::Maximized
                && !t.value
                && t.automatic_clear
                && t.authority == ScopeAuthority::Controlled
        })
        .expect("only the new clear target publishes");
    assert_eq!(
        target.command_seq,
        Some(13),
        "state target carries the surviving token, got {row:?}"
    );
    assert_eq!(
        row.command_seq, None,
        "no frame command_seq alongside clear"
    );
}

#[test]
fn q1_operation_clear_and_float_predecessor_remains_through_successor_pending() {
    use crate::world_report::{OperationKind, OperationOutcome};

    // Part A: Clear-then-float sharing op-13, then successor clear P2 (op-14)
    // pending while P1 (op-13) remains readable in (win-max, clear).
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let maximized = || WindowFact {
        maximized: Some(true),
        transient: Some(true),
        ..fact("win-max", "out-a", 100)
    };
    let cleared = || WindowFact {
        maximized: Some(false),
        ..maximized()
    };
    accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![maximized(), float_fact("win-target", "out-a", 300, 100)],
            None,
            None,
        ),
    );
    accepted(
        &mut engine,
        &report_full(
            2,
            2,
            vec![screen("out-a", 0)],
            vec![maximized(), float_fact("win-target", "out-a", 300, 100)],
            Vec::new(),
            "win-max",
            Some(13),
            Some(WorldCommand::MoveDirectional {
                window: crate::directional::WindowSubject::Window(WindowId("win-max".to_owned())),
                direction: crate::directional::Direction::Right,
                same_axis: crate::directional::SameAxisMove::default(),
            }),
        ),
    );
    assert_eq!(retained_clears(&engine).len(), 1);
    assert_eq!(retained_clears(&engine)[0].operation_id, "op-13");

    // Settle clear -> ClearContinuedFloat under op-13, and float resumes under op-13.
    let continued = accepted(
        &mut engine,
        &report_clears(
            3,
            3,
            vec![screen("out-a", 0)],
            vec![cleared(), float_fact("win-target", "out-a", 300, 100)],
            "win-max",
            vec![clear_attempt(
                "op-13",
                "win-max",
                crate::world_report::FrameSetter::Accepted,
                Some(true),
                Some(false),
            )],
        ),
    );
    assert!(retained_clears(&engine).is_empty());
    assert_eq!(engine.world.settlement.retained_floats.len(), 1);
    assert_eq!(
        engine.world.settlement.retained_floats[0].operation_id,
        "op-13"
    );
    assert_eq!(
        continued.operation_settled.len(),
        1,
        "only clear phase settled so far: {:?}",
        continued.operation_settled
    );
    assert_eq!(continued.operation_settled[0].kind, OperationKind::Clear);
    assert_eq!(continued.operation_settled[0].operation_id, "op-13");
    assert_eq!(
        continued.operation_settled[0].outcome,
        OperationOutcome::ClearContinuedFloat
    );

    // Settle float under the same op-13: both phases remain keyed by (win, kind).
    let half = rect(404, 8, 388, 544);
    let arrived = || WindowFact {
        rect: Some(half),
        maximized: Some(false),
        ..maximized()
    };
    let float_done = accepted(
        &mut engine,
        &report_clears(
            4,
            4,
            vec![screen("out-a", 0)],
            vec![arrived(), float_fact("win-target", "out-a", 300, 100)],
            "win-max",
            Vec::new(),
        ),
    );
    assert!(engine.world.settlement.retained_floats.is_empty());
    assert_eq!(float_done.operation_settled.len(), 2);
    assert!(float_done.operation_settled.iter().any(|ev| {
        ev.window.0 == "win-max"
            && ev.kind == OperationKind::Clear
            && ev.operation_id == "op-13"
            && ev.outcome == OperationOutcome::ClearContinuedFloat
    }));
    assert!(float_done.operation_settled.iter().any(|ev| {
        ev.window.0 == "win-max"
            && ev.kind == OperationKind::Float
            && ev.operation_id == "op-13"
            && ev.outcome == OperationOutcome::FloatFrameProven
    }));

    // Admit successor clear P2 (op-14) without settling it; skip its issuing reply.
    let max_again = || WindowFact {
        maximized: Some(true),
        rect: Some(half),
        ..maximized()
    };
    let p2_admitted = accepted(
        &mut engine,
        &report_full(
            5,
            5,
            vec![screen("out-a", 0)],
            vec![max_again(), float_fact("win-target", "out-a", 300, 100)],
            Vec::new(),
            "win-max",
            Some(14),
            Some(WorldCommand::MoveDirectional {
                window: crate::directional::WindowSubject::Window(WindowId("win-max".to_owned())),
                direction: crate::directional::Direction::Left,
                same_axis: crate::directional::SameAxisMove::default(),
            }),
        ),
    );
    assert_eq!(retained_clears(&engine).len(), 1);
    assert_eq!(retained_clears(&engine)[0].operation_id, "op-14");
    assert_eq!(
        clear_op(desire(&p2_admitted, "win-max")).as_deref(),
        Some("op-14")
    );
    assert_eq!(
        p2_admitted.operation_settled, float_done.operation_settled,
        "Q1: admitting P2 keeps P1 terminal readable"
    );

    // Observation-only while P2 is pending: P1 (op-13) stays readable, P2 stays pending,
    // and no extra setter authority is fabricated.
    let while_pending = accepted(
        &mut engine,
        &report(
            6,
            6,
            vec![screen("out-a", 0)],
            vec![max_again(), float_fact("win-target", "out-a", 300, 100)],
            None,
            None,
        ),
    );
    assert_eq!(retained_clears(&engine).len(), 1);
    assert_eq!(retained_clears(&engine)[0].operation_id, "op-14");
    assert_eq!(
        while_pending.operation_settled, float_done.operation_settled,
        "Q1: predecessor clear outcome remains while P2 is pending"
    );
    assert_eq!(
        clear_op(desire(&while_pending, "win-max")).as_deref(),
        Some("op-14")
    );
    assert_eq!(desire(&while_pending, "win-max").frame_operation, None);

    // Rejected command while P2 is pending clears nothing.
    let (refused_cmd, refused_settlements) = accepted_with_settlements(
        &mut engine,
        &report_full(
            7,
            7,
            vec![screen("out-a", 0)],
            vec![max_again(), float_fact("win-target", "out-a", 300, 100)],
            Vec::new(),
            "win-max",
            Some(15),
            Some(WorldCommand::Operation(
                crate::boundary::CoreCommand::ToggleFloat {
                    window: crate::directional::WindowSubject::Window(
                        crate::directional::WindowId("win-ghost".to_owned()),
                    ),
                    float_rect: None,
                },
            )),
        ),
    );
    assert_eq!(refused_settlements.len(), 1);
    assert!(matches!(
        refused_settlements[0].disposition,
        CommandDisposition::Refused(_)
    ));
    assert_eq!(retained_clears(&engine).len(), 1);
    assert_eq!(refused_cmd.operation_settled, float_done.operation_settled);

    // Settle P2 via external clear -> replaces (win-max, clear) with op-14 while
    // leaving (win-max, float) op-13 untouched.
    let unmax_external = WindowFact {
        maximized: Some(false),
        ..max_again()
    };
    let p2_settled = accepted(
        &mut engine,
        &report_clears(
            8,
            8,
            vec![screen("out-a", 0)],
            vec![unmax_external, float_fact("win-target", "out-a", 300, 100)],
            "win-max",
            Vec::new(),
        ),
    );
    assert!(retained_clears(&engine).is_empty());
    assert!(p2_settled.operation_settled.iter().any(|ev| {
        ev.window.0 == "win-max"
            && ev.kind == OperationKind::Clear
            && ev.operation_id == "op-14"
            && ev.outcome == OperationOutcome::ClearAbandonedExternalClear
    }));
    assert!(p2_settled.operation_settled.iter().any(|ev| {
        ev.window.0 == "win-max"
            && ev.kind == OperationKind::Float
            && ev.operation_id == "op-13"
            && ev.outcome == OperationOutcome::FloatFrameProven
    }));

    // Part B: Q1 Float: complete P1 (op-21), admit P2 (op-22) without frame proof,
    // verify P1 remains readable while P2 stays pending, then replace at P2 terminal.
    let mut f_engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    accepted(
        &mut f_engine,
        &report(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![
                float_fact("win-subject", "out-a", 100, 100),
                float_fact("win-target", "out-a", 300, 100),
            ],
            None,
            None,
        ),
    );
    accepted(
        &mut f_engine,
        &report(
            2,
            2,
            vec![screen("out-a", 0)],
            vec![
                float_fact("win-subject", "out-a", 100, 100),
                float_fact("win-target", "out-a", 300, 100),
            ],
            Some(21),
            Some(WorldCommand::MoveDirectional {
                window: crate::directional::WindowSubject::Window(WindowId(
                    "win-subject".to_owned(),
                )),
                direction: crate::directional::Direction::Right,
                same_axis: crate::directional::SameAxisMove::default(),
            }),
        ),
    );
    let p1_arrived = || WindowFact {
        rect: Some(rect(404, 8, 388, 544)),
        ..float_fact("win-subject", "out-a", 100, 100)
    };
    let p1_settled = accepted(
        &mut f_engine,
        &report(
            3,
            3,
            vec![screen("out-a", 0)],
            vec![p1_arrived(), float_fact("win-target", "out-a", 300, 100)],
            None,
            None,
        ),
    );
    assert!(f_engine.world.settlement.retained_floats.is_empty());
    assert_eq!(p1_settled.operation_settled.len(), 1);
    assert_eq!(p1_settled.operation_settled[0].operation_id, "op-21");

    // Admit P2 (op-22) without frame proof.
    let p2_float = accepted(
        &mut f_engine,
        &report(
            4,
            4,
            vec![screen("out-a", 0)],
            vec![p1_arrived(), float_fact("win-target", "out-a", 300, 100)],
            Some(22),
            Some(WorldCommand::MoveDirectional {
                window: crate::directional::WindowSubject::Window(WindowId(
                    "win-subject".to_owned(),
                )),
                direction: crate::directional::Direction::Left,
                same_axis: crate::directional::SameAxisMove::default(),
            }),
        ),
    );
    let p2_target = desire(&p2_float, "win-subject")
        .effective_frame
        .expect("p2 target frame");
    assert_eq!(f_engine.world.settlement.retained_floats.len(), 1);
    assert_eq!(
        f_engine.world.settlement.retained_floats[0].operation_id,
        "op-22"
    );

    // Observation-only while P2 is still at P1's rect: P1 remains readable, P2 stays pending.
    let f_pending = accepted(
        &mut f_engine,
        &report(
            5,
            5,
            vec![screen("out-a", 0)],
            vec![p1_arrived(), float_fact("win-target", "out-a", 300, 100)],
            None,
            None,
        ),
    );
    assert_eq!(f_engine.world.settlement.retained_floats.len(), 1);
    assert_eq!(
        f_engine.world.settlement.retained_floats[0].operation_id,
        "op-22"
    );
    assert_eq!(
        f_pending.operation_settled, p1_settled.operation_settled,
        "Q1: predecessor float op-21 remains readable while op-22 is pending"
    );
    assert_eq!(
        desire(&f_pending, "win-subject").frame_operation.as_deref(),
        Some("op-22")
    );
    assert_eq!(clear_op(desire(&f_pending, "win-subject")), None);

    // Arrival at P2's target replaces (win-subject, float) with op-22.
    let p2_arrived = WindowFact {
        rect: Some(p2_target),
        ..float_fact("win-subject", "out-a", 100, 100)
    };
    let p2_done = accepted(
        &mut f_engine,
        &report(
            6,
            6,
            vec![screen("out-a", 0)],
            vec![p2_arrived, float_fact("win-target", "out-a", 300, 100)],
            None,
            None,
        ),
    );
    assert!(f_engine.world.settlement.retained_floats.is_empty());
    assert_eq!(p2_done.operation_settled.len(), 1);
    assert_eq!(p2_done.operation_settled[0].operation_id, "op-22");
    assert_eq!(
        p2_done.operation_settled[0].outcome,
        OperationOutcome::FloatFrameProven
    );
}

#[test]
fn q2_operation_settled_retains_holds_minimize_incomplete_and_prunes_departure_with_trace_and_reuse()
 {
    use crate::world_report::{HeldWindowRow, OperationKind, OperationOutcome};

    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let maximized = || WindowFact {
        maximized: Some(true),
        transient: Some(true),
        ..fact("win-max", "out-a", 100)
    };
    let cleared = || WindowFact {
        maximized: Some(false),
        ..maximized()
    };
    let half = rect(404, 8, 388, 544);
    let arrived_max = || WindowFact {
        rect: Some(half),
        maximized: Some(false),
        ..maximized()
    };

    // Boot and settle both clear (op-13) and float (op-13) for win-max, plus
    // a float (op-15) for win-other (unrelated key must survive win-max departure).
    accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![maximized(), float_fact("win-other", "out-a", 300, 100)],
            None,
            None,
        ),
    );
    accepted(
        &mut engine,
        &report_full(
            2,
            2,
            vec![screen("out-a", 0)],
            vec![maximized(), float_fact("win-other", "out-a", 300, 100)],
            Vec::new(),
            "win-max",
            Some(13),
            Some(WorldCommand::MoveDirectional {
                window: crate::directional::WindowSubject::Window(WindowId("win-max".to_owned())),
                direction: crate::directional::Direction::Right,
                same_axis: crate::directional::SameAxisMove::default(),
            }),
        ),
    );
    accepted(
        &mut engine,
        &report_clears(
            3,
            3,
            vec![screen("out-a", 0)],
            vec![cleared(), float_fact("win-other", "out-a", 300, 100)],
            "win-max",
            vec![clear_attempt(
                "op-13",
                "win-max",
                crate::world_report::FrameSetter::Accepted,
                Some(true),
                Some(false),
            )],
        ),
    );
    accepted(
        &mut engine,
        &report(
            4,
            4,
            vec![screen("out-a", 0)],
            vec![arrived_max(), float_fact("win-other", "out-a", 300, 100)],
            None,
            None,
        ),
    );
    let other_float_cmd = accepted(
        &mut engine,
        &report(
            5,
            5,
            vec![screen("out-a", 0)],
            vec![arrived_max(), float_fact("win-other", "out-a", 300, 100)],
            Some(15),
            Some(WorldCommand::MoveDirectional {
                window: crate::directional::WindowSubject::Window(WindowId("win-other".to_owned())),
                direction: crate::directional::Direction::Left,
                same_axis: crate::directional::SameAxisMove::default(),
            }),
        ),
    );
    let other_target = desire(&other_float_cmd, "win-other")
        .effective_frame
        .expect("other target");
    let arrived_other = || WindowFact {
        rect: Some(other_target),
        ..float_fact("win-other", "out-a", 300, 100)
    };
    let all_settled = accepted(
        &mut engine,
        &report(
            6,
            6,
            vec![screen("out-a", 0)],
            vec![arrived_max(), arrived_other()],
            None,
            None,
        ),
    );
    assert_eq!(all_settled.operation_settled.len(), 3);

    // 1. Minimized win-max retains both (win-max, clear) and (win-max, float), zero trace.
    let mut sink = crate::world_diagnostics::VecSink::new(true);
    let min_max = WindowFact {
        minimized: Some(true),
        rect: None,
        ..arrived_max()
    };
    let reply = accepted_with_sink(
        &mut engine,
        &report(
            7,
            7,
            vec![screen("out-a", 0)],
            vec![min_max, arrived_other()],
            None,
            None,
        ),
        &mut sink,
    );
    assert_eq!(reply.operation_settled.len(), 3);
    let min_trace = sink.fields();
    assert!(
        min_trace
            .iter()
            .all(|l| !l.contains("operation-settled-dropped")),
        "minimized window must not prune operation_settled: {min_trace:?}"
    );
    // Unminimize win-max before testing held/incomplete/departure so it is no
    // longer in the minimized slot.
    let unmin_reply = accepted(
        &mut engine,
        &report(
            8,
            8,
            vec![screen("out-a", 0)],
            vec![arrived_max(), arrived_other()],
            None,
            None,
        ),
    );
    assert_eq!(unmin_reply.operation_settled.len(), 3);

    // 2. Held win-max retains both outcomes, zero trace.
    let mut sink = crate::world_diagnostics::VecSink::new(true);
    let mut held_report = report(
        9,
        9,
        vec![screen("out-a", 0)],
        vec![arrived_other()],
        None,
        None,
    );
    held_report.held_windows = vec![HeldWindowRow {
        window: WindowId("win-max".to_owned()),
        ordinal: 0,
        output: Some(OutputId("out-a".to_owned())),
        has_native_workspace: false,
        diagnostic: None,
        kind: crate::world_report::RowDiagnosticKind::InvalidFact,
    }];
    let reply = accepted_with_sink(&mut engine, &held_report, &mut sink);
    assert_eq!(reply.operation_settled.len(), 3);
    let held_trace = sink.fields();
    assert!(
        held_trace
            .iter()
            .all(|l| !l.contains("operation-settled-dropped")),
        "held window must not prune operation_settled: {held_trace:?}"
    );

    // 3. Incomplete inventory omission retains win-max outcomes, zero trace.
    let mut sink = crate::world_diagnostics::VecSink::new(true);
    let mut inc_report = report(
        10,
        10,
        vec![screen("out-a", 0)],
        vec![arrived_other()],
        None,
        None,
    );
    inc_report.inventory_complete = false;
    let reply = accepted_with_sink(&mut engine, &inc_report, &mut sink);
    assert_eq!(reply.operation_settled.len(), 3);
    let inc_trace = sink.fields();
    assert!(
        inc_trace
            .iter()
            .all(|l| !l.contains("operation-settled-dropped")),
        "incomplete inventory must not prune operation_settled: {inc_trace:?}"
    );

    // 4. Proven departure (omitted with inventory_complete=true) prunes win-max
    //    outcomes and emits trace diagnostics carrying final dropped payloads;
    //    win-other remains untouched.
    let mut sink = crate::world_diagnostics::VecSink::new(true);
    let reply = accepted_with_sink(
        &mut engine,
        &report(
            11,
            11,
            vec![screen("out-a", 0)],
            vec![arrived_other()],
            None,
            None,
        ),
        &mut sink,
    );
    assert_eq!(reply.operation_settled.len(), 1);
    assert_eq!(reply.operation_settled[0].window.0, "win-other");
    let dep_trace = sink.fields();
    assert_eq!(
        dep_trace
            .iter()
            .filter(|l| l.contains("ev=operation-settled-dropped"))
            .count(),
        2,
        "expected exactly two dropped operation traces (clear + float): {dep_trace:?}"
    );
    assert_eq!(
        dep_trace
            .iter()
            .filter(|l| {
                *l == "omnitiler:core:trace ev=operation-settled-dropped gen=gen-1 req=req-11 rev=11 obs=11 win=win-max kind=clear op=op-13 outcome=continued-float cause=-"
            })
            .count(),
        1,
        "missing exact clear dropped trace: {dep_trace:?}"
    );
    assert_eq!(
        dep_trace
            .iter()
            .filter(|l| {
                *l == "omnitiler:core:trace ev=operation-settled-dropped gen=gen-1 req=req-11 rev=11 obs=11 win=win-max kind=float op=op-13 outcome=float-frame-proven cause=-"
            })
            .count(),
        1,
        "missing exact float dropped trace: {dep_trace:?}"
    );

    // Skip two publications, then reuse native handle win-max in a new lifetime:
    // no inherited outcome or replacement authority.
    for seq in 12..=13 {
        let r = accepted(
            &mut engine,
            &report(
                seq,
                seq,
                vec![screen("out-a", 0)],
                vec![arrived_other()],
                None,
                None,
            ),
        );
        assert_eq!(r.operation_settled.len(), 1);
    }
    let reused = accepted(
        &mut engine,
        &report(
            14,
            14,
            vec![screen("out-a", 0)],
            vec![float_fact("win-max", "out-a", 100, 100), arrived_other()],
            None,
            None,
        ),
    );
    assert!(
        reused
            .operation_settled
            .iter()
            .all(|ev| ev.window.0 != "win-max"),
        "reused handle cannot inherit departed outcome: {:?}",
        reused.operation_settled
    );
    assert_eq!(clear_op(desire(&reused, "win-max")), None);
    assert_eq!(desire(&reused, "win-max").frame_operation, None);
    assert!(retained_clears(&engine).is_empty());
    assert!(engine.world.settlement.retained_floats.is_empty());

    // 5. Explicit close (even under incomplete inventory) prunes win-other;
    //    disabled trace emits zero lines.
    let mut sink = crate::world_diagnostics::VecSink::new(false);
    let mut close_report = report(
        15,
        15,
        vec![screen("out-a", 0)],
        vec![float_fact("win-max", "out-a", 100, 100)],
        None,
        None,
    );
    close_report.inventory_complete = false;
    close_report.closed = vec![WindowId("win-other".to_owned())];
    let reply = accepted_with_sink(&mut engine, &close_report, &mut sink);
    assert!(
        reply.operation_settled.is_empty(),
        "explicit close prunes win-other even when inventory_complete=false: {:?}",
        reply.operation_settled
    );
    let disabled_lines = sink.fields();
    assert!(
        disabled_lines.is_empty(),
        "disabled trace must emit zero lines: {disabled_lines:?}"
    );
    assert_eq!(OperationKind::Clear.as_str(), "clear");
    assert_eq!(
        OperationOutcome::FloatFrameProven.as_str(),
        "float-frame-proven"
    );
}

#[test]
fn directional_clear_uses_controlled_maximized_false_state_lane_and_feedback() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let maximized = || WindowFact {
        maximized: Some(true),
        ..fact("win-max", "out-a", 100)
    };
    let cleared = || WindowFact {
        maximized: Some(false),
        ..maximized()
    };
    accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![maximized(), fact("win-other", "out-a", 400)],
            None,
            None,
        ),
    );
    let (reply, settlements) = accepted_with_settlements(
        &mut engine,
        &report_full(
            2,
            2,
            vec![screen("out-a", 0)],
            vec![maximized(), fact("win-other", "out-a", 400)],
            Vec::new(),
            "win-max",
            Some(13),
            Some(WorldCommand::MoveDirectional {
                window: crate::directional::WindowSubject::Window(WindowId("win-max".to_owned())),
                direction: crate::directional::Direction::Left,
                same_axis: crate::directional::SameAxisMove::default(),
            }),
        ),
    );
    assert_eq!(settlements.len(), 1);
    assert_eq!(
        outcome_str(&settlements[0].disposition),
        Some("move-maximize-clear")
    );
    let target = desire(&reply, "win-max")
        .state
        .iter()
        .find(|t| t.property == crate::world_report::StateProperty::Maximized)
        .expect("controlled maximized=false state target");
    assert!(!target.value);
    assert_eq!(target.authority, ScopeAuthority::Controlled);
    assert_eq!(target.command_seq, Some(13));

    let mut settle_report = report_full(
        3,
        3,
        vec![screen("out-a", 0)],
        vec![cleared(), fact("win-other", "out-a", 400)],
        Vec::new(),
        "win-max",
        None,
        None,
    );
    settle_report.state_attempts = vec![crate::world_report::StateAttempt {
        window: WindowId("win-max".to_owned()),
        property: crate::world_report::StateProperty::Maximized,
        target: false,
        revision: reply.state_revision,
        disposition: crate::world_report::FrameSetter::Accepted,
        pre: Some(true),
        post: Some(false),
        attempt_ms: 7,
    }];
    let after = accepted(&mut engine, &settle_report);
    assert!(
        after.operation_settled.iter().any(|ev| {
            ev.window.0 == "win-max"
                && ev.kind == crate::world_report::OperationKind::Clear
                && ev.operation_id == "op-13"
                && ev.outcome == crate::world_report::OperationOutcome::ClearContinuedTiled
        }),
        "expected ClearContinuedTiled settlement, got {:?}",
        after.operation_settled
    );
}

#[test]
fn held_scope_withholds_directional_clear_while_eligible_born_publishes_controlled() {
    let mut engine = WorldEngine::new_test_bound_with_capabilities(
        "gen-1",
        "adapter-1",
        crate::connection::HostCapabilities {
            birth_clear: true,
            native_sticky: true,
            maximize: true,
            ..Default::default()
        },
    )
    .expect("generation");
    let maximized = || WindowFact {
        maximized: Some(true),
        ..fact("win-max", "out-a", 100)
    };
    let _ = accepted(
        &mut engine,
        &report_full(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![maximized(), fact("win-other", "out-a", 400)],
            Vec::new(),
            "win-max",
            None,
            None,
        ),
    );
    // Mint a directional clear on win-max while the scope is controlled.
    let (reply_dir, _) = accepted_with_settlements(
        &mut engine,
        &report_full(
            2,
            2,
            vec![screen("out-a", 0)],
            vec![maximized(), fact("win-other", "out-a", 400)],
            Vec::new(),
            "win-max",
            Some(13),
            Some(WorldCommand::MoveDirectional {
                window: crate::directional::WindowSubject::Window(WindowId("win-max".to_owned())),
                direction: crate::directional::Direction::Left,
                same_axis: crate::directional::SameAxisMove::default(),
            }),
        ),
    );
    let dir_target = desire(&reply_dir, "win-max")
        .state
        .iter()
        .find(|t| t.property == crate::world_report::StateProperty::Maximized)
        .expect("controlled directional target");
    assert_eq!(dir_target.authority, ScopeAuthority::Controlled);
    assert!(dir_target.automatic_clear);

    // A born-maximized window arrives on the same scope, placing the scope
    // under a geometry hold (HeldBorn route for retained rows): the eligible
    // born clear still publishes Controlled, while the directional clear on
    // the same held scope must NOT publish Controlled.
    let mut born_win = maximized();
    born_win.window = WindowId("win-born".to_owned());
    let reply_held = accepted(
        &mut engine,
        &report_full(
            3,
            3,
            vec![screen("out-a", 0)],
            vec![maximized(), fact("win-other", "out-a", 400), born_win],
            Vec::new(),
            "win-max",
            None,
            None,
        ),
    );
    let born_target = desire(&reply_held, "win-born")
        .state
        .iter()
        .find(|t| t.property == crate::world_report::StateProperty::Maximized)
        .expect("born target on held scope");
    assert_eq!(born_target.authority, ScopeAuthority::Controlled);
    assert!(born_target.automatic_clear);
    let held_dir_target = desire(&reply_held, "win-max")
        .state
        .iter()
        .find(|t| t.property == crate::world_report::StateProperty::Maximized)
        .expect("diagnostic directional target on held scope");
    assert_ne!(
        held_dir_target.authority,
        ScopeAuthority::Controlled,
        "held scope must not authorize directional automatic clear"
    );
    assert!(held_dir_target.automatic_clear);
}

#[test]
fn explicit_toggle_maximize_sets_automatic_clear_false() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let maximized = || WindowFact {
        maximized: Some(true),
        ..fact("win-max", "out-a", 100)
    };
    let _ = accepted(
        &mut engine,
        &report_full(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![maximized(), fact("win-other", "out-a", 400)],
            Vec::new(),
            "win-max",
            None,
            None,
        ),
    );
    let reply = accepted(
        &mut engine,
        &report_full(
            2,
            2,
            vec![screen("out-a", 0)],
            vec![maximized(), fact("win-other", "out-a", 400)],
            Vec::new(),
            "win-max",
            Some(21),
            Some(WorldCommand::ToggleMaximize {
                window: crate::directional::WindowSubject::Window(WindowId("win-max".to_owned())),
            }),
        ),
    );
    let target = desire(&reply, "win-max")
        .state
        .iter()
        .find(|t| t.property == crate::world_report::StateProperty::Maximized)
        .expect("explicit maximize target");
    assert!(!target.value);
    assert_eq!(target.authority, ScopeAuthority::Controlled);
    assert_eq!(target.command_seq, Some(21));
    assert!(
        !target.automatic_clear,
        "ordinary explicit maximize(false) must keep automatic_clear=false"
    );
}

#[test]
fn born_collision_directional_need_clear_retires_born_with_clear_superseded_and_no_remint() {
    let mut engine = WorldEngine::new_test_bound_with_capabilities(
        "gen-1",
        "adapter-1",
        crate::connection::HostCapabilities {
            birth_clear: true,
            native_sticky: true,
            maximize: true,
            ..Default::default()
        },
    )
    .expect("generation");
    let _ = engine.apply_test_settings(
        1,
        vec![(
            "bornMaximized".to_owned(),
            crate::connection::RawSettingValue::String("tile-on-launch".to_owned()),
        )],
    );
    let max_win = || WindowFact {
        maximized: Some(true),
        ..fact("win-max", "out-a", 0)
    };
    let _ = accepted(
        &mut engine,
        &report_full(
            0,
            0,
            vec![screen("out-a", 0)],
            vec![fact("win-other", "out-a", 400)],
            Vec::new(),
            "win-other",
            None,
            None,
        ),
    );
    let born_reply = accepted(
        &mut engine,
        &report_full(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![max_win(), fact("win-other", "out-a", 400)],
            Vec::new(),
            "win-max",
            None,
            None,
        ),
    );
    let born_op = engine
        .tx(|tx| tx.born_operation_for(&WindowId("win-max".to_owned())))
        .expect("retained born clear binding");
    let born_target = desire(&born_reply, "win-max")
        .state
        .iter()
        .find(|t| t.property == crate::world_report::StateProperty::Maximized)
        .expect("born maximize target");
    assert!(born_target.automatic_clear);
    assert_eq!(born_target.command_seq, None);

    let reply = accepted(
        &mut engine,
        &report_full(
            2,
            2,
            vec![screen("out-a", 0)],
            vec![max_win(), fact("win-other", "out-a", 400)],
            Vec::new(),
            "win-max",
            Some(21),
            Some(WorldCommand::MoveDirectional {
                window: crate::directional::WindowSubject::Window(WindowId("win-max".to_owned())),
                direction: crate::directional::Direction::Right,
                same_axis: crate::directional::SameAxisMove::default(),
            }),
        ),
    );
    assert!(
        reply.operation_settled.iter().any(|ev| {
            ev.operation_id == born_op
                && ev.window == WindowId("win-max".to_owned())
                && ev.outcome == crate::world_report::OperationOutcome::ClearSuperseded
                && ev.cause.is_none()
        }),
        "directional NeedClear must retire superseded born binding under its original op: {:?}",
        reply.operation_settled
    );
    assert_eq!(
        engine.tx(|tx| tx.born_operation_for(&WindowId("win-max".to_owned()))),
        None
    );
    let dir_target = desire(&reply, "win-max")
        .state
        .iter()
        .find(|t| t.property == crate::world_report::StateProperty::Maximized)
        .expect("directional clear target");
    assert!(dir_target.automatic_clear);
    assert_eq!(dir_target.command_seq, Some(21));

    // Follow-up report must not remint a born binding.
    let _ = accepted(
        &mut engine,
        &report_full(
            3,
            3,
            vec![screen("out-a", 0)],
            vec![max_win(), fact("win-other", "out-a", 400)],
            Vec::new(),
            "win-max",
            None,
            None,
        ),
    );
    assert_eq!(
        engine.tx(|tx| tx.born_operation_for(&WindowId("win-max".to_owned()))),
        None
    );
}

#[test]
fn born_collision_toggle_maximize_retires_born_with_clear_superseded_and_no_remint() {
    let mut engine = WorldEngine::new_test_bound_with_capabilities(
        "gen-1",
        "adapter-1",
        crate::connection::HostCapabilities {
            birth_clear: true,
            native_sticky: true,
            maximize: true,
            ..Default::default()
        },
    )
    .expect("generation");
    let _ = engine.apply_test_settings(
        1,
        vec![(
            "bornMaximized".to_owned(),
            crate::connection::RawSettingValue::String("tile-on-launch".to_owned()),
        )],
    );
    let max_win = || WindowFact {
        maximized: Some(true),
        ..fact("win-max", "out-a", 0)
    };
    let _ = accepted(
        &mut engine,
        &report_full(
            0,
            0,
            vec![screen("out-a", 0)],
            vec![fact("win-other", "out-a", 400)],
            Vec::new(),
            "win-other",
            None,
            None,
        ),
    );
    let _ = accepted(
        &mut engine,
        &report_full(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![max_win(), fact("win-other", "out-a", 400)],
            Vec::new(),
            "win-max",
            None,
            None,
        ),
    );
    let born_op = engine
        .tx(|tx| tx.born_operation_for(&WindowId("win-max".to_owned())))
        .expect("retained born clear binding");

    let reply = accepted(
        &mut engine,
        &report_full(
            2,
            2,
            vec![screen("out-a", 0)],
            vec![max_win(), fact("win-other", "out-a", 400)],
            Vec::new(),
            "win-max",
            Some(22),
            Some(WorldCommand::ToggleMaximize {
                window: crate::directional::WindowSubject::Window(WindowId("win-max".to_owned())),
            }),
        ),
    );
    assert!(
        reply.operation_settled.iter().any(|ev| {
            ev.operation_id == born_op
                && ev.window == WindowId("win-max".to_owned())
                && ev.outcome == crate::world_report::OperationOutcome::ClearSuperseded
                && ev.cause.is_none()
        }),
        "ToggleMaximize must retire superseded born binding under its original op: {:?}",
        reply.operation_settled
    );
    assert_eq!(
        engine.tx(|tx| tx.born_operation_for(&WindowId("win-max".to_owned()))),
        None
    );
    let explicit_target = desire(&reply, "win-max")
        .state
        .iter()
        .find(|t| t.property == crate::world_report::StateProperty::Maximized)
        .expect("explicit maximize target");
    assert!(!explicit_target.automatic_clear);
    assert_eq!(explicit_target.command_seq, Some(22));

    // Follow-up report must not remint a born binding.
    let _ = accepted(
        &mut engine,
        &report_full(
            3,
            3,
            vec![screen("out-a", 0)],
            vec![max_win(), fact("win-other", "out-a", 400)],
            Vec::new(),
            "win-max",
            None,
            None,
        ),
    );
    assert_eq!(
        engine.tx(|tx| tx.born_operation_for(&WindowId("win-max".to_owned()))),
        None
    );
}

#[test]
fn modal_directional_clear_binds_root_and_resumes_on_dialog_focus() {
    // Maximized root P with its modal dialog D focused: a directional
    // move naming D binds the clear on P (meta.focus stays D), and
    // settlement resumes on proof while focus remains D instead of
    // abandoning as baseline-non-subject.
    let mut engine = WorldEngine::new_test_bound_with_capabilities(
        "gen-1",
        "adapter-1",
        crate::connection::HostCapabilities {
            native_sticky: true,
            maximize: true,
            attached_modal_dialogs: true,
            ..crate::connection::HostCapabilities::default()
        },
    )
    .expect("generation");
    let maximized = || WindowFact {
        maximized: Some(true),
        transient: Some(true),
        ..fact("win-max", "out-a", 100)
    };
    let cleared = || WindowFact {
        maximized: Some(false),
        ..maximized()
    };
    let dialog = || {
        let mut dlg = float_fact("win-dlg", "out-a", 300, 100);
        dlg.modal = Some(true);
        dlg.owner = Some(WindowId("win-max".to_owned()));
        dlg
    };
    accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![maximized(), dialog()],
            None,
            None,
        ),
    );
    let (reply, settlements) = accepted_with_settlements(
        &mut engine,
        &report_full(
            2,
            2,
            vec![screen("out-a", 0)],
            vec![maximized(), dialog()],
            Vec::new(),
            "win-dlg",
            Some(13),
            Some(WorldCommand::MoveDirectional {
                window: crate::directional::WindowSubject::Window(WindowId("win-dlg".to_owned())),
                direction: crate::directional::Direction::Right,
                same_axis: crate::directional::SameAxisMove::default(),
            }),
        ),
    );
    assert_eq!(settlements.len(), 1);
    assert_eq!(
        outcome_str(&settlements[0].disposition),
        Some("move-maximize-clear"),
        "maximized root mints the clear; got {:?}",
        settlements[0].disposition
    );
    assert_eq!(retained_clears(&engine).len(), 1, "one binding");
    assert_eq!(
        retained_clears(&engine)[0].focus,
        "win-dlg",
        "baseline focus is the commanded dialog"
    );
    assert_eq!(
        clear_op(desire(&reply, "win-max")).as_deref(),
        Some("op-13"),
        "clear desire publishes on the root"
    );
    let reply = accepted(
        &mut engine,
        &report_clears(
            3,
            3,
            vec![screen("out-a", 0)],
            vec![cleared(), dialog()],
            "win-dlg",
            vec![clear_attempt(
                "op-13",
                "win-max",
                crate::world_report::FrameSetter::Accepted,
                Some(true),
                Some(false),
            )],
        ),
    );
    assert!(
        retained_clears(&engine).is_empty(),
        "proof consumes the binding exactly once"
    );
    assert!(
        reply.operation_settled.iter().any(|event| {
            event.operation_id == "op-13"
                && event.window.0 == "win-max"
                && event.outcome == crate::world_report::OperationOutcome::ClearContinuedFloat
        }),
        "dialog focus does not abandon; the float resume continues, got {:?}",
        reply.operation_settled
    );
    assert_eq!(engine.world.settlement.retained_floats.len(), 1);
    assert_eq!(
        engine.world.settlement.retained_floats[0].window.0, "win-max",
        "resume places the root"
    );
}

#[test]
fn modal_directional_pending_clear_supersession_scoped() {
    // Only the two directional variants supersede a root-keyed pending
    // clear when naming its dialog. A dialog-named Focus acts on the
    // dialog itself and must leave the root's deferred intent intact;
    // a dialog-named MoveDirectional still supersedes (and re-mints).
    let mut engine = WorldEngine::new_test_bound_with_capabilities(
        "gen-1",
        "adapter-1",
        crate::connection::HostCapabilities {
            native_sticky: true,
            maximize: true,
            attached_modal_dialogs: true,
            ..crate::connection::HostCapabilities::default()
        },
    )
    .expect("generation");
    let maximized = || WindowFact {
        maximized: Some(true),
        transient: Some(true),
        ..fact("win-max", "out-a", 100)
    };
    let dialog = || {
        let mut dlg = float_fact("win-dlg", "out-a", 300, 100);
        dlg.modal = Some(true);
        dlg.owner = Some(WindowId("win-max".to_owned()));
        dlg
    };
    accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![maximized(), dialog()],
            None,
            None,
        ),
    );
    let _bound = accepted_with_settlements(
        &mut engine,
        &report_full(
            2,
            2,
            vec![screen("out-a", 0)],
            vec![maximized(), dialog()],
            Vec::new(),
            "win-dlg",
            Some(13),
            Some(WorldCommand::MoveDirectional {
                window: crate::directional::WindowSubject::Window(WindowId("win-dlg".to_owned())),
                direction: crate::directional::Direction::Right,
                same_axis: crate::directional::SameAxisMove::default(),
            }),
        ),
    );
    assert_eq!(retained_clears(&engine).len(), 1, "clear bound on the root");
    let reply = accepted(
        &mut engine,
        &report_full(
            3,
            3,
            vec![screen("out-a", 0)],
            vec![maximized(), dialog()],
            Vec::new(),
            "win-dlg",
            Some(14),
            Some(WorldCommand::Focus {
                window: crate::directional::WindowSubject::Window(WindowId("win-dlg".to_owned())),
            }),
        ),
    );
    assert_eq!(
        retained_clears(&engine).len(),
        1,
        "dialog-named Focus must not supersede the root binding"
    );
    assert!(
        !reply.operation_settled.iter().any(|event| {
            event.operation_id == "op-13"
                && event.outcome == crate::world_report::OperationOutcome::ClearSuperseded
        }),
        "no supersession event for the dialog-named Focus; got {:?}",
        reply.operation_settled
    );
    let reply = accepted(
        &mut engine,
        &report_full(
            4,
            4,
            vec![screen("out-a", 0)],
            vec![maximized(), dialog()],
            Vec::new(),
            "win-dlg",
            Some(15),
            Some(WorldCommand::MoveDirectional {
                window: crate::directional::WindowSubject::Window(WindowId("win-dlg".to_owned())),
                direction: crate::directional::Direction::Right,
                same_axis: crate::directional::SameAxisMove::default(),
            }),
        ),
    );
    assert!(
        reply.operation_settled.iter().any(|event| {
            event.operation_id == "op-13"
                && event.window.0 == "win-max"
                && event.outcome == crate::world_report::OperationOutcome::ClearSuperseded
        }),
        "dialog-named MoveDirectional supersedes the root binding; got {:?}",
        reply.operation_settled
    );
    assert_eq!(
        retained_clears(&engine)[0].operation_id,
        "op-15",
        "the fresh directional move re-mints under its own op"
    );
}

#[test]
fn modal_directional_tiled_clear_resumes_on_dialog_focus() {
    // Tiled counterpart of `modal_directional_clear_binds_root_and_
    // resumes_on_dialog_focus`: maximized tiled root P with tiled
    // neighbour B and its modal dialog D focused. A directional move
    // naming D binds the clear on the root P (not D, not the float
    // route), and the commandless proof resumes the original move
    // tiled-as-tiled - P and B swap slots - while D remains the
    // observed focus throughout and no reply requests focus on P.
    let mut engine = WorldEngine::new_test_bound_with_capabilities(
        "gen-1",
        "adapter-1",
        crate::connection::HostCapabilities {
            native_sticky: true,
            maximize: true,
            attached_modal_dialogs: true,
            ..crate::connection::HostCapabilities::default()
        },
    )
    .expect("generation");
    let maximized = || WindowFact {
        maximized: Some(true),
        ..fact("win-max", "out-a", 0)
    };
    let cleared = || WindowFact {
        maximized: Some(false),
        ..maximized()
    };
    let neighbor = || fact("win-b", "out-a", 100);
    let dialog = || {
        let mut dlg = float_fact("win-dlg", "out-a", 300, 100);
        dlg.modal = Some(true);
        dlg.owner = Some(WindowId("win-max".to_owned()));
        dlg
    };
    let focus_target = |reply: &crate::world_report::WorldReplyV4| {
        reply.focus_request.as_ref().map(|req| {
            req.target
                .window_id()
                .expect("window focus target")
                .0
                .clone()
        })
    };
    let baseline = accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![maximized(), neighbor(), dialog()],
            None,
            None,
        ),
    );
    let (before_root, before_neighbor) = (
        desire(&baseline, "win-max")
            .allocation
            .expect("root has a tiled slot before the move"),
        desire(&baseline, "win-b")
            .allocation
            .expect("neighbor has a tiled slot before the move"),
    );
    assert_ne!(
        before_root.x, before_neighbor.x,
        "baseline slots are distinct: root {before_root:?} neighbor {before_neighbor:?}"
    );
    // Move the root toward its neighbor's slot, whichever side the
    // admission layout placed it on.
    let direction = if before_root.x < before_neighbor.x {
        crate::directional::Direction::Right
    } else {
        crate::directional::Direction::Left
    };
    let (reply, settlements) = accepted_with_settlements(
        &mut engine,
        &report_full(
            2,
            2,
            vec![screen("out-a", 0)],
            vec![maximized(), neighbor(), dialog()],
            Vec::new(),
            "win-dlg",
            Some(13),
            Some(WorldCommand::MoveDirectional {
                window: crate::directional::WindowSubject::Window(WindowId("win-dlg".to_owned())),
                direction,
                same_axis: crate::directional::SameAxisMove::SwapWithNeighbor,
            }),
        ),
    );
    assert_eq!(settlements.len(), 1);
    assert_eq!(
        outcome_str(&settlements[0].disposition),
        Some("move-maximize-clear"),
        "maximized root mints the clear; got {:?}",
        settlements[0].disposition
    );
    assert_eq!(retained_clears(&engine).len(), 1, "one binding");
    assert!(
        engine.world.settlement.retained_states.contains_key(&(
            WindowId("win-max".to_owned()),
            crate::world_report::StateProperty::Maximized
        )),
        "clear binds on the root P, not the dialog D"
    );
    assert!(
        !retained_clears(&engine)[0].float_route,
        "tiled root takes the tiled route, not the float route"
    );
    assert_eq!(
        retained_clears(&engine)[0].focus,
        "win-dlg",
        "baseline focus is the commanded dialog"
    );
    assert_eq!(
        clear_op(desire(&reply, "win-max")).as_deref(),
        Some("op-13"),
        "clear desire publishes on the root"
    );
    assert_eq!(
        clear_op(desire(&reply, "win-dlg")),
        None,
        "no clear desire publishes on the dialog"
    );
    assert_ne!(
        focus_target(&reply).as_deref(),
        Some("win-max"),
        "minting the clear must not request focus on the root while D is focused"
    );
    let reply = accepted(
        &mut engine,
        &report_clears(
            3,
            3,
            vec![screen("out-a", 0)],
            vec![cleared(), neighbor(), dialog()],
            "win-dlg",
            vec![clear_attempt(
                "op-13",
                "win-max",
                crate::world_report::FrameSetter::Accepted,
                Some(true),
                Some(false),
            )],
        ),
    );
    assert!(
        retained_clears(&engine).is_empty(),
        "proof consumes the binding exactly once"
    );
    assert!(
        reply.operation_settled.iter().any(|event| {
            event.operation_id == "op-13"
                && event.window.0 == "win-max"
                && event.outcome == crate::world_report::OperationOutcome::ClearContinuedTiled
        }),
        "dialog focus does not abandon; the tiled resume continues, got {:?}",
        reply.operation_settled
    );
    assert!(
        engine.world.settlement.retained_floats.is_empty(),
        "tiled resume retains no float placement"
    );
    let (after_root, after_neighbor) = (
        desire(&reply, "win-max")
            .allocation
            .expect("root keeps a tiled slot after continuation"),
        desire(&reply, "win-b")
            .allocation
            .expect("neighbor keeps a tiled slot after continuation"),
    );
    assert!(
        after_root.x != before_root.x && after_neighbor.x != before_neighbor.x,
        "tiled continuation moves both slots: root {before_root:?}->{after_root:?} neighbor {before_neighbor:?}->{after_neighbor:?}"
    );
    assert!(
        (after_root.x > after_neighbor.x) != (before_root.x > before_neighbor.x),
        "tiled continuation swaps P past its neighbor: root {before_root:?}->{after_root:?} neighbor {before_neighbor:?}->{after_neighbor:?}"
    );
    assert_ne!(
        focus_target(&reply).as_deref(),
        Some("win-max"),
        "tiled continuation must not request focus on the root while D remains observed focused"
    );
}
