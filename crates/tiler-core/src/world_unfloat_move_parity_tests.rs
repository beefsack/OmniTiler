//! Same-batch `[unfloat A, directional move A]` vs split parity through
//! public ingress, mirroring the resize regression. A successful unfloat
//! removes any outstanding `RetainedFloat` for the subject inside toggle
//! execution (`settle_float_retention`, `world_operations/local.rs`), so
//! the trailing move's per-command `by_id`/`shielded_windows` row is the
//! restaged tiled row, never the pre-batch floating row.

use crate::boundary::CoreCommand;
use crate::connection::{HostCapabilities, RawSettingValue};
use crate::directional::{Direction, SameAxisMove, WindowId, WindowSubject};
use crate::intent_data::{IntentData, encode_intent_data};
use crate::world_engine::WorldEngine;
use crate::world_report::{
    BatchDisposition, BatchedCommand, CommandDisposition, IntentRecord, WindowFact, WorldCommand,
    WorldReplyV4, WorldReportV4,
};
use crate::world_run_v4::V4RunOutcome;
use crate::world_v4_support_tests::{desire, fact, outcome_str, report_full, screen};

fn engine() -> WorldEngine {
    WorldEngine::new_test_bound_with_initial_settings(
        "gen-1",
        "adapter-1",
        HostCapabilities {
            maximize: true,
            fullscreen: true,
            native_sticky: true,
            above: true,
            window_suppression: true,
            ..HostCapabilities::default()
        },
        Vec::<(String, RawSettingValue)>::new(),
    )
    .expect("valid generation")
}

fn report(
    seq: u64,
    windows: Vec<WindowFact>,
    command_seq: Option<u64>,
    command: Option<WorldCommand>,
    intent_float: Option<bool>,
) -> WorldReportV4 {
    let mut rep = report_full(
        seq,
        seq,
        vec![screen("out-a", 0)],
        windows,
        vec![],
        "win-a",
        command_seq,
        command,
    );
    if let Some(float) = intent_float {
        rep.intent_records = vec![IntentRecord {
            win: WindowId("win-a".to_owned()),
            data: encode_intent_data(&IntentData::new(Some(float), None)),
        }];
    }
    rep
}

fn accepted(
    engine: &mut WorldEngine,
    rep: &WorldReportV4,
    queued: &[BatchedCommand],
) -> (WorldReplyV4, Vec<BatchDisposition>) {
    match engine.handle_report(rep, queued) {
        (V4RunOutcome::Accepted(reply), settlements) => (reply, settlements),
        (other, _) => panic!("expected accepted run, got {other:?}"),
    }
}

fn toggle() -> WorldCommand {
    WorldCommand::Operation(CoreCommand::ToggleFloat {
        window: WindowSubject::Window(WindowId("win-a".to_owned())),
        float_rect: None,
    })
}

fn move_a(direction: Direction) -> WorldCommand {
    WorldCommand::MoveDirectional {
        window: WindowSubject::Window(WindowId("win-a".to_owned())),
        direction,
        same_axis: SameAxisMove::default(),
    }
}

/// win-a at x=0 (fixed 40x90 hints when `fixed`), win-b neighbour at x=100.
fn pair(fixed: bool) -> Vec<WindowFact> {
    let mut a = fact("win-a", "out-a", 0);
    if fixed {
        a.hints = Some(crate::size_hints::WindowSizeHints {
            min_w: Some(40),
            min_h: Some(90),
            max_w: Some(40),
            max_h: Some(90),
        });
    }
    vec![a, fact("win-b", "out-a", 100)]
}

/// Fixed hints plus a stored float record at first admission: win-a is an
/// explicit float, so the automatic-fixed fence does not apply.
fn seeded() -> (WorldEngine, WorldReplyV4) {
    let mut engine = engine();
    let (reply, _) = accepted(
        &mut engine,
        &report(1, pair(true), None, None, Some(true)),
        &[],
    );
    assert!(desire(&reply, "win-a").floating, "seed floats: {reply:?}");
    (engine, reply)
}

#[test]
fn unfloat_then_move_same_batch_matches_split_geometry() {
    // Split oracle: unfloat alone, then move alone (win-b is win-a's left
    // neighbour in engine order). Allocations must change for both.
    let (mut split_engine, _) = seeded();
    let (unfloat_reply, _) = accepted(
        &mut split_engine,
        &report(2, pair(false), Some(11), Some(toggle()), Some(true)),
        &[],
    );
    assert!(!desire(&unfloat_reply, "win-a").floating);
    let (split_reply, split_settlements) = accepted(
        &mut split_engine,
        &report(
            3,
            pair(false),
            Some(12),
            Some(move_a(Direction::Left)),
            Some(false),
        ),
        &[],
    );
    assert!(
        matches!(
            split_settlements.as_slice(),
            [BatchDisposition {
                seq: 12,
                disposition: CommandDisposition::Executed(_)
            }]
        ),
        "split move executes: {split_settlements:?}"
    );
    assert!(
        !matches!(
            outcome_str(&split_settlements[0].disposition),
            Some(
                "move-float-applied"
                    | "move-float-refused-constraints"
                    | "move-float-refused-invalid-geometry"
                    | "move-float-unknown-output"
                    | "move-float-refused-stale"
            )
        ),
        "split move stays tiled: {split_settlements:?}"
    );
    for win in ["win-a", "win-b"] {
        assert_ne!(
            desire(&split_reply, win).allocation,
            desire(&unfloat_reply, win).allocation,
            "split move changed {win}: {split_settlements:?}"
        );
    }

    // Combined: both commands in one batch, float record still resent.
    let (mut combined_engine, _) = seeded();
    let (combined_reply, combined_settlements) = accepted(
        &mut combined_engine,
        &report(2, pair(false), Some(11), Some(toggle()), Some(true)),
        &[BatchedCommand::new(12, move_a(Direction::Left))],
    );
    assert!(
        matches!(
            combined_settlements.as_slice(),
            [
                BatchDisposition {
                    seq: 11,
                    disposition: CommandDisposition::Executed(_)
                },
                BatchDisposition {
                    seq: 12,
                    disposition: CommandDisposition::Executed(_)
                }
            ]
        ),
        "both execute in one batch: {combined_settlements:?}"
    );
    assert!(!desire(&combined_reply, "win-a").floating);
    assert_eq!(desire(&combined_reply, "win-a").frame_operation, None);
    for win in ["win-a", "win-b"] {
        assert_eq!(
            desire(&combined_reply, win).allocation,
            desire(&split_reply, win).allocation,
            "combined vs split allocation for {win}"
        );
    }
    assert_eq!(
        combined_settlements[1].disposition, split_settlements[0].disposition,
        "combined={combined_settlements:?} split={split_settlements:?}"
    );
}

#[test]
fn move_still_floating_controls_refuse_and_keep_geometry() {
    // Automatic fixed float (no record at birth).
    let mut auto_engine = engine();
    let (bootstrap_reply, _) = accepted(
        &mut auto_engine,
        &report(1, pair(true), None, None, None),
        &[],
    );
    assert!(
        desire(&bootstrap_reply, "win-a").floating,
        "{bootstrap_reply:?}"
    );
    let (reply, settlements) = accepted(
        &mut auto_engine,
        &report(
            2,
            pair(true),
            Some(12),
            Some(move_a(Direction::Right)),
            None,
        ),
        &[],
    );
    assert_eq!(
        outcome_str(&settlements[0].disposition),
        Some("move-refused-floating"),
        "{settlements:?}"
    );
    assert!(desire(&reply, "win-a").floating);
    for win in ["win-a", "win-b"] {
        assert_eq!(
            desire(&reply, win).allocation,
            desire(&bootstrap_reply, win).allocation,
            "{win} keeps geometry"
        );
    }

    // Explicit fixed-hint float (never unfloated): half-snap violates hints.
    let (mut explicit_engine, bootstrap_reply) = seeded();
    let (reply, settlements) = accepted(
        &mut explicit_engine,
        &report(
            2,
            pair(true),
            Some(12),
            Some(move_a(Direction::Right)),
            None,
        ),
        &[],
    );
    assert_eq!(
        outcome_str(&settlements[0].disposition),
        Some("move-float-refused-constraints"),
        "{settlements:?}"
    );
    assert!(desire(&reply, "win-a").floating);
    for win in ["win-a", "win-b"] {
        assert_eq!(
            desire(&reply, win).allocation,
            desire(&bootstrap_reply, win).allocation,
            "{win} keeps geometry"
        );
    }
}

#[test]
fn move_after_unfloat_overlay_controls_refuse_without_moving() {
    for (tag, fullscreen, maximized, token) in [
        ("fullscreen", true, false, "move-refused-fullscreen"),
        ("maximized", false, true, "move-maximize-clear"),
    ] {
        let mut overlay_engine = engine();
        accepted(
            &mut overlay_engine,
            &report(1, pair(false), None, None, None),
            &[],
        );
        let (reply, _) = accepted(
            &mut overlay_engine,
            &report(2, pair(false), Some(10), Some(toggle()), None),
            &[],
        );
        assert!(desire(&reply, "win-a").floating, "{tag} seed floats");
        let (unfloat_reply, _) = accepted(
            &mut overlay_engine,
            &report(3, pair(false), Some(11), Some(toggle()), None),
            &[],
        );
        assert!(
            !desire(&unfloat_reply, "win-a").floating,
            "{tag} seed unfloats"
        );
        let mut overlay_fact = fact("win-a", "out-a", 0);
        overlay_fact.fullscreen = Some(fullscreen);
        overlay_fact.maximized = Some(maximized);
        let (reply, settlements) = accepted(
            &mut overlay_engine,
            &report(
                4,
                vec![overlay_fact, fact("win-b", "out-a", 100)],
                Some(12),
                Some(move_a(Direction::Right)),
                None,
            ),
            &[],
        );
        assert_eq!(
            outcome_str(&settlements[0].disposition),
            Some(token),
            "{tag}: {settlements:?}"
        );
        assert!(!desire(&reply, "win-a").floating, "{tag} stays tiled");
        for win in ["win-a", "win-b"] {
            assert_eq!(
                desire(&reply, win).allocation,
                desire(&unfloat_reply, win).allocation,
                "{tag} {win} keeps geometry"
            );
        }
    }
}
