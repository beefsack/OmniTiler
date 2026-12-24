//! Core-owned frame policy tests (stage 3a): clamp suppression/rearm,
//! transient retry/backoff over deterministic reported time, DPI
//! invalidation, unreadable/minimized/unknown evidence, and close/
//! replacement pruning. Pure policy plus engine publish behavior; no
//! adapter, transport, or clock.

use super::world_frames::{
    FRAME_BURST_MAX_ATTEMPTS, FrameMemory, consume_attempt, dpi_basis_changed, is_stale_replay,
    transient_backoff_ms,
};
use crate::directional::{OutputId, WindowId};
use crate::geometry::Rect;
use crate::world_engine::{WorldEngine, WorldOutcome};
use crate::world_report::{
    FrameAttempt, FrameSetter, HoldReason, PresentationIngressV4, PresentationRowV4,
    ScopeAuthority, ScreenReport, WORLD_CONTRACT_VERSION, WindowFact, WorldReportV4,
};

pub(crate) fn rect(x: i32, y: i32, w: i32, h: i32) -> Rect {
    Rect { x, y, w, h }
}

pub(crate) fn attempt_with_id(
    window: &str,
    target: Rect,
    setter: FrameSetter,
    readback: Option<Rect>,
    attempt_id: u64,
    attempt_ms: Option<u64>,
) -> FrameAttempt {
    FrameAttempt {
        window: WindowId(window.to_owned()),
        target,
        disposition: setter,
        readback,
        dpi_before: None,
        dpi_after: None,
        attempt_id,
        attempt_ms,
        purpose: crate::world_report::FramePurpose::Layout,
    }
}

pub(crate) fn attempt(
    window: &str,
    target: Rect,
    setter: FrameSetter,
    readback: Option<Rect>,
    ms: u64,
) -> FrameAttempt {
    attempt_with_id(
        window,
        target,
        setter,
        readback,
        ms,
        (ms != 0).then_some(ms),
    )
}

fn dpi_attempt(
    window: &str,
    target: Rect,
    readback: Option<Rect>,
    before: Option<u32>,
    after: Option<u32>,
    ms: u64,
) -> FrameAttempt {
    FrameAttempt {
        window: WindowId(window.to_owned()),
        target,
        disposition: FrameSetter::Accepted,
        readback,
        dpi_before: before,
        dpi_after: after,
        attempt_id: ms,
        attempt_ms: (ms != 0).then_some(ms),
        purpose: crate::world_report::FramePurpose::Layout,
    }
}

// Canonical drop-in helpers for the pure policy helpers: the raw wire row is
// normalized once into the closed typed evidence the policy now consumes.
fn canonical(raw: &FrameAttempt) -> crate::world_attempts::FrameAttemptEvidence {
    crate::world_attempts::frame_evidence(raw)
}

fn attempt_c(
    window: &str,
    target: Rect,
    setter: FrameSetter,
    readback: Option<Rect>,
    ms: u64,
) -> crate::world_attempts::FrameAttemptEvidence {
    canonical(&attempt(window, target, setter, readback, ms))
}

fn dpi_attempt_c(
    window: &str,
    target: Rect,
    readback: Option<Rect>,
    before: Option<u32>,
    after: Option<u32>,
    ms: u64,
) -> crate::world_attempts::FrameAttemptEvidence {
    canonical(&dpi_attempt(window, target, readback, before, after, ms))
}

// --- pure backoff shape ---

#[test]
fn transient_backoff_doubles_to_a_5s_cap() {
    assert_eq!(transient_backoff_ms(0), 500);
    assert_eq!(transient_backoff_ms(1), 1000);
    assert_eq!(transient_backoff_ms(2), 2000);
    assert_eq!(transient_backoff_ms(3), 4000);
    assert_eq!(transient_backoff_ms(4), 5000);
    assert_eq!(transient_backoff_ms(10), 5000);
}

#[test]
fn dpi_basis_changed_needs_both_sides_and_a_delta() {
    assert!(dpi_basis_changed(Some(96), Some(120)));
    assert!(!dpi_basis_changed(Some(120), Some(120)));
    assert!(!dpi_basis_changed(None, Some(120)));
    assert!(!dpi_basis_changed(Some(96), None));
    assert!(!dpi_basis_changed(None, None));
}

// --- pure clamp lane ---

#[test]
fn clamp_suppresses_identical_pair_and_rearms_on_change() {
    let desired = rect(0, 0, 800, 600);
    let observed = rect(0, 0, 700, 600);
    let memory = consume_attempt(
        None,
        &attempt_c("w1", desired, FrameSetter::Accepted, Some(observed), 100),
        Some(observed),
    )
    .expect("clamp records");
    assert!(memory.clamped);
    assert!(memory.suppressed(&desired, &observed, 9999));
    // Genuine desired or observation change re-arms immediately.
    assert!(!memory.suppressed(&rect(0, 0, 900, 600), &observed, 100));
    assert!(!memory.suppressed(&desired, &rect(0, 0, 710, 600), 100));
}

#[test]
fn mismatched_readback_with_changed_staged_fact_clears_without_clamp() {
    // Incident shape: an accepted write targeting the full tile reads back
    // the pre-write geometry, while the staged fact for the same report has
    // already moved to a genuinely different short frame. That write proves
    // nothing about the new pair, so it must not pin a stable clamp for it:
    // suppression clears and the next publish re-arms.
    let desired = rect(8, 52, 1012, 1092);
    let readback = rect(-262, 44, 948, 1020);
    let staged = rect(8, 52, 1012, 1036);
    assert!(
        consume_attempt(
            None,
            &attempt_c("w1", desired, FrameSetter::Accepted, Some(readback), 4318),
            Some(staged),
        )
        .is_none()
    );
    // A prior clamp for the old pair does not survive the changed evidence
    // either: the same unproven pairing clears instead of re-keying.
    let prior = consume_attempt(
        None,
        &attempt_c("w1", desired, FrameSetter::Accepted, Some(readback), 4318),
        Some(readback),
    )
    .expect("old-pair clamp records");
    assert!(prior.clamped);
    assert!(
        consume_attempt(
            Some(prior),
            &attempt_c("w1", desired, FrameSetter::Accepted, Some(readback), 4318),
            Some(staged),
        )
        .is_none()
    );
}

#[test]
fn exact_readback_clears_both_lanes() {
    let desired = rect(0, 0, 800, 600);
    let held = rect(0, 0, 700, 600);
    let clamped = consume_attempt(
        None,
        &attempt_c("w1", desired, FrameSetter::Accepted, Some(held), 100),
        Some(held),
    )
    .expect("clamp records");
    assert!(
        consume_attempt(
            Some(clamped),
            &attempt_c("w1", desired, FrameSetter::Accepted, Some(desired), 200),
            Some(desired),
        )
        .is_none()
    );
    // Exact arrival with no write behind it clears too.
    let transient = consume_attempt(
        None,
        &attempt_c("w1", desired, FrameSetter::Refused, Some(held), 100),
        Some(held),
    )
    .expect("transient records");
    assert!(
        consume_attempt(
            Some(transient),
            &attempt_c("w1", desired, FrameSetter::Refused, Some(desired), 200),
            Some(desired),
        )
        .is_none()
    );
}

// --- pure transient lane ---

#[test]
fn transient_backoff_uses_reported_time_and_rearms_on_change() {
    let desired = rect(0, 0, 800, 600);
    let observed = rect(0, 0, 700, 600);
    let first = consume_attempt(
        None,
        &attempt_c("w1", desired, FrameSetter::Refused, Some(observed), 1000),
        Some(observed),
    )
    .expect("transient records");
    assert!(!first.clamped);
    assert_eq!(first.failures, 0);
    // Inside the 500ms window: suppressed; after it: retry.
    assert!(first.suppressed(&desired, &observed, 1200));
    assert!(!first.suppressed(&desired, &observed, 1600));
    // Same-pair repeat doubles the backoff.
    let second = consume_attempt(
        Some(first),
        &attempt_c("w1", desired, FrameSetter::Threw, Some(observed), 1600),
        Some(observed),
    )
    .expect("transient repeats");
    assert_eq!(second.failures, 1);
    assert!(second.suppressed(&desired, &observed, 2000));
    assert!(!second.suppressed(&desired, &observed, 2700));
    // New intent re-arms immediately even inside backoff.
    assert!(!second.suppressed(&rect(0, 0, 900, 600), &observed, 1600));
    assert!(!second.suppressed(&desired, &rect(0, 0, 701, 600), 1600));
}

#[test]
fn transient_backoff_caps_and_never_pins() {
    let desired = rect(0, 0, 800, 600);
    let observed = rect(0, 0, 700, 600);
    let mut memory: Option<FrameMemory> = None;
    for round in 0..11 {
        memory = consume_attempt(
            memory,
            &attempt_c(
                "w1",
                desired,
                FrameSetter::Refused,
                Some(observed),
                1000 + round * 6000,
            ),
            Some(observed),
        );
    }
    let memory = memory.expect("transient records");
    assert_eq!(transient_backoff_ms(memory.failures), 5000);
    let last = memory.last_ms;
    assert!(memory.suppressed(&desired, &observed, last + 4000));
    assert!(!memory.suppressed(&desired, &observed, last + 6000));
}

#[test]
fn stale_replay_guard_uses_ordered_attempt_id() {
    let desired = rect(0, 0, 800, 600);
    let held = rect(0, 0, 700, 600);
    let a = canonical(&attempt_with_id(
        "w1",
        desired,
        FrameSetter::Accepted,
        Some(held),
        10,
        Some(1000),
    ));
    let b = canonical(&attempt_with_id(
        "w1",
        desired,
        FrameSetter::Accepted,
        Some(held),
        11,
        Some(1000),
    ));
    // Same ID: stale replay.
    assert!(is_stale_replay(&a, &a));
    // Lower ID (A, B, replay A): stale regardless of facts or time.
    assert!(is_stale_replay(&b, &a));
    assert!(is_stale_replay(
        &b,
        &canonical(&attempt_with_id(
            "w1",
            rect(0, 0, 900, 600),
            FrameSetter::Refused,
            Some(held),
            9,
            Some(2000),
        )),
    ));
    // Higher ID with identical time and facts: distinct actuation, not stale.
    assert!(!is_stale_replay(&a, &b));
    // Clockless duplicate with same or lower ID: stale replay.
    let clockless_a = canonical(&attempt_with_id(
        "w1",
        desired,
        FrameSetter::Refused,
        Some(held),
        10,
        None,
    ));
    let clockless_b = canonical(&attempt_with_id(
        "w1",
        desired,
        FrameSetter::Refused,
        Some(held),
        11,
        None,
    ));
    assert!(is_stale_replay(&clockless_a, &clockless_a));
    assert!(is_stale_replay(&clockless_b, &clockless_a));
    assert!(!is_stale_replay(&clockless_a, &clockless_b));
}

#[test]
fn settle_frames_replay_watermark_handles_clockless_and_ordered_ids() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let first_reply = accepted(
        &mut engine,
        &report(
            1,
            vec![fact("w1", Some(rect(0, 0, 700, 600)))],
            vec![],
            vec![],
            1000,
            true,
        ),
    );
    let desired = first_reply.windows[0].effective_frame.expect("tiled frame");
    let held = rect(0, 0, 700, 600);
    let wid = WindowId("w1".to_owned());

    // Clockless A (id=1, attempt_ms=None) increments once and enters consumed_frames.
    let null_a = attempt_with_id("w1", desired, FrameSetter::Refused, Some(held), 1, None);
    accepted(
        &mut engine,
        &report(
            2,
            vec![fact("w1", Some(held))],
            vec![],
            vec![null_a.clone()],
            1100,
            true,
        ),
    );
    assert_eq!(
        engine
            .world
            .settlement
            .frames
            .get(&wid)
            .expect("mem")
            .failures,
        0
    );
    assert_eq!(
        engine
            .world
            .settlement
            .frame_bursts
            .get(&wid)
            .expect("burst")
            .attempts,
        1
    );
    assert!(engine.world.settlement.consumed_frames.contains_key(&wid));

    // Retry of clockless A (id=1) does not increment.
    accepted(
        &mut engine,
        &report(
            3,
            vec![fact("w1", Some(held))],
            vec![],
            vec![null_a.clone()],
            1150,
            true,
        ),
    );
    assert_eq!(
        engine
            .world
            .settlement
            .frames
            .get(&wid)
            .expect("mem")
            .failures,
        0
    );
    assert_eq!(
        engine
            .world
            .settlement
            .frame_bursts
            .get(&wid)
            .expect("burst")
            .attempts,
        1
    );

    // Distinct B (id=2, equal facts and null time) increments once.
    let null_b = attempt_with_id("w1", desired, FrameSetter::Refused, Some(held), 2, None);
    accepted(
        &mut engine,
        &report(
            4,
            vec![fact("w1", Some(held))],
            vec![],
            vec![null_b],
            1200,
            true,
        ),
    );
    assert_eq!(
        engine
            .world
            .settlement
            .frames
            .get(&wid)
            .expect("mem")
            .failures,
        1
    );
    assert_eq!(
        engine
            .world
            .settlement
            .frame_bursts
            .get(&wid)
            .expect("burst")
            .attempts,
        2
    );

    // Replay A (id=1) after B (id=2) does not increment.
    accepted(
        &mut engine,
        &report(
            5,
            vec![fact("w1", Some(held))],
            vec![],
            vec![null_a],
            1250,
            true,
        ),
    );
    assert_eq!(
        engine
            .world
            .settlement
            .frames
            .get(&wid)
            .expect("mem")
            .failures,
        1
    );
    assert_eq!(
        engine
            .world
            .settlement
            .frame_bursts
            .get(&wid)
            .expect("burst")
            .attempts,
        2
    );

    // Timed distinct IDs with equal time and facts both increment; replay of earlier ID does not.
    let timed_c = attempt_with_id(
        "w1",
        desired,
        FrameSetter::Refused,
        Some(held),
        3,
        Some(1300),
    );
    let timed_d = attempt_with_id(
        "w1",
        desired,
        FrameSetter::Refused,
        Some(held),
        4,
        Some(1300),
    );
    accepted(
        &mut engine,
        &report(
            6,
            vec![fact("w1", Some(held))],
            vec![],
            vec![timed_c.clone()],
            1300,
            true,
        ),
    );
    assert_eq!(
        engine
            .world
            .settlement
            .frames
            .get(&wid)
            .expect("mem")
            .failures,
        2
    );
    accepted(
        &mut engine,
        &report(
            7,
            vec![fact("w1", Some(held))],
            vec![],
            vec![timed_d],
            1300,
            true,
        ),
    );
    assert_eq!(
        engine
            .world
            .settlement
            .frames
            .get(&wid)
            .expect("mem")
            .failures,
        3
    );
    accepted(
        &mut engine,
        &report(
            8,
            vec![fact("w1", Some(held))],
            vec![],
            vec![timed_c],
            1300,
            true,
        ),
    );
    assert_eq!(
        engine
            .world
            .settlement
            .frames
            .get(&wid)
            .expect("mem")
            .failures,
        3
    );
}

#[test]
fn stale_redelivery_never_renews_backoff() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let first_reply = accepted(
        &mut engine,
        &report(
            1,
            vec![fact("w1", Some(rect(0, 0, 700, 600)))],
            vec![],
            vec![],
            1000,
            true,
        ),
    );
    let desired = first_reply.windows[0].effective_frame.expect("tiled frame");
    let observed = rect(0, 0, 700, 600);
    let wid = WindowId("w1".to_owned());
    let first = attempt_with_id(
        "w1",
        desired,
        FrameSetter::Refused,
        Some(observed),
        1,
        Some(1000),
    );
    let second = attempt_with_id(
        "w1",
        desired,
        FrameSetter::Refused,
        Some(observed),
        2,
        Some(1600),
    );
    accepted(
        &mut engine,
        &report(
            2,
            vec![fact("w1", Some(observed))],
            vec![],
            vec![first.clone()],
            1000,
            true,
        ),
    );
    accepted(
        &mut engine,
        &report(
            3,
            vec![fact("w1", Some(observed))],
            vec![],
            vec![second],
            1600,
            true,
        ),
    );
    let before_replay = engine
        .world
        .settlement
        .frames
        .get(&wid)
        .expect("records")
        .clone();
    assert_eq!(before_replay.failures, 1);
    assert_eq!(before_replay.last_ms, 1600);
    // The lost-ack redelivery of the first attempt changes nothing.
    accepted(
        &mut engine,
        &report(
            4,
            vec![fact("w1", Some(observed))],
            vec![],
            vec![first],
            1700,
            true,
        ),
    );
    let after_replay = engine
        .world
        .settlement
        .frames
        .get(&wid)
        .expect("entry survives");
    assert_eq!(*after_replay, before_replay);
}

#[test]
fn float_echo_fallback_survives_clockless_watermark_advance() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let source = rect(0, 0, 800, 600);
    let echo_rect = rect(0, 0, 720, 600);
    let other_rect = rect(0, 0, 640, 600);
    let wid = WindowId("w1".to_owned());
    accepted(
        &mut engine,
        &report(
            1,
            vec![fact("w1", Some(source))],
            vec![],
            vec![],
            1000,
            true,
        ),
    );
    // Report 2: timed accepted attempt T1 enters consumed_frames with timed_echo.
    let timed_t1 = attempt_with_id(
        "w1",
        echo_rect,
        FrameSetter::Accepted,
        Some(echo_rect),
        1,
        Some(1100),
    );
    accepted(
        &mut engine,
        &report(
            2,
            vec![fact("w1", Some(source))],
            vec![],
            vec![timed_t1],
            1100,
            true,
        ),
    );
    assert_eq!(
        engine
            .world
            .settlement
            .consumed_frames
            .get(&wid)
            .and_then(|w| w.timed_echo),
        Some(echo_rect)
    );

    // Report 3: clockless attempt N2 advances attempt_id but preserves timed_echo.
    let null_n2 = attempt_with_id(
        "w1",
        other_rect,
        FrameSetter::Accepted,
        Some(other_rect),
        2,
        None,
    );
    accepted(
        &mut engine,
        &report(
            3,
            vec![fact("w1", Some(source))],
            vec![],
            vec![null_n2],
            1200,
            true,
        ),
    );
    let watermark = engine
        .world
        .settlement
        .consumed_frames
        .get(&wid)
        .expect("watermark");
    assert_eq!(watermark.attempt_id, 2);
    assert_eq!(watermark.timed_echo, Some(echo_rect));

    // Stage a retained float target on w1 and observe echo_rect on a later report
    // with no fresh frame attempt: retained float is kept via timed self-echo fallback.
    engine
        .world
        .settlement
        .retained_floats
        .push(crate::world_settlement_state::RetainedFloat {
            operation_id: "op-float-1".to_owned(),
            command_seq: 1,
            window: wid.clone(),
            target: rect(100, 100, 500, 400),
            source: Some(source),
            output: OutputId("out-1".to_owned()),
            workspace: "1".to_owned(),
            pending: None,
        });
    accepted(
        &mut engine,
        &report(
            4,
            vec![fact("w1", Some(echo_rect))],
            vec![],
            vec![],
            1300,
            true,
        ),
    );
    assert_eq!(
        engine.world.settlement.retained_floats.len(),
        1,
        "timed self-echo fallback must survive clockless watermark advance"
    );

    // Fresh clockless attempt N3 matching current rect must still be non-proof (abandons as external).
    let null_n3 = attempt_with_id(
        "w1",
        other_rect,
        FrameSetter::Accepted,
        Some(other_rect),
        3,
        None,
    );
    accepted(
        &mut engine,
        &report(
            5,
            vec![fact("w1", Some(other_rect))],
            vec![],
            vec![null_n3],
            1400,
            true,
        ),
    );
    assert!(
        engine.world.settlement.retained_floats.is_empty(),
        "fresh clockless attempt must remain non-proof for float self-echo"
    );
}

#[test]
fn unknown_clock_never_suppresses_transient_but_keeps_clamp() {
    let desired = rect(0, 0, 800, 600);
    let observed = rect(0, 0, 700, 600);
    let transient = consume_attempt(
        None,
        &attempt_c("w1", desired, FrameSetter::Refused, Some(observed), 0),
        Some(observed),
    )
    .expect("records");
    assert!(!transient.suppressed(&desired, &observed, 0));
    assert!(!transient.suppressed(&desired, &observed, 9999));
    let clamped = consume_attempt(
        None,
        &attempt_c("w1", desired, FrameSetter::Accepted, Some(observed), 0),
        Some(observed),
    )
    .expect("records");
    assert!(clamped.suppressed(&desired, &observed, 0));
}

// --- evidence gates ---

#[test]
fn unreadable_evidence_records_nothing() {
    let desired = rect(0, 0, 800, 600);
    assert!(
        consume_attempt(
            None,
            &attempt_c("w1", desired, FrameSetter::Accepted, None, 100),
            None,
        )
        .is_none()
    );
    assert!(
        consume_attempt(
            None,
            &attempt_c("w1", desired, FrameSetter::Threw, None, 100),
            None,
        )
        .is_none()
    );
    // A throwing setter with a readable staged fact still keys the pair.
    let fact = Some(rect(0, 0, 700, 600));
    assert!(
        consume_attempt(
            None,
            &attempt_c("w1", desired, FrameSetter::Threw, None, 100),
            fact,
        )
        .is_some()
    );
}

#[test]
fn accepted_unreadable_proof_retries_with_backoff() {
    // An accepted setter with unreadable post-write proof is a transient
    // keyed on the staged fact, never a permanent clamp: 500ms, then
    // 1000ms recovery, mirroring the refused lane.
    let desired = rect(0, 0, 800, 600);
    let observed = rect(0, 0, 700, 600);
    let first = consume_attempt(
        None,
        &attempt_c("w1", desired, FrameSetter::Accepted, None, 1000),
        Some(observed),
    )
    .expect("transient records");
    assert!(!first.clamped);
    assert_eq!(first.failures, 0);
    assert_eq!((first.desired, first.observed), (desired, observed));
    assert!(first.suppressed(&desired, &observed, 1200));
    assert!(!first.suppressed(&desired, &observed, 1600));
    let second = consume_attempt(
        Some(first),
        &attempt_c("w1", desired, FrameSetter::Accepted, None, 1600),
        Some(observed),
    )
    .expect("transient repeats");
    assert!(!second.clamped);
    assert_eq!(second.failures, 1);
    assert!(second.suppressed(&desired, &observed, 2000));
    assert!(!second.suppressed(&desired, &observed, 2700));
}

#[test]
fn resolved_exact_observation_clears() {
    // The staged fact resolves an unreadable post-write proof exactly
    // like a readable one: observed equal to target clears both lanes,
    // including pre-existing clamp memory.
    let desired = rect(0, 0, 800, 600);
    let held = rect(0, 0, 700, 600);
    assert!(
        consume_attempt(
            None,
            &attempt_c("w1", desired, FrameSetter::Accepted, None, 100),
            Some(desired),
        )
        .is_none()
    );
    let clamped = consume_attempt(
        None,
        &attempt_c("w1", desired, FrameSetter::Accepted, Some(held), 100),
        Some(held),
    )
    .expect("clamp records");
    assert!(
        consume_attempt(
            Some(clamped),
            &attempt_c("w1", desired, FrameSetter::Refused, None, 200),
            Some(desired),
        )
        .is_none()
    );
}

#[test]
fn changed_dpi_never_becomes_a_stable_clamp() {
    let desired = rect(8, 8, 2544, 1364);
    let readback = rect(1, 8, 2558, 1371);
    assert!(
        consume_attempt(
            None,
            &dpi_attempt_c("w1", desired, Some(readback), Some(96), Some(120), 100),
            Some(readback),
        )
        .is_none()
    );
    // Unreadable DPI on either side keeps the stable lane.
    assert!(
        consume_attempt(
            None,
            &dpi_attempt_c("w1", desired, Some(readback), None, Some(120), 100),
            Some(readback),
        )
        .expect("stable lane")
        .clamped
    );
    // Changed DPI stays exempt even with unreadable proof: records
    // nothing, never a stable clamp and never a transient keyed on a
    // stale-basis fact; the next tick retries under fresh state.
    assert!(
        consume_attempt(
            None,
            &dpi_attempt_c("w1", desired, None, Some(96), Some(120), 100),
            Some(readback),
        )
        .is_none()
    );
}

// --- engine publish behavior ---

pub(crate) fn screen() -> ScreenReport {
    ScreenReport {
        output: OutputId("out-a".to_owned()),
        full_rect: Some(rect(0, 0, 800, 600)),
        work_area: Some(rect(0, 0, 800, 560)),
        complete: true,
        scale: 1.0,
        identity: crate::world_report::OutputIdentity::unknown(),
    }
}

pub(crate) fn fact(window: &str, frame: Option<Rect>) -> WindowFact {
    WindowFact {
        window: WindowId(window.to_owned()),
        output: Some(OutputId("out-a".to_owned())),
        rect: frame,
        fullscreen: Some(false),
        maximized: Some(false),
        sticky: Some(false),
        hints: Some(crate::size_hints::WindowSizeHints::none()),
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

pub(crate) fn minimized_fact(window: &str) -> WindowFact {
    WindowFact {
        minimized: Some(true),
        ..fact(window, None)
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn report_with_screens(
    request_seq: u64,
    screens: Vec<ScreenReport>,
    windows: Vec<WindowFact>,
    closed: Vec<&str>,
    frames: Vec<FrameAttempt>,
    monotonic_ms: u64,
    inventory_complete: bool,
) -> WorldReportV4 {
    WorldReportV4 {
        contract_version: WORLD_CONTRACT_VERSION,
        adapter_incarnation: "adapter-1".to_owned(),
        core_generation: "gen-1".to_owned(),
        observation_seq: request_seq,
        request_seq,
        request_id: format!("req-{request_seq}"),
        command_seq: None,
        command: None,
        screens,
        held_screens: Vec::new(),
        windows,
        held_windows: Vec::new(),
        closed: closed
            .into_iter()
            .map(|id| WindowId(id.to_owned()))
            .collect(),
        native: vec![],
        held_native: Vec::new(),
        cursor: None,
        cursor_hit: None,
        focused_global: String::new(),
        foreground_known: false,
        action_foreground: None,
        action_cached: None,
        action_outputs: Vec::new(),
        primary_output: None,
        inventory_complete,
        gesture_barrier: false,
        gesture: None,
        monotonic_ms,
        frames,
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

#[allow(clippy::too_many_arguments)]
fn report(
    request_seq: u64,
    windows: Vec<WindowFact>,
    closed: Vec<&str>,
    frames: Vec<FrameAttempt>,
    monotonic_ms: u64,
    inventory_complete: bool,
) -> WorldReportV4 {
    report_with_screens(
        request_seq,
        vec![screen()],
        windows,
        closed,
        frames,
        monotonic_ms,
        inventory_complete,
    )
}

pub(crate) fn accepted(
    engine: &mut WorldEngine,
    report: &WorldReportV4,
) -> crate::world_report::WorldReplyV4 {
    match engine.handle_report(report, &[]).0 {
        WorldOutcome::Accepted(reply) => reply,
        other => panic!("expected accepted, got {other:?}"),
    }
}

fn rebind(engine: &mut WorldEngine, adapter: &str) {
    let handshake = engine.handshake(&crate::connection::HandshakeRequest {
        adapter: adapter.to_owned(),
        request: "reconnect-1".to_owned(),
        application_identity: crate::connection::ApplicationIdentity {
            app_id: None,
            executable: None,
            process_id: None,
        },
        capabilities: crate::connection::HostCapabilities::without_native_identity(),
    });
    let generation = handshake.generation.expect("rebound generation");
    let settings = engine
        .handle_settings(&crate::connection::SettingsRequest {
            adapter: adapter.to_owned(),
            generation,
            request: "settings-1".to_owned(),
            revision: 0,
            values: Vec::new(),
        })
        .expect("initial settings");
    assert_eq!(settings.status, crate::connection::SettingsStatus::Accepted);
}

pub(crate) fn frame_row(
    reply: &crate::world_report::WorldReplyV4,
    window: &str,
) -> crate::world_report::WindowDesire {
    reply
        .windows
        .iter()
        .find(|row| row.lifetime.0 == window)
        .unwrap_or_else(|| panic!("no row for {window}"))
        .clone()
}

#[test]
fn engine_suppresses_stable_clamp_and_clears_on_exact_match() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let first = accepted(
        &mut engine,
        &report(
            1,
            vec![fact("w1", Some(rect(0, 0, 40, 90)))],
            vec![],
            vec![],
            0,
            true,
        ),
    );
    let desired = frame_row(&first, "w1")
        .effective_frame
        .expect("tiled desired");
    let observed = Rect {
        x: desired.x,
        y: desired.y,
        w: desired.w - 100,
        h: desired.h,
    };
    // Mechanical clamp facts: accepted setter, stable mismatched readback.
    let second = accepted(
        &mut engine,
        &report(
            2,
            vec![fact("w1", Some(observed))],
            vec![],
            vec![attempt(
                "w1",
                desired,
                FrameSetter::Accepted,
                Some(observed),
                1000,
            )],
            1000,
            true,
        ),
    );
    assert_eq!(
        frame_row(&second, "w1").frame_authority,
        ScopeAuthority::Hold(HoldReason::ConstraintClamp)
    );
    // The corroborated clamp owns the unchanged pair with only one burst
    // attempt spent: the hold is authority, not an exhausted budget.
    let budget = engine
        .world
        .settlement
        .frame_bursts
        .get(&WindowId("w1".to_owned()))
        .expect("attempt spent budget")
        .attempts;
    assert!(
        budget < FRAME_BURST_MAX_ATTEMPTS,
        "the clamp, not an exhausted burst, must explain the hold"
    );
    assert!(
        engine
            .world
            .settlement
            .frames
            .get(&WindowId("w1".to_owned()))
            .is_some_and(|memory| memory.clamped),
        "the corroborated mismatch retains a clamp"
    );
    // The stable identical pair stays suppressed with no new attempt across
    // a >=500ms quiet gap. The burst budget remains below cap, so only the
    // clamp can explain the hold.
    let third = accepted(
        &mut engine,
        &report(
            3,
            vec![fact("w1", Some(observed))],
            vec![],
            vec![],
            2000,
            true,
        ),
    );
    assert_eq!(
        frame_row(&third, "w1").frame_authority,
        ScopeAuthority::Hold(HoldReason::ConstraintClamp)
    );
    assert_eq!(
        engine
            .world
            .settlement
            .frame_bursts
            .get(&WindowId("w1".to_owned()))
            .expect("budget retained")
            .attempts,
        budget,
        "a below-cap budget stays below cap across quiet"
    );
    assert!(
        engine
            .world
            .settlement
            .frames
            .get(&WindowId("w1".to_owned()))
            .is_some_and(|memory| memory.clamped),
        "the retained clamp explains the hold"
    );
    // Exact arrival clears: back to controlled with no memory.
    let fourth = accepted(
        &mut engine,
        &report(
            4,
            vec![fact("w1", Some(desired))],
            vec![],
            vec![],
            3000,
            true,
        ),
    );
    assert_eq!(
        frame_row(&fourth, "w1").frame_authority,
        ScopeAuthority::Controlled
    );
    assert!(engine.world.settlement.frames.is_empty());
}

#[test]
fn engine_rearms_when_staged_fact_changed_after_mismatched_readback() {
    // Incident mechanism through genuine reports: an accepted write against
    // the desired tile reads back the pre-write geometry, while the staged
    // fact in the same report is already a different short frame. Publish
    // must stay controlled (no stable clamp, no backoff), then converge on
    // exact arrival and still clamp a genuinely re-proven short pair.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let first = accepted(
        &mut engine,
        &report(
            1,
            vec![fact("w1", Some(rect(0, 0, 40, 90)))],
            vec![],
            vec![],
            0,
            true,
        ),
    );
    let desired = frame_row(&first, "w1")
        .effective_frame
        .expect("tiled desired");
    let stale = Rect {
        x: desired.x - 270,
        y: desired.y,
        w: desired.w - 64,
        h: desired.h - 72,
    };
    let short = Rect {
        x: desired.x,
        y: desired.y,
        w: desired.w,
        h: desired.h - 56,
    };
    // Same-report pairing of the stale proof with the changed staged fact:
    // no clamp, controlled publish, nothing learned.
    let second = accepted(
        &mut engine,
        &report(
            2,
            vec![fact("w1", Some(short))],
            vec![],
            vec![attempt(
                "w1",
                desired,
                FrameSetter::Accepted,
                Some(stale),
                1000,
            )],
            1000,
            true,
        ),
    );
    assert_eq!(
        frame_row(&second, "w1").frame_authority,
        ScopeAuthority::Controlled
    );
    assert!(engine.world.settlement.frames.is_empty());
    assert_eq!(learned_of(&engine, "w1"), (None, None));
    // A re-proven short pair (readback corroborates the staged fact) still
    // pins a real clamp without learning a shrinking floor.
    let third = accepted(
        &mut engine,
        &report(
            3,
            vec![fact("w1", Some(short))],
            vec![],
            vec![attempt(
                "w1",
                desired,
                FrameSetter::Accepted,
                Some(short),
                2000,
            )],
            2000,
            true,
        ),
    );
    assert_eq!(
        frame_row(&third, "w1").frame_authority,
        ScopeAuthority::Hold(HoldReason::ConstraintClamp)
    );
    assert_eq!(learned_of(&engine, "w1"), (None, None));
    // Exact arrival still converges and clears.
    let fourth = accepted(
        &mut engine,
        &report(
            4,
            vec![fact("w1", Some(desired))],
            vec![],
            vec![],
            3000,
            true,
        ),
    );
    assert_eq!(
        frame_row(&fourth, "w1").frame_authority,
        ScopeAuthority::Controlled
    );
    assert!(engine.world.settlement.frames.is_empty());
}

#[test]
fn engine_transient_retry_follows_reported_time() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let first = accepted(
        &mut engine,
        &report(
            1,
            vec![fact("w1", Some(rect(0, 0, 40, 90)))],
            vec![],
            vec![],
            0,
            true,
        ),
    );
    let desired = frame_row(&first, "w1")
        .effective_frame
        .expect("tiled desired");
    let observed = Rect {
        x: desired.x,
        y: desired.y,
        w: desired.w - 100,
        h: desired.h,
    };
    let refused = |ms: u64| attempt("w1", desired, FrameSetter::Refused, Some(observed), ms);
    let held = |reply: &crate::world_report::WorldReplyV4| {
        frame_row(reply, "w1").frame_authority == ScopeAuthority::Hold(HoldReason::ConstraintClamp)
    };
    // Failure at ms=1000: inside the 500ms backoff the desire holds.
    let second = accepted(
        &mut engine,
        &report(
            2,
            vec![fact("w1", Some(observed))],
            vec![],
            vec![refused(1000)],
            1000,
            true,
        ),
    );
    assert!(held(&second));
    let third = accepted(
        &mut engine,
        &report(
            3,
            vec![fact("w1", Some(observed))],
            vec![],
            vec![],
            1200,
            true,
        ),
    );
    assert!(held(&third));
    // Past the backoff the adapter may retry: controlled again.
    let fourth = accepted(
        &mut engine,
        &report(
            4,
            vec![fact("w1", Some(observed))],
            vec![],
            vec![],
            2000,
            true,
        ),
    );
    assert_eq!(
        frame_row(&fourth, "w1").frame_authority,
        ScopeAuthority::Controlled
    );
}

#[test]
fn engine_ignores_attempts_for_minimized_unknown_and_unreadable() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let first = accepted(
        &mut engine,
        &report(
            1,
            vec![fact("w1", Some(rect(0, 0, 40, 90)))],
            vec![],
            vec![],
            0,
            true,
        ),
    );
    let desired = frame_row(&first, "w1")
        .effective_frame
        .expect("tiled desired");
    let observed = Rect {
        x: desired.x,
        y: desired.y,
        w: desired.w - 100,
        h: desired.h,
    };
    // Minimized lifetimes record nothing.
    accepted(
        &mut engine,
        &report(
            2,
            vec![minimized_fact("w1")],
            vec![],
            vec![attempt(
                "w1",
                desired,
                FrameSetter::Accepted,
                Some(observed),
                1000,
            )],
            1000,
            true,
        ),
    );
    // Unknown lifetimes record nothing.
    accepted(
        &mut engine,
        &report(
            3,
            vec![fact("w1", Some(observed))],
            vec![],
            vec![attempt(
                "ghost",
                desired,
                FrameSetter::Accepted,
                Some(observed),
                1000,
            )],
            1000,
            true,
        ),
    );
    // Unreadable evidence records nothing.
    accepted(
        &mut engine,
        &report(
            4,
            vec![fact("w1", None)],
            vec![],
            vec![attempt("w1", desired, FrameSetter::Threw, None, 1000)],
            1000,
            false,
        ),
    );
    assert!(engine.world.settlement.frames.is_empty());
}

#[test]
fn engine_changed_dpi_never_suppresses_and_close_prunes() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let first = accepted(
        &mut engine,
        &report(
            1,
            vec![fact("w1", Some(rect(0, 0, 40, 90)))],
            vec![],
            vec![],
            0,
            true,
        ),
    );
    let desired = frame_row(&first, "w1")
        .effective_frame
        .expect("tiled desired");
    let observed = Rect {
        x: desired.x,
        y: desired.y,
        w: desired.w - 100,
        h: desired.h,
    };
    // Invalidated placement: the desire stays controlled for retry.
    let second = accepted(
        &mut engine,
        &report(
            2,
            vec![fact("w1", Some(observed))],
            vec![],
            vec![dpi_attempt(
                "w1",
                desired,
                Some(observed),
                Some(96),
                Some(120),
                1000,
            )],
            1000,
            true,
        ),
    );
    assert_eq!(
        frame_row(&second, "w1").frame_authority,
        ScopeAuthority::Controlled
    );
    assert!(engine.world.settlement.frames.is_empty());
    // A stable clamp records, then the explicit close prunes it.
    accepted(
        &mut engine,
        &report(
            3,
            vec![fact("w1", Some(observed))],
            vec![],
            vec![attempt(
                "w1",
                desired,
                FrameSetter::Accepted,
                Some(observed),
                2000,
            )],
            2000,
            true,
        ),
    );
    assert_eq!(engine.world.settlement.frames.len(), 1);
    accepted(
        &mut engine,
        &report(4, vec![], vec!["w1"], vec![], 3000, true),
    );
    assert!(engine.world.settlement.frames.is_empty());
}

#[test]
fn engine_replacement_lifetime_does_not_inherit_suppression() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let first = accepted(
        &mut engine,
        &report(
            1,
            vec![fact("w1", Some(rect(0, 0, 40, 90)))],
            vec![],
            vec![],
            0,
            true,
        ),
    );
    let desired = frame_row(&first, "w1")
        .effective_frame
        .expect("tiled desired");
    let observed = Rect {
        x: desired.x,
        y: desired.y,
        w: desired.w - 100,
        h: desired.h,
    };
    accepted(
        &mut engine,
        &report(
            2,
            vec![fact("w1", Some(observed))],
            vec![],
            vec![attempt(
                "w1",
                desired,
                FrameSetter::Accepted,
                Some(observed),
                1000,
            )],
            1000,
            true,
        ),
    );
    assert_eq!(engine.world.settlement.frames.len(), 1);
    // A replacement lifetime with the same observed frame is fresh: its own
    // pair was never recorded, so it stays controlled (never inherits w1's
    // suppression even though the observed rectangles coincide).
    let next = accepted(
        &mut engine,
        &report(
            3,
            vec![fact("w1", Some(observed)), fact("w2", Some(observed))],
            vec![],
            vec![],
            2000,
            true,
        ),
    );
    let w2 = frame_row(&next, "w2");
    assert!(w2.effective_frame.is_some());
    assert_eq!(w2.frame_authority, ScopeAuthority::Controlled);
}

#[test]
fn engine_withholds_float_token_while_suppressed() {
    use crate::boundary::CoreCommand;
    use crate::world_report::WorldCommand;
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    accepted(
        &mut engine,
        &report(
            1,
            vec![fact("w1", Some(rect(0, 0, 40, 90)))],
            vec![],
            vec![],
            0,
            true,
        ),
    );
    let target = rect(600, 400, 150, 120);
    let mut floated = report(
        2,
        vec![fact("w1", Some(rect(0, 0, 40, 90)))],
        vec![],
        vec![],
        0,
        true,
    );
    floated.command_seq = Some(9);
    floated.command = Some(WorldCommand::Operation(CoreCommand::ToggleFloat {
        window: crate::directional::WindowSubject::Window(crate::directional::WindowId(
            "w1".to_owned(),
        )),
        float_rect: Some(target),
    }));
    floated.request_id = "req-2".to_owned();
    let placed = accepted(&mut engine, &floated);
    let row = frame_row(&placed, "w1");
    assert!(row.floating);
    assert_eq!(row.frame_operation.as_deref(), Some("op-9"));
    assert_eq!(row.effective_frame, Some(target));
    // A clamping placement attempt withholds the token while the retained
    // target stays outstanding: same core owner as tiled rows.
    let mut floating_fact = fact("w1", Some(rect(0, 0, 40, 90)));
    floating_fact.transient = Some(true);
    let suppressed = accepted(
        &mut engine,
        &report(
            3,
            vec![floating_fact.clone()],
            vec![],
            vec![attempt(
                "w1",
                target,
                FrameSetter::Accepted,
                Some(rect(0, 0, 40, 90)),
                1000,
            )],
            1000,
            true,
        ),
    );
    let row = frame_row(&suppressed, "w1");
    assert!(row.floating);
    assert_eq!(row.frame_operation, None);
    assert_eq!(row.effective_frame, Some(target));
    assert_eq!(engine.world.settlement.retained_floats.len(), 1);
    // Ordinary attempts never mint a token: only the explicit one-shot
    // operation authorizes float geometry.
    let again = accepted(
        &mut engine,
        &report(4, vec![floating_fact], vec![], vec![], 2000, true),
    );
    let row = frame_row(&again, "w1");
    assert_eq!(row.frame_operation, None);
    assert_eq!(engine.world.settlement.retained_floats.len(), 1);
}

#[test]
fn frame_report_validation_bounds_shape() {
    use crate::world_report_v4_checks::validate_report_v4_reason as validate_report_reason;
    let mut base = report(
        1,
        vec![fact("w1", Some(rect(0, 0, 40, 90)))],
        vec![],
        vec![],
        0,
        true,
    );
    assert!(validate_report_reason(&base).is_none());
    base.frames.push(attempt(
        "w1",
        rect(0, 0, 800, 560),
        FrameSetter::Accepted,
        Some(rect(0, 0, 700, 560)),
        10,
    ));
    assert!(validate_report_reason(&base).is_none());
    base.frames.push(attempt(
        "w1",
        rect(0, 0, 800, 560),
        FrameSetter::Refused,
        Some(rect(0, 0, 700, 560)),
        11,
    ));
    assert_eq!(validate_report_reason(&base), Some("duplicate-frame"));
}

#[test]
fn exact_clear_then_complete_absence_prunes_consumed_watermark() {
    // Exact observation clears suppression memory but the consumed
    // watermark survives (redelivery protection). A later complete
    // absence without explicit close must still prune the watermark —
    // `reconcile_members` drops complete-inventory absences — rather
    // than leaking it keyed on a dead lifetime.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let first = accepted(
        &mut engine,
        &report(
            1,
            vec![fact("w1", Some(rect(0, 0, 40, 90)))],
            vec![],
            vec![],
            0,
            true,
        ),
    );
    let desired = frame_row(&first, "w1")
        .effective_frame
        .expect("tiled desired");
    let drifted = Rect {
        x: desired.x,
        y: desired.y,
        w: desired.w - 100,
        h: desired.h,
    };
    accepted(
        &mut engine,
        &report(
            2,
            vec![fact("w1", Some(drifted))],
            vec![],
            vec![attempt(
                "w1",
                desired,
                FrameSetter::Accepted,
                Some(drifted),
                1000,
            )],
            1000,
            true,
        ),
    );
    assert_eq!(engine.world.settlement.frames.len(), 1);
    accepted(
        &mut engine,
        &report(
            3,
            vec![fact("w1", Some(desired))],
            vec![],
            vec![],
            2000,
            true,
        ),
    );
    assert!(engine.world.settlement.frames.is_empty());
    assert_eq!(engine.world.settlement.consumed_frames.len(), 1);
    // Complete absence without explicit close. Membership still holds w1
    // through this report's settle (reconcile runs later in the
    // pipeline), so the watermark legitimately survives one more turn —
    // same lag as suppression memory itself.
    accepted(&mut engine, &report(4, vec![], vec![], vec![], 3000, true));
    assert_eq!(engine.world.settlement.consumed_frames.len(), 1);
    // Absence is now complete in membership too: both maps prune.
    accepted(&mut engine, &report(5, vec![], vec![], vec![], 4000, true));
    assert!(engine.world.settlement.frames.is_empty());
    assert!(engine.world.settlement.consumed_frames.is_empty());
}

#[test]
fn replayed_attempt_after_exact_clear_does_not_resurrect_clamp() {
    // Accepted stable clamp at ms=1000 for (D, R); an exact observation
    // clears the lane; re-observing R while redelivering the SAME old
    // attempt (lost-ack replay) must not re-insert the clamp: the reply
    // stays controlled so the fresh deviation may reapply.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let first = accepted(
        &mut engine,
        &report(
            1,
            vec![fact("w1", Some(rect(0, 0, 40, 90)))],
            vec![],
            vec![],
            0,
            true,
        ),
    );
    let desired = frame_row(&first, "w1")
        .effective_frame
        .expect("tiled desired");
    let drifted = Rect {
        x: desired.x,
        y: desired.y,
        w: desired.w - 100,
        h: desired.h,
    };
    let old_attempt = attempt("w1", desired, FrameSetter::Accepted, Some(drifted), 1000);
    let clamped = accepted(
        &mut engine,
        &report(
            2,
            vec![fact("w1", Some(drifted))],
            vec![],
            vec![old_attempt.clone()],
            1000,
            true,
        ),
    );
    assert_eq!(
        frame_row(&clamped, "w1").frame_authority,
        ScopeAuthority::Hold(HoldReason::ConstraintClamp)
    );
    // Exact observation clears the lane.
    let cleared = accepted(
        &mut engine,
        &report(
            3,
            vec![fact("w1", Some(desired))],
            vec![],
            vec![],
            2000,
            true,
        ),
    );
    assert_eq!(
        frame_row(&cleared, "w1").frame_authority,
        ScopeAuthority::Controlled
    );
    assert!(engine.world.settlement.frames.is_empty());
    // New drift back to R with the redelivered old attempt: no stale
    // suppression, memory stays empty until a fresh attempt arrives.
    let replayed = accepted(
        &mut engine,
        &report(
            4,
            vec![fact("w1", Some(drifted))],
            vec![],
            vec![old_attempt],
            3000,
            true,
        ),
    );
    assert_eq!(
        frame_row(&replayed, "w1").frame_authority,
        ScopeAuthority::Controlled
    );
    assert!(engine.world.settlement.frames.is_empty());
}

#[test]
fn stale_pair_redelivery_does_not_clobber_newer_authority() {
    // A newer different-pair attempt consumed at ms=2000 establishes the
    // live authority; redelivering the older (D, R) attempt from ms=1000
    // must leave that authority intact.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let first = accepted(
        &mut engine,
        &report(
            1,
            vec![fact("w1", Some(rect(0, 0, 40, 90)))],
            vec![],
            vec![],
            0,
            true,
        ),
    );
    let desired = frame_row(&first, "w1")
        .effective_frame
        .expect("tiled desired");
    let drifted = Rect {
        x: desired.x,
        y: desired.y,
        w: desired.w - 100,
        h: desired.h,
    };
    let further = Rect {
        x: desired.x,
        y: desired.y,
        w: desired.w - 50,
        h: desired.h,
    };
    accepted(
        &mut engine,
        &report(
            2,
            vec![fact("w1", Some(drifted))],
            vec![],
            vec![attempt(
                "w1",
                desired,
                FrameSetter::Accepted,
                Some(drifted),
                1000,
            )],
            1000,
            true,
        ),
    );
    // Newer drift to a different observed rect, consumed at ms=2000.
    accepted(
        &mut engine,
        &report(
            3,
            vec![fact("w1", Some(further))],
            vec![],
            vec![attempt(
                "w1",
                desired,
                FrameSetter::Accepted,
                Some(further),
                2000,
            )],
            2000,
            true,
        ),
    );
    let live = engine
        .world
        .settlement
        .frames
        .get(&WindowId("w1".to_owned()))
        .expect("live");
    assert_eq!((live.desired, live.observed), (desired, further));
    // Redeliver the older pair: authority must not clobber.
    let held = accepted(
        &mut engine,
        &report(
            4,
            vec![fact("w1", Some(further))],
            vec![],
            vec![attempt(
                "w1",
                desired,
                FrameSetter::Accepted,
                Some(drifted),
                1000,
            )],
            3000,
            true,
        ),
    );
    let live = engine
        .world
        .settlement
        .frames
        .get(&WindowId("w1".to_owned()))
        .expect("live");
    assert_eq!((live.desired, live.observed), (desired, further));
    assert_eq!(
        frame_row(&held, "w1").frame_authority,
        ScopeAuthority::Hold(HoldReason::ConstraintClamp)
    );
}

// --- stage 3b learned minima ---

pub(crate) fn two_facts() -> Vec<WindowFact> {
    vec![
        fact("w1", Some(rect(0, 0, 40, 90))),
        fact("w2", Some(rect(0, 0, 40, 90))),
    ]
}

pub(crate) fn learned_of(engine: &WorldEngine, window: &str) -> (Option<i32>, Option<i32>) {
    engine
        .world
        .settlement
        .learned_mins
        .get(&WindowId(window.to_owned()))
        .map(|learned| (learned.min_w, learned.min_h))
        .unwrap_or((None, None))
}

#[test]
fn learned_growth_changes_target_layout_and_converges() {
    use super::world_frames::learnable_growth;
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let first = accepted(
        &mut engine,
        &report(1, two_facts(), vec![], vec![], 0, true),
    );
    let baseline = frame_row(&first, "w1").effective_frame.expect("tiled");
    let baseline_w2 = frame_row(&first, "w2").effective_frame.expect("tiled");
    assert_eq!(baseline.w, baseline_w2.w);
    // Stable accepted width growth at the same origin. Height is already
    // full-bleed (560), so only the width axis can change this layout; the
    // both-axes shape is pinned by the pure `learnable_growth` unit and the
    // overflow test below.
    let grown = Rect {
        x: baseline.x,
        y: baseline.y,
        w: baseline.w + 120,
        h: baseline.h,
    };
    assert_eq!(learnable_growth(&baseline, &grown), (Some(grown.w), None));
    let second = accepted(
        &mut engine,
        &report(
            2,
            vec![fact("w1", Some(grown)), fact("w2", Some(baseline_w2))],
            vec![],
            vec![attempt(
                "w1",
                baseline,
                FrameSetter::Accepted,
                Some(grown),
                1000,
            )],
            1000,
            true,
        ),
    );
    // Persistent constraint learned, feeding the real layout path.
    assert_eq!(learned_of(&engine, "w1"), (Some(grown.w), None));
    let next = frame_row(&second, "w1").effective_frame.expect("tiled");
    assert!(
        next.w >= grown.w && next.h == grown.h,
        "learned bound grows target {baseline:?} -> {next:?} covering {grown:?}"
    );
    assert!(
        next.w > baseline.w,
        "target layout actually changes, not only suppression"
    );
    // Converge: observe the new target exactly; suppression clears but the
    // learned bound persists for the next layout.
    let converged_w2 = frame_row(&second, "w2").effective_frame.expect("tiled");
    let third = accepted(
        &mut engine,
        &report(
            3,
            vec![fact("w1", Some(next)), fact("w2", Some(converged_w2))],
            vec![],
            vec![],
            2000,
            true,
        ),
    );
    assert_eq!(
        frame_row(&third, "w1").frame_authority,
        ScopeAuthority::Controlled
    );
    assert!(engine.world.settlement.frames.is_empty());
    assert_eq!(learned_of(&engine, "w1"), (Some(grown.w), None));
}

#[test]
fn learned_async_clamp_with_exact_readback_still_converges() {
    // Production shape from dogfooding: a small tiled window (heavily tiled
    // workspace) reports an exact synchronous readback, then settles
    // asynchronously at a larger stable size. The staged fact is the later
    // stable observation and owns the pair; the exact readback proves the
    // write landed, so it clears pair suppression instead of pinning the
    // mismatch, while the stable growth still proves a floor.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let first = accepted(
        &mut engine,
        &report(1, two_facts(), vec![], vec![], 0, true),
    );
    let baseline = frame_row(&first, "w1").effective_frame.expect("tiled");
    let baseline_w2 = frame_row(&first, "w2").effective_frame.expect("tiled");
    let grown = Rect {
        x: baseline.x,
        y: baseline.y,
        w: baseline.w + 120,
        h: baseline.h,
    };
    let second = accepted(
        &mut engine,
        &report(
            2,
            vec![fact("w1", Some(grown)), fact("w2", Some(baseline_w2))],
            vec![],
            vec![attempt(
                "w1",
                baseline,
                FrameSetter::Accepted,
                Some(baseline),
                1000,
            )],
            1000,
            true,
        ),
    );
    // The exact readback clears pair suppression rather than pinning the
    // later mismatch; the stable growth still learns and grows the target.
    assert_eq!(learned_of(&engine, "w1"), (Some(grown.w), None));
    assert!(engine.world.settlement.frames.is_empty());
    let next = frame_row(&second, "w1").effective_frame.expect("tiled");
    assert!(
        next.w >= grown.w,
        "learned bound grows target {baseline:?} -> {next:?} covering {grown:?}"
    );
    // Eventual no-rewrites: observing the grown target exactly clears
    // suppression while the learned floor persists.
    let converged_w2 = frame_row(&second, "w2").effective_frame.expect("tiled");
    let third = accepted(
        &mut engine,
        &report(
            3,
            vec![fact("w1", Some(next)), fact("w2", Some(converged_w2))],
            vec![],
            vec![],
            2000,
            true,
        ),
    );
    assert_eq!(
        frame_row(&third, "w1").frame_authority,
        ScopeAuthority::Controlled
    );
    assert!(engine.world.settlement.frames.is_empty());
    assert_eq!(learned_of(&engine, "w1"), (Some(grown.w), None));
}

#[test]
fn learned_async_clamp_heavy_layout_converges_without_rewrites() {
    // Heavily tiled production shape (ten managed windows in the dogfood
    // log, six tiled on one output with small tiles): the async growth
    // still learns the floor and the next layout stops rewriting.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let facts: Vec<WindowFact> = (1..=6)
        .map(|i| fact(&format!("w{i}"), Some(rect(0, 0, 40, 90))))
        .collect();
    let first = accepted(&mut engine, &report(1, facts, vec![], vec![], 0, true));
    let baseline = frame_row(&first, "w1").effective_frame.expect("tiled");
    assert!(
        baseline.w < 400 && baseline.h < 560,
        "heavy layout tiles small: {baseline:?}"
    );
    let grown = Rect {
        x: baseline.x,
        y: baseline.y,
        w: baseline.w + 60,
        h: baseline.h,
    };
    let second_facts: Vec<WindowFact> = (1..=6)
        .map(|i| {
            let name = format!("w{i}");
            let frame = if name == "w1" {
                Some(grown)
            } else {
                frame_row(&first, &name).effective_frame
            };
            fact(&name, frame)
        })
        .collect();
    let second = accepted(
        &mut engine,
        &report(
            2,
            second_facts,
            vec![],
            vec![attempt(
                "w1",
                baseline,
                FrameSetter::Accepted,
                Some(baseline),
                1000,
            )],
            1000,
            true,
        ),
    );
    assert_eq!(learned_of(&engine, "w1"), (Some(grown.w), None));
    let next = frame_row(&second, "w1").effective_frame.expect("tiled");
    assert!(
        next.w >= grown.w,
        "heavy layout grows target {baseline:?} -> {next:?} covering {grown:?}"
    );
    let third_facts: Vec<WindowFact> = (1..=6)
        .map(|i| {
            let name = format!("w{i}");
            fact(&name, frame_row(&second, &name).effective_frame)
        })
        .collect();
    let third = accepted(
        &mut engine,
        &report(3, third_facts, vec![], vec![], 2000, true),
    );
    assert_eq!(
        frame_row(&third, "w1").frame_authority,
        ScopeAuthority::Controlled
    );
    assert!(engine.world.settlement.frames.is_empty());
    assert_eq!(learned_of(&engine, "w1"), (Some(grown.w), None));
}

#[test]
fn learned_async_overconstrained_pair_holds_under_burst_not_permanent_clamp() {
    // Impossible fit: both windows prove floors whose sum overflows the
    // 800-wide work area. The allocator keeps proportional targets, so the
    // learned floors cannot change the layout. Exact readbacks prove the
    // writes landed, so the repeated stable mismatches are anti-fought by
    // the burst budget, not a permanent clamp; proven quiet re-arms it.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let first = accepted(
        &mut engine,
        &report(1, two_facts(), vec![], vec![], 0, true),
    );
    let baseline = frame_row(&first, "w1").effective_frame.expect("tiled");
    let baseline_w2 = frame_row(&first, "w2").effective_frame.expect("tiled");
    let grown1 = Rect {
        x: baseline.x,
        y: baseline.y,
        w: baseline.w + 120,
        h: baseline.h,
    };
    let grown2 = Rect {
        x: baseline_w2.x,
        y: baseline_w2.y,
        w: baseline_w2.w + 120,
        h: baseline_w2.h,
    };
    assert!(
        grown1.w + grown2.w > 800,
        "floors overflow the work area: {} + {}",
        grown1.w,
        grown2.w
    );
    // Exact synchronous readbacks with later stable larger facts on both.
    let second = accepted(
        &mut engine,
        &report(
            2,
            vec![fact("w1", Some(grown1)), fact("w2", Some(grown2))],
            vec![],
            vec![
                attempt("w1", baseline, FrameSetter::Accepted, Some(baseline), 1000),
                attempt(
                    "w2",
                    baseline_w2,
                    FrameSetter::Accepted,
                    Some(baseline_w2),
                    1000,
                ),
            ],
            1000,
            true,
        ),
    );
    assert_eq!(learned_of(&engine, "w1"), (Some(grown1.w), None));
    assert_eq!(learned_of(&engine, "w2"), (Some(grown2.w), None));
    assert!(
        engine.world.settlement.frames.is_empty(),
        "exact readbacks leave no permanent clamp"
    );
    let target1 = frame_row(&second, "w1").effective_frame.expect("tiled");
    let target2 = frame_row(&second, "w2").effective_frame.expect("tiled");
    // Re-observe the same stable facts with fresh exact-readback attempts:
    // the second consumed attempt spends each burst budget.
    let third = accepted(
        &mut engine,
        &report(
            3,
            vec![fact("w1", Some(grown1)), fact("w2", Some(grown2))],
            vec![],
            vec![
                attempt("w1", baseline, FrameSetter::Accepted, Some(baseline), 1100),
                attempt(
                    "w2",
                    baseline_w2,
                    FrameSetter::Accepted,
                    Some(baseline_w2),
                    1100,
                ),
            ],
            1100,
            true,
        ),
    );
    // Targets stay stable and the burst budget holds the unchanged pairs.
    assert_eq!(
        frame_row(&third, "w1").effective_frame.expect("tiled"),
        target1
    );
    assert_eq!(
        frame_row(&third, "w2").effective_frame.expect("tiled"),
        target2
    );
    for window in ["w1", "w2"] {
        assert_eq!(
            frame_row(&third, window).frame_authority,
            ScopeAuthority::Hold(HoldReason::ConstraintClamp),
            "{window} holds its unchanged overconstrained pair"
        );
        assert_eq!(
            engine
                .world
                .settlement
                .frame_bursts
                .get(&WindowId(window.to_owned()))
                .expect("budget spent")
                .attempts,
            FRAME_BURST_MAX_ATTEMPTS
        );
    }
    assert!(engine.world.settlement.frames.is_empty());
    assert_eq!(learned_of(&engine, "w1"), (Some(grown1.w), None));
    assert_eq!(learned_of(&engine, "w2"), (Some(grown2.w), None));
    // A proven quiet gap re-arms the budget instead of a permanent clamp:
    // the stable pairs remain actionable with their learned floors intact.
    let fourth = accepted(
        &mut engine,
        &report(
            4,
            vec![fact("w1", Some(grown1)), fact("w2", Some(grown2))],
            vec![],
            vec![],
            2000,
            true,
        ),
    );
    for window in ["w1", "w2"] {
        assert_eq!(
            frame_row(&fourth, window).frame_authority,
            ScopeAuthority::Controlled,
            "{window} re-arms after quiet instead of pinning a clamp"
        );
        assert_eq!(
            engine
                .world
                .settlement
                .frame_bursts
                .get(&WindowId(window.to_owned()))
                .expect("budget retained")
                .attempts,
            0
        );
    }
    assert_eq!(
        frame_row(&fourth, "w1").effective_frame.expect("tiled"),
        target1
    );
    assert_eq!(
        frame_row(&fourth, "w2").effective_frame.expect("tiled"),
        target2
    );
    assert_eq!(learned_of(&engine, "w1"), (Some(grown1.w), None));
    assert_eq!(learned_of(&engine, "w2"), (Some(grown2.w), None));
}

#[test]
fn inverse_fact_at_target_with_mismatched_readback_clears_without_learning() {
    // Inverse shape: the later staged fact already sits at target while the
    // synchronous readback holds a larger size (transient overshoot that
    // settled). The stable fact owns completion: no clamp, no floor.
    let desired = rect(0, 0, 800, 600);
    let overshoot = rect(0, 0, 920, 600);
    assert!(
        consume_attempt(
            None,
            &attempt_c("w1", desired, FrameSetter::Accepted, Some(overshoot), 100),
            Some(desired),
        )
        .is_none()
    );
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let first = accepted(
        &mut engine,
        &report(1, two_facts(), vec![], vec![], 0, true),
    );
    let baseline = frame_row(&first, "w1").effective_frame.expect("tiled");
    let baseline_w2 = frame_row(&first, "w2").effective_frame.expect("tiled");
    let overshoot = Rect {
        x: baseline.x,
        y: baseline.y,
        w: baseline.w + 120,
        h: baseline.h,
    };
    let second = accepted(
        &mut engine,
        &report(
            2,
            vec![fact("w1", Some(baseline)), fact("w2", Some(baseline_w2))],
            vec![],
            vec![attempt(
                "w1",
                baseline,
                FrameSetter::Accepted,
                Some(overshoot),
                1000,
            )],
            1000,
            true,
        ),
    );
    assert!(engine.world.settlement.learned_mins.is_empty());
    assert_eq!(
        frame_row(&second, "w1").frame_authority,
        ScopeAuthority::Controlled
    );
    assert!(engine.world.settlement.frames.is_empty());
}

#[test]
fn async_clockless_or_dpi_changed_never_learns() {
    // Freshness gate: the async shape still needs a freshness stamp and a
    // stable DPI basis, or the stable size proves nothing portable.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let first = accepted(
        &mut engine,
        &report(1, two_facts(), vec![], vec![], 0, true),
    );
    let baseline = frame_row(&first, "w1").effective_frame.expect("tiled");
    let baseline_w2 = frame_row(&first, "w2").effective_frame.expect("tiled");
    let grown = Rect {
        x: baseline.x,
        y: baseline.y,
        w: baseline.w + 120,
        h: baseline.h,
    };
    // Clockless exact readback plus larger stable fact: the exact proof
    // clears pair suppression, but no floor learns without an ordering
    // claim.
    accepted(
        &mut engine,
        &report(
            2,
            vec![fact("w1", Some(grown)), fact("w2", Some(baseline_w2))],
            vec![],
            vec![attempt(
                "w1",
                baseline,
                FrameSetter::Accepted,
                Some(baseline),
                0,
            )],
            0,
            true,
        ),
    );
    assert!(engine.world.settlement.learned_mins.is_empty());
    assert!(engine.world.settlement.frames.is_empty());
    // Same async shape across a DPI change: neither learns nor clamps.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let first = accepted(
        &mut engine,
        &report(1, two_facts(), vec![], vec![], 0, true),
    );
    let baseline = frame_row(&first, "w1").effective_frame.expect("tiled");
    let baseline_w2 = frame_row(&first, "w2").effective_frame.expect("tiled");
    let grown = Rect {
        x: baseline.x,
        y: baseline.y,
        w: baseline.w + 120,
        h: baseline.h,
    };
    accepted(
        &mut engine,
        &report(
            2,
            vec![fact("w1", Some(grown)), fact("w2", Some(baseline_w2))],
            vec![],
            vec![FrameAttempt {
                window: WindowId("w1".to_owned()),
                target: baseline,
                disposition: FrameSetter::Accepted,
                readback: Some(baseline),
                dpi_before: Some(96),
                dpi_after: Some(120),
                attempt_id: 1,
                attempt_ms: Some(1000),
                purpose: crate::world_report::FramePurpose::Layout,
            }],
            1000,
            true,
        ),
    );
    assert!(engine.world.settlement.learned_mins.is_empty());
    assert!(engine.world.settlement.frames.is_empty());
}

#[test]
fn learned_single_axis_only_pins_grown_axis() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let first = accepted(
        &mut engine,
        &report(1, two_facts(), vec![], vec![], 0, true),
    );
    let baseline = frame_row(&first, "w1").effective_frame.expect("tiled");
    let baseline_w2 = frame_row(&first, "w2").effective_frame.expect("tiled");
    let grown = Rect {
        x: baseline.x,
        y: baseline.y,
        w: baseline.w + 80,
        h: baseline.h,
    };
    accepted(
        &mut engine,
        &report(
            2,
            vec![fact("w1", Some(grown)), fact("w2", Some(baseline_w2))],
            vec![],
            vec![attempt(
                "w1",
                baseline,
                FrameSetter::Accepted,
                Some(grown),
                1000,
            )],
            1000,
            true,
        ),
    );
    assert_eq!(learned_of(&engine, "w1").0, Some(grown.w));
    assert_eq!(learned_of(&engine, "w1").1, None);
}

#[test]
fn learned_both_axes_record_even_when_height_overflows_work_area() {
    use super::world_frames::learnable_growth;
    let target = rect(400, 0, 400, 560);
    let grown = rect(400, 0, 520, 620);
    assert_eq!(learnable_growth(&target, &grown), (Some(520), Some(620)));
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let first = accepted(
        &mut engine,
        &report(1, two_facts(), vec![], vec![], 0, true),
    );
    let baseline = frame_row(&first, "w1").effective_frame.expect("tiled");
    let baseline_w2 = frame_row(&first, "w2").effective_frame.expect("tiled");
    let grown = Rect {
        x: baseline.x,
        y: baseline.y,
        w: baseline.w + 120,
        h: baseline.h + 60,
    };
    let second = accepted(
        &mut engine,
        &report(
            2,
            vec![fact("w1", Some(grown)), fact("w2", Some(baseline_w2))],
            vec![],
            vec![attempt(
                "w1",
                baseline,
                FrameSetter::Accepted,
                Some(grown),
                1000,
            )],
            1000,
            true,
        ),
    );
    // Both axes prove minima even though the height overflows the work
    // area (downstream flags overconstrained and keeps the proportional
    // height; the width axis still grows the target layout). The new pair
    // is actionable, never a hold: the projector only flags overconstrained.
    assert_eq!(learned_of(&engine, "w1"), (Some(grown.w), Some(grown.h)));
    assert_eq!(
        frame_row(&second, "w1").frame_authority,
        ScopeAuthority::Controlled
    );
}

#[test]
fn learned_rejects_origin_mismatch_shrink_and_equal() {
    use super::world_frames::learnable_growth;
    let target = rect(0, 0, 400, 300);
    assert_eq!(
        learnable_growth(&target, &rect(5, 0, 500, 300)),
        (None, None)
    );
    assert_eq!(
        learnable_growth(&target, &rect(0, 5, 500, 300)),
        (None, None)
    );
    assert_eq!(
        learnable_growth(&target, &rect(0, 0, 500, 200)),
        (None, None)
    );
    assert_eq!(learnable_growth(&target, &target), (None, None));
    // Engine never learns position drift even with a readable clamp pair.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let first = accepted(
        &mut engine,
        &report(1, two_facts(), vec![], vec![], 0, true),
    );
    let baseline = frame_row(&first, "w1").effective_frame.expect("tiled");
    let baseline_w2 = frame_row(&first, "w2").effective_frame.expect("tiled");
    let moved = Rect {
        x: baseline.x + 5,
        y: baseline.y,
        w: baseline.w + 100,
        h: baseline.h,
    };
    accepted(
        &mut engine,
        &report(
            2,
            vec![fact("w1", Some(moved)), fact("w2", Some(baseline_w2))],
            vec![],
            vec![attempt(
                "w1",
                baseline,
                FrameSetter::Accepted,
                Some(moved),
                1000,
            )],
            1000,
            true,
        ),
    );
    assert!(engine.world.settlement.learned_mins.is_empty());
    assert_eq!(engine.world.settlement.frames.len(), 1);
}

#[test]
fn learned_ignores_dpi_refused_threw() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let first = accepted(
        &mut engine,
        &report(1, two_facts(), vec![], vec![], 0, true),
    );
    let baseline = frame_row(&first, "w1").effective_frame.expect("tiled");
    let baseline_w2 = frame_row(&first, "w2").effective_frame.expect("tiled");
    let grown = Rect {
        x: baseline.x,
        y: baseline.y,
        w: baseline.w + 100,
        h: baseline.h,
    };
    for (seq_no, (setter, readback, dpi)) in (2u64..).zip([
        (FrameSetter::Refused, Some(grown), (None, None)),
        (FrameSetter::Threw, Some(grown), (None, None)),
        (FrameSetter::Accepted, Some(grown), (Some(96), Some(120))),
    ]) {
        let (before, after) = dpi;
        accepted(
            &mut engine,
            &report(
                seq_no,
                vec![fact("w1", Some(grown)), fact("w2", Some(baseline_w2))],
                vec![],
                vec![FrameAttempt {
                    window: WindowId("w1".to_owned()),
                    target: baseline,
                    disposition: setter,
                    readback,
                    dpi_before: before,
                    dpi_after: after,
                    attempt_id: seq_no,
                    attempt_ms: Some(1000),
                    purpose: crate::world_report::FramePurpose::Layout,
                }],
                1000,
                true,
            ),
        );
    }
    assert!(engine.world.settlement.learned_mins.is_empty());
}

#[test]
fn learned_ignores_unreadable_float_overlay_and_gap() {
    // Unreadable post-write proof never learns.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let first = accepted(
        &mut engine,
        &report(1, two_facts(), vec![], vec![], 0, true),
    );
    let baseline = frame_row(&first, "w1").effective_frame.expect("tiled");
    let baseline_w2 = frame_row(&first, "w2").effective_frame.expect("tiled");
    let grown = Rect {
        x: baseline.x,
        y: baseline.y,
        w: baseline.w + 100,
        h: baseline.h,
    };
    accepted(
        &mut engine,
        &report(
            2,
            vec![fact("w1", Some(grown)), fact("w2", Some(baseline_w2))],
            vec![],
            vec![attempt("w1", baseline, FrameSetter::Accepted, None, 1000)],
            1000,
            true,
        ),
    );
    assert!(engine.world.settlement.learned_mins.is_empty());
    // Float lifetimes never take tile policy.
    let mut floating = fact("w1", Some(grown));
    floating.transient = Some(true);
    accepted(
        &mut engine,
        &report(
            3,
            vec![floating, fact("w2", Some(baseline_w2))],
            vec![],
            vec![attempt(
                "w1",
                baseline,
                FrameSetter::Accepted,
                Some(grown),
                2000,
            )],
            2000,
            true,
        ),
    );
    assert!(engine.world.settlement.learned_mins.is_empty());
    // Fullscreen overlays never take tile policy.
    let mut overlay = fact("w1", Some(grown));
    overlay.fullscreen = Some(true);
    accepted(
        &mut engine,
        &report(
            4,
            vec![overlay, fact("w2", Some(baseline_w2))],
            vec![],
            vec![attempt(
                "w1",
                baseline,
                FrameSetter::Accepted,
                Some(grown),
                3000,
            )],
            3000,
            true,
        ),
    );
    assert!(engine.world.settlement.learned_mins.is_empty());
    // Incomplete inventory gaps never learn even with corroboration.
    accepted(
        &mut engine,
        &report(
            5,
            vec![fact("w1", Some(grown)), fact("w2", Some(baseline_w2))],
            vec![],
            vec![attempt(
                "w1",
                baseline,
                FrameSetter::Accepted,
                Some(grown),
                4000,
            )],
            4000,
            false,
        ),
    );
    assert!(engine.world.settlement.learned_mins.is_empty());
    // Minimized lifetimes record nothing at all.
    accepted(
        &mut engine,
        &report(
            6,
            vec![minimized_fact("w1"), fact("w2", Some(baseline_w2))],
            vec![],
            vec![attempt(
                "w1",
                baseline,
                FrameSetter::Accepted,
                Some(grown),
                5000,
            )],
            5000,
            true,
        ),
    );
    assert!(engine.world.settlement.learned_mins.is_empty());
}

#[test]
fn learned_replay_after_clear_does_not_relearn() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let first = accepted(
        &mut engine,
        &report(1, two_facts(), vec![], vec![], 0, true),
    );
    let baseline = frame_row(&first, "w1").effective_frame.expect("tiled");
    let baseline_w2 = frame_row(&first, "w2").effective_frame.expect("tiled");
    let grown = Rect {
        x: baseline.x,
        y: baseline.y,
        w: baseline.w + 100,
        h: baseline.h,
    };
    let old = attempt("w1", baseline, FrameSetter::Accepted, Some(grown), 1000);
    let second = accepted(
        &mut engine,
        &report(
            2,
            vec![fact("w1", Some(grown)), fact("w2", Some(baseline_w2))],
            vec![],
            vec![old.clone()],
            1000,
            true,
        ),
    );
    assert_eq!(learned_of(&engine, "w1").0, Some(grown.w));
    let next = frame_row(&second, "w1").effective_frame.expect("tiled");
    let next_w2 = frame_row(&second, "w2").effective_frame.expect("tiled");
    // Exact arrival clears suppression but keeps the persistent bound.
    accepted(
        &mut engine,
        &report(
            3,
            vec![fact("w1", Some(next)), fact("w2", Some(next_w2))],
            vec![],
            vec![],
            2000,
            true,
        ),
    );
    assert!(engine.world.settlement.frames.is_empty());
    assert_eq!(learned_of(&engine, "w1").0, Some(grown.w));
    // Lost-ack redelivery of the old growth attempt cannot relearn or
    // resurrect suppression.
    let replayed = accepted(
        &mut engine,
        &report(
            4,
            vec![fact("w1", Some(next)), fact("w2", Some(next_w2))],
            vec![],
            vec![old],
            3000,
            true,
        ),
    );
    assert_eq!(
        frame_row(&replayed, "w1").frame_authority,
        ScopeAuthority::Controlled
    );
    assert!(engine.world.settlement.frames.is_empty());
    assert_eq!(learned_of(&engine, "w1").0, Some(grown.w));
}

#[test]
fn learned_survives_pair_change_but_prunes_on_close_departure_incarnation() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let first = accepted(
        &mut engine,
        &report(1, two_facts(), vec![], vec![], 0, true),
    );
    let baseline = frame_row(&first, "w1").effective_frame.expect("tiled");
    let baseline_w2 = frame_row(&first, "w2").effective_frame.expect("tiled");
    let grown = Rect {
        x: baseline.x,
        y: baseline.y,
        w: baseline.w + 100,
        h: baseline.h,
    };
    accepted(
        &mut engine,
        &report(
            2,
            vec![fact("w1", Some(grown)), fact("w2", Some(baseline_w2))],
            vec![],
            vec![attempt(
                "w1",
                baseline,
                FrameSetter::Accepted,
                Some(grown),
                1000,
            )],
            1000,
            true,
        ),
    );
    assert_eq!(learned_of(&engine, "w1").0, Some(grown.w));
    // An unrelated higher observation clears the pair hold but keeps the
    // persistent bound. (A smaller stable eligible observation would
    // disprove the floor instead; see the counter-evidence test below.)
    let drifted = Rect {
        x: grown.x,
        y: grown.y,
        w: grown.w,
        h: grown.h + 10,
    };
    accepted(
        &mut engine,
        &report(
            3,
            vec![fact("w1", Some(drifted)), fact("w2", Some(baseline_w2))],
            vec![],
            vec![],
            2000,
            true,
        ),
    );
    assert_eq!(learned_of(&engine, "w1").0, Some(grown.w));
    // Complete-inventory departure without an explicit close prunes.
    accepted(
        &mut engine,
        &report(
            4,
            vec![fact("w2", Some(baseline_w2))],
            vec![],
            vec![],
            3000,
            true,
        ),
    );
    accepted(
        &mut engine,
        &report(
            5,
            vec![fact("w2", Some(baseline_w2))],
            vec![],
            vec![],
            4000,
            true,
        ),
    );
    assert!(engine.world.settlement.learned_mins.is_empty());
    // Explicit close prunes on a fresh engine.
    let mut engine2 = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let first = accepted(
        &mut engine2,
        &report(1, two_facts(), vec![], vec![], 0, true),
    );
    let baseline = frame_row(&first, "w1").effective_frame.expect("tiled");
    let baseline_w2 = frame_row(&first, "w2").effective_frame.expect("tiled");
    let grown = Rect {
        x: baseline.x,
        y: baseline.y,
        w: baseline.w + 100,
        h: baseline.h,
    };
    accepted(
        &mut engine2,
        &report(
            2,
            vec![fact("w1", Some(grown)), fact("w2", Some(baseline_w2))],
            vec![],
            vec![attempt(
                "w1",
                baseline,
                FrameSetter::Accepted,
                Some(grown),
                1000,
            )],
            1000,
            true,
        ),
    );
    assert_eq!(learned_of(&engine2, "w1").0, Some(grown.w));
    accepted(
        &mut engine2,
        &report(
            3,
            vec![fact("w2", Some(baseline_w2))],
            vec!["w1"],
            vec![],
            2000,
            true,
        ),
    );
    assert!(engine2.world.settlement.learned_mins.is_empty());
    // Incarnation reset prunes on a fresh engine.
    let mut engine3 = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let first = accepted(
        &mut engine3,
        &report(1, two_facts(), vec![], vec![], 0, true),
    );
    let baseline = frame_row(&first, "w1").effective_frame.expect("tiled");
    let baseline_w2 = frame_row(&first, "w2").effective_frame.expect("tiled");
    let grown = Rect {
        x: baseline.x,
        y: baseline.y,
        w: baseline.w + 100,
        h: baseline.h,
    };
    accepted(
        &mut engine3,
        &report(
            2,
            vec![fact("w1", Some(grown)), fact("w2", Some(baseline_w2))],
            vec![],
            vec![attempt(
                "w1",
                baseline,
                FrameSetter::Accepted,
                Some(grown),
                1000,
            )],
            1000,
            true,
        ),
    );
    assert!(!engine3.world.settlement.learned_mins.is_empty());
    let mut reboot = report(3, two_facts(), vec![], vec![], 2000, true);
    rebind(&mut engine3, "adapter-2");
    reboot.adapter_incarnation = "adapter-2".to_owned();
    reboot.core_generation = engine3.core_generation().to_owned();
    accepted(&mut engine3, &reboot);
    assert!(engine3.world.settlement.learned_mins.is_empty());
}

#[test]
fn learned_max_contradiction_keeps_declared_pair() {
    use crate::size_hints::WindowSizeHints;
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let first = accepted(
        &mut engine,
        &report(1, two_facts(), vec![], vec![], 0, true),
    );
    let baseline = frame_row(&first, "w1").effective_frame.expect("tiled");
    let baseline_w2 = frame_row(&first, "w2").effective_frame.expect("tiled");
    // Declared max exactly at the old desire: growth past it contradicts.
    let grown = Rect {
        x: baseline.x,
        y: baseline.y,
        w: baseline.w + 100,
        h: baseline.h,
    };
    let mut capped_w1 = fact("w1", Some(grown));
    capped_w1.hints = Some(WindowSizeHints {
        min_w: None,
        min_h: None,
        max_w: Some(baseline.w),
        max_h: None,
    });
    let held = accepted(
        &mut engine,
        &report(
            2,
            vec![capped_w1, fact("w2", Some(baseline_w2))],
            vec![],
            vec![attempt(
                "w1",
                baseline,
                FrameSetter::Accepted,
                Some(grown),
                1000,
            )],
            1000,
            true,
        ),
    );
    // No learning past a contradictory declared maximum; the stable pair
    // still suppresses without moving the target.
    assert!(engine.world.settlement.learned_mins.is_empty());
    assert_eq!(
        frame_row(&held, "w1").frame_authority,
        ScopeAuthority::Hold(HoldReason::ConstraintClamp)
    );
    assert_eq!(
        frame_row(&held, "w1").effective_frame.expect("tiled"),
        baseline
    );
}

#[test]
fn learned_smaller_stable_observation_clears_floor_without_fight() {
    // A racing enlargement must not become a lifelong constraint: a later
    // stable eligible observation smaller than the floor disproves that
    // axis. The next layout drops the floor with no suppression fight.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let first = accepted(
        &mut engine,
        &report(1, two_facts(), vec![], vec![], 0, true),
    );
    let baseline = frame_row(&first, "w1").effective_frame.expect("tiled");
    let baseline_w2 = frame_row(&first, "w2").effective_frame.expect("tiled");
    let grown = Rect {
        x: baseline.x,
        y: baseline.y,
        w: baseline.w + 100,
        h: baseline.h,
    };
    let second = accepted(
        &mut engine,
        &report(
            2,
            vec![fact("w1", Some(grown)), fact("w2", Some(baseline_w2))],
            vec![],
            vec![attempt(
                "w1",
                baseline,
                FrameSetter::Accepted,
                Some(grown),
                1000,
            )],
            1000,
            true,
        ),
    );
    assert_eq!(learned_of(&engine, "w1").0, Some(grown.w));
    let next = frame_row(&second, "w1").effective_frame.expect("tiled");
    let next_w2 = frame_row(&second, "w2").effective_frame.expect("tiled");
    // Converge on the learned floor first: exact arrival keeps the bound.
    let third = accepted(
        &mut engine,
        &report(
            3,
            vec![fact("w1", Some(next)), fact("w2", Some(next_w2))],
            vec![],
            vec![],
            2000,
            true,
        ),
    );
    assert_eq!(
        frame_row(&third, "w1").frame_authority,
        ScopeAuthority::Controlled
    );
    assert_eq!(learned_of(&engine, "w1").0, Some(grown.w));
    // Independently observed shrink below the floor, no attempt behind it:
    // the floor claim is disproven, so the next layout drops it with no
    // suppression memory and no fight.
    let fourth = accepted(
        &mut engine,
        &report(
            4,
            vec![fact("w1", Some(baseline)), fact("w2", Some(baseline_w2))],
            vec![],
            vec![],
            3000,
            true,
        ),
    );
    assert!(engine.world.settlement.learned_mins.is_empty());
    assert!(engine.world.settlement.frames.is_empty());
    let settled = frame_row(&fourth, "w1");
    assert_eq!(settled.frame_authority, ScopeAuthority::Controlled);
    assert_eq!(settled.effective_frame.expect("tiled"), baseline);
}

#[test]
fn learned_stale_replay_cannot_block_fresh_smaller_counterevidence() {
    // A stale redelivery (exact duplicate or older stamp) is not fresh
    // proof: it must not veto an observation-only smaller fact that
    // disproves the floor. Undercutting targets and refused setters only
    // block when the attempt itself is fresh.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let first = accepted(
        &mut engine,
        &report(1, two_facts(), vec![], vec![], 0, true),
    );
    let baseline = frame_row(&first, "w1").effective_frame.expect("tiled");
    let baseline_w2 = frame_row(&first, "w2").effective_frame.expect("tiled");
    let grown = Rect {
        x: baseline.x,
        y: baseline.y,
        w: baseline.w + 100,
        h: baseline.h,
    };
    let learned = attempt("w1", baseline, FrameSetter::Accepted, Some(grown), 1000);
    let second = accepted(
        &mut engine,
        &report(
            2,
            vec![fact("w1", Some(grown)), fact("w2", Some(baseline_w2))],
            vec![],
            vec![learned.clone()],
            1000,
            true,
        ),
    );
    let next = frame_row(&second, "w1").effective_frame.expect("tiled");
    let next_w2 = frame_row(&second, "w2").effective_frame.expect("tiled");
    accepted(
        &mut engine,
        &report(
            3,
            vec![fact("w1", Some(next)), fact("w2", Some(next_w2))],
            vec![],
            vec![],
            2000,
            true,
        ),
    );
    assert_eq!(learned_of(&engine, "w1").0, Some(grown.w));
    // Fresh observation-only shrink plus the stale undercutting redelivery:
    // the floor still clears with no fight.
    let fourth = accepted(
        &mut engine,
        &report(
            4,
            vec![fact("w1", Some(baseline)), fact("w2", Some(baseline_w2))],
            vec![],
            vec![learned],
            3000,
            true,
        ),
    );
    assert!(engine.world.settlement.learned_mins.is_empty());
    assert!(engine.world.settlement.frames.is_empty());
    let settled = frame_row(&fourth, "w1");
    assert_eq!(settled.frame_authority, ScopeAuthority::Controlled);
    assert_eq!(settled.effective_frame.expect("tiled"), baseline);
}

#[test]
fn learned_stale_refused_and_clockless_replays_cannot_block_clearing() {
    // Same veto-proofing for refused setters and clockless attempts: a
    // redelivered refusal is a transient preimage replay, and a zero-clock
    // attempt carries no ordering claim, so neither blocks fresh smaller
    // counter-evidence. A fresh refusal still retains (pinned elsewhere).
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let first = accepted(
        &mut engine,
        &report(1, two_facts(), vec![], vec![], 0, true),
    );
    let baseline = frame_row(&first, "w1").effective_frame.expect("tiled");
    let baseline_w2 = frame_row(&first, "w2").effective_frame.expect("tiled");
    let grown = Rect {
        x: baseline.x,
        y: baseline.y,
        w: baseline.w + 100,
        h: baseline.h,
    };
    let small = Rect {
        x: grown.x,
        y: grown.y,
        w: baseline.w,
        h: grown.h,
    };
    accepted(
        &mut engine,
        &report(
            2,
            vec![fact("w1", Some(grown)), fact("w2", Some(baseline_w2))],
            vec![],
            vec![attempt(
                "w1",
                baseline,
                FrameSetter::Accepted,
                Some(grown),
                1000,
            )],
            1000,
            true,
        ),
    );
    assert_eq!(learned_of(&engine, "w1").0, Some(grown.w));
    let refused = attempt("w1", grown, FrameSetter::Refused, Some(small), 2000);
    accepted(
        &mut engine,
        &report(
            3,
            vec![fact("w1", Some(small)), fact("w2", Some(baseline_w2))],
            vec![],
            vec![refused.clone()],
            2000,
            true,
        ),
    );
    assert_eq!(learned_of(&engine, "w1").0, Some(grown.w));
    // Redelivered refusal: stale, so the smaller fact still disproves.
    let cleared = accepted(
        &mut engine,
        &report(
            4,
            vec![fact("w1", Some(small)), fact("w2", Some(baseline_w2))],
            vec![],
            vec![refused],
            3000,
            true,
        ),
    );
    assert!(engine.world.settlement.learned_mins.is_empty());
    assert_eq!(
        frame_row(&cleared, "w1").frame_authority,
        ScopeAuthority::Controlled
    );
    // Clockless refusal: no ordering claim, so it never vetoes either.
    let mut engine2 = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let first = accepted(
        &mut engine2,
        &report(1, two_facts(), vec![], vec![], 0, true),
    );
    let baseline = frame_row(&first, "w1").effective_frame.expect("tiled");
    let baseline_w2 = frame_row(&first, "w2").effective_frame.expect("tiled");
    let grown = Rect {
        x: baseline.x,
        y: baseline.y,
        w: baseline.w + 100,
        h: baseline.h,
    };
    let small = Rect {
        x: grown.x,
        y: grown.y,
        w: baseline.w,
        h: grown.h,
    };
    accepted(
        &mut engine2,
        &report(
            2,
            vec![fact("w1", Some(grown)), fact("w2", Some(baseline_w2))],
            vec![],
            vec![attempt(
                "w1",
                baseline,
                FrameSetter::Accepted,
                Some(grown),
                1000,
            )],
            1000,
            true,
        ),
    );
    assert_eq!(learned_of(&engine2, "w1").0, Some(grown.w));
    let cleared = accepted(
        &mut engine2,
        &report(
            3,
            vec![fact("w1", Some(small)), fact("w2", Some(baseline_w2))],
            vec![],
            vec![attempt("w1", grown, FrameSetter::Refused, Some(small), 0)],
            2000,
            true,
        ),
    );
    assert!(engine2.world.settlement.learned_mins.is_empty());
    assert_eq!(
        frame_row(&cleared, "w1").frame_authority,
        ScopeAuthority::Controlled
    );
}

#[test]
fn learned_ignores_veto_table_flags() {
    // Compact veto table: maximized, sticky, fit-excluded, fixed-auto and
    // fixed-suppress facts never learn, even with corroborated growth.
    // (Minimized, floating and fullscreen ride the gap test above.)
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let first = accepted(
        &mut engine,
        &report(1, two_facts(), vec![], vec![], 0, true),
    );
    let baseline = frame_row(&first, "w1").effective_frame.expect("tiled");
    let baseline_w2 = frame_row(&first, "w2").effective_frame.expect("tiled");
    let grown = Rect {
        x: baseline.x,
        y: baseline.y,
        w: baseline.w + 100,
        h: baseline.h,
    };
    for (seq_no, flag) in (2u64..).zip(["maximized", "sticky", "excluded", "auto", "suppress"]) {
        let mut flagged = fact("w1", Some(grown));
        match flag {
            "maximized" => flagged.maximized = Some(true),
            "sticky" => flagged.sticky = Some(true),
            "excluded" => flagged.privileged = Some(true),
            "auto" => {
                flagged.hints = Some(crate::size_hints::WindowSizeHints {
                    min_w: Some(40),
                    min_h: Some(90),
                    max_w: Some(40),
                    max_h: Some(90),
                })
            }
            "suppress" => {
                flagged.hints = Some(crate::size_hints::WindowSizeHints {
                    min_w: Some(40),
                    min_h: Some(90),
                    max_w: Some(40),
                    max_h: Some(90),
                })
            }
            _ => unreachable!("flag table"),
        }
        accepted(
            &mut engine,
            &report(
                seq_no,
                vec![flagged, fact("w2", Some(baseline_w2))],
                vec![],
                vec![attempt(
                    "w1",
                    baseline,
                    FrameSetter::Accepted,
                    Some(grown),
                    1000,
                )],
                1000,
                true,
            ),
        );
        assert!(
            engine.world.settlement.learned_mins.is_empty(),
            "{flag} vetoes learning"
        );
    }
}

#[test]
fn learned_refused_attempt_does_not_invalidate() {
    // A refused write leaves a transient staged preimage, not external
    // counter-evidence: the floor survives while the transient lane holds.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let first = accepted(
        &mut engine,
        &report(1, two_facts(), vec![], vec![], 0, true),
    );
    let baseline = frame_row(&first, "w1").effective_frame.expect("tiled");
    let baseline_w2 = frame_row(&first, "w2").effective_frame.expect("tiled");
    let grown = Rect {
        x: baseline.x,
        y: baseline.y,
        w: baseline.w + 100,
        h: baseline.h,
    };
    accepted(
        &mut engine,
        &report(
            2,
            vec![fact("w1", Some(grown)), fact("w2", Some(baseline_w2))],
            vec![],
            vec![attempt(
                "w1",
                baseline,
                FrameSetter::Accepted,
                Some(grown),
                1000,
            )],
            1000,
            true,
        ),
    );
    assert_eq!(learned_of(&engine, "w1").0, Some(grown.w));
    let small = Rect {
        x: grown.x,
        y: grown.y,
        w: baseline.w,
        h: grown.h,
    };
    let held = accepted(
        &mut engine,
        &report(
            3,
            vec![fact("w1", Some(small)), fact("w2", Some(baseline_w2))],
            vec![],
            vec![attempt(
                "w1",
                grown,
                FrameSetter::Refused,
                Some(small),
                2000,
            )],
            2000,
            true,
        ),
    );
    assert_eq!(learned_of(&engine, "w1").0, Some(grown.w));
    // The write itself rides the transient lane; the floor is untouched.
    // (Authority follows the reshaped pair, so only retention is pinned.)
    assert!(
        frame_row(&held, "w1").effective_frame.is_some(),
        "still publishes a tiled row"
    );
}

#[test]
fn learned_max_change_suppresses_without_clearing_and_restores_without_relearn() {
    // A changed declared maximum contradicting the floor suppresses that
    // axis instead of clearing it: the bound stays retained while the
    // target follows the declared pair, and lifting the max restores the
    // floor with no new growth proof. No clear/relearn loop either way.
    use crate::size_hints::WindowSizeHints;
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let first = accepted(
        &mut engine,
        &report(1, two_facts(), vec![], vec![], 0, true),
    );
    let baseline = frame_row(&first, "w1").effective_frame.expect("tiled");
    let baseline_w2 = frame_row(&first, "w2").effective_frame.expect("tiled");
    let grown = Rect {
        x: baseline.x,
        y: baseline.y,
        w: baseline.w + 100,
        h: baseline.h,
    };
    let second = accepted(
        &mut engine,
        &report(
            2,
            vec![fact("w1", Some(grown)), fact("w2", Some(baseline_w2))],
            vec![],
            vec![attempt(
                "w1",
                baseline,
                FrameSetter::Accepted,
                Some(grown),
                1000,
            )],
            1000,
            true,
        ),
    );
    let next = frame_row(&second, "w1").effective_frame.expect("tiled");
    assert_eq!(next.w, grown.w);
    // Tighten the declared max below the floor while the app still shows
    // the floor: the floor is suppressed, not disproven, so it stays
    // retained while the target follows the declared pair.
    let mut capped_w1 = fact("w1", Some(grown));
    capped_w1.hints = Some(WindowSizeHints {
        min_w: None,
        min_h: None,
        max_w: Some(baseline.w),
        max_h: None,
    });
    let suppressed = accepted(
        &mut engine,
        &report(
            3,
            vec![capped_w1, fact("w2", Some(baseline_w2))],
            vec![],
            vec![],
            2000,
            true,
        ),
    );
    assert_eq!(learned_of(&engine, "w1").0, Some(grown.w));
    assert_eq!(
        frame_row(&suppressed, "w1").effective_frame.expect("tiled"),
        baseline
    );
    // Lift the max with no new growth: the retained floor applies again
    // immediately, so no relearn loop is needed.
    let restored = accepted(
        &mut engine,
        &report(
            4,
            vec![fact("w1", Some(grown)), fact("w2", Some(baseline_w2))],
            vec![],
            vec![],
            3000,
            true,
        ),
    );
    assert_eq!(learned_of(&engine, "w1").0, Some(grown.w));
    assert_eq!(
        frame_row(&restored, "w1").effective_frame.expect("tiled"),
        next
    );
}

#[test]
fn learned_zero_clock_attempt_never_learns() {
    // No freshness stamp means no ordering claim: even corroborated growth
    // never learns, while the clamp lane still suppresses the stable pair.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let first = accepted(
        &mut engine,
        &report(1, two_facts(), vec![], vec![], 0, true),
    );
    let baseline = frame_row(&first, "w1").effective_frame.expect("tiled");
    let baseline_w2 = frame_row(&first, "w2").effective_frame.expect("tiled");
    let grown = Rect {
        x: baseline.x,
        y: baseline.y,
        w: baseline.w + 100,
        h: baseline.h,
    };
    let held = accepted(
        &mut engine,
        &report(
            2,
            vec![fact("w1", Some(grown)), fact("w2", Some(baseline_w2))],
            vec![],
            vec![attempt(
                "w1",
                baseline,
                FrameSetter::Accepted,
                Some(grown),
                0,
            )],
            1000,
            true,
        ),
    );
    assert!(engine.world.settlement.learned_mins.is_empty());
    assert_eq!(
        frame_row(&held, "w1").frame_authority,
        ScopeAuthority::Hold(HoldReason::ConstraintClamp)
    );
}

#[test]
fn learned_declared_stronger_min_wins() {
    // A declared minimum stronger than the floor wins the merge: the
    // learned bound stays retained, but the target follows the declared min.
    use crate::size_hints::WindowSizeHints;
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let first = accepted(
        &mut engine,
        &report(1, two_facts(), vec![], vec![], 0, true),
    );
    let baseline = frame_row(&first, "w1").effective_frame.expect("tiled");
    let baseline_w2 = frame_row(&first, "w2").effective_frame.expect("tiled");
    let grown = Rect {
        x: baseline.x,
        y: baseline.y,
        w: baseline.w + 100,
        h: baseline.h,
    };
    accepted(
        &mut engine,
        &report(
            2,
            vec![fact("w1", Some(grown)), fact("w2", Some(baseline_w2))],
            vec![],
            vec![attempt(
                "w1",
                baseline,
                FrameSetter::Accepted,
                Some(grown),
                1000,
            )],
            1000,
            true,
        ),
    );
    assert_eq!(learned_of(&engine, "w1").0, Some(grown.w));
    let mut declared_w1 = fact("w1", Some(grown));
    declared_w1.hints = Some(WindowSizeHints {
        min_w: Some(grown.w + 80),
        min_h: None,
        max_w: None,
        max_h: None,
    });
    let declared = accepted(
        &mut engine,
        &report(
            3,
            vec![declared_w1, fact("w2", Some(baseline_w2))],
            vec![],
            vec![],
            2000,
            true,
        ),
    );
    assert_eq!(learned_of(&engine, "w1").0, Some(grown.w));
    assert_eq!(
        frame_row(&declared, "w1").effective_frame.expect("tiled").w,
        grown.w + 80
    );
}

#[test]
fn learned_float_excursion_preserves_and_reapplies() {
    // A float excursion never erases the floor: the bound survives the
    // exception rows and applies again once the lifetime re-tiles.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let first = accepted(
        &mut engine,
        &report(1, two_facts(), vec![], vec![], 0, true),
    );
    let baseline = frame_row(&first, "w1").effective_frame.expect("tiled");
    let baseline_w2 = frame_row(&first, "w2").effective_frame.expect("tiled");
    let grown = Rect {
        x: baseline.x,
        y: baseline.y,
        w: baseline.w + 100,
        h: baseline.h,
    };
    accepted(
        &mut engine,
        &report(
            2,
            vec![fact("w1", Some(grown)), fact("w2", Some(baseline_w2))],
            vec![],
            vec![attempt(
                "w1",
                baseline,
                FrameSetter::Accepted,
                Some(grown),
                1000,
            )],
            1000,
            true,
        ),
    );
    assert_eq!(learned_of(&engine, "w1").0, Some(grown.w));
    let mut floating = fact("w1", Some(grown));
    floating.transient = Some(true);
    accepted(
        &mut engine,
        &report(
            3,
            vec![floating, fact("w2", Some(baseline_w2))],
            vec![],
            vec![],
            2000,
            true,
        ),
    );
    assert_eq!(learned_of(&engine, "w1").0, Some(grown.w));
    let retiled = accepted(
        &mut engine,
        &report(
            4,
            vec![fact("w1", Some(grown)), fact("w2", Some(baseline_w2))],
            vec![],
            vec![],
            3000,
            true,
        ),
    );
    assert_eq!(learned_of(&engine, "w1").0, Some(grown.w));
    assert!(
        frame_row(&retiled, "w1").effective_frame.expect("tiled").w >= grown.w,
        "floor reapplies after the excursion"
    );
}

// --- rapid float/unfloat burst replay (production 8tHpKS ticks) ---
//
// Replay of the captured sequence through the core producer: tiled baseline,
// alternating float/unfloat takes with asynchronous readbacks and a completed
// tiled write. Interleaved observations distinguish clamp and burst memory.

fn toggle_float(report: &mut WorldReportV4, window: &str, seq: u64, rect: Option<Rect>) {
    use crate::boundary::CoreCommand;
    use crate::world_report::WorldCommand;
    report.command_seq = Some(seq);
    report.command = Some(WorldCommand::Operation(CoreCommand::ToggleFloat {
        window: crate::directional::WindowSubject::Window(crate::directional::WindowId(
            window.to_owned(),
        )),
        float_rect: rect,
    }));
}

fn above_fact(window: &str, frame: Option<Rect>, above: bool) -> WindowFact {
    let mut out = fact(window, frame);
    out.above = Some(above);
    out
}

fn sticky_fact(window: &str, frame: Option<Rect>) -> WindowFact {
    let mut out = fact(window, frame);
    out.sticky = Some(true);
    out
}

fn transient_fact(window: &str, frame: Option<Rect>) -> WindowFact {
    let mut out = fact(window, frame);
    out.transient = Some(true);
    out
}

/// Null-sticky fact for the composed (no native capability) route:
/// projected sticky values grade to held without native support, so the
/// live row carries null while intent provenance drives placement.
fn composed_fact(window: &str, frame: Option<Rect>) -> WindowFact {
    let mut out = fact(window, frame);
    out.sticky = None;
    out
}

fn set_sticky(report: &mut WorldReportV4, window: &str, seq: u64, value: bool) {
    use crate::world_report::WorldCommand;
    report.command_seq = Some(seq);
    report.command = Some(WorldCommand::SetSticky {
        window: crate::directional::WindowSubject::Window(WindowId(window.to_owned())),
        value,
    });
}

#[test]
fn rapid_toggle_burst_ending_tile_reconverges() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let key = WindowId("w1".to_owned());
    // Baseline tiled.
    let first = accepted(
        &mut engine,
        &report(
            1,
            vec![above_fact("w1", Some(rect(0, 0, 800, 560)), false)],
            vec![],
            vec![],
            2400,
            true,
        ),
    );
    assert_eq!(
        frame_row(&first, "w1").frame_authority,
        ScopeAuthority::Controlled
    );
    let tiled = frame_row(&first, "w1").effective_frame.expect("tiled");
    let floated_target = rect(100, 100, 200, 150);
    // cmd1 float.
    let mut r2 = report(
        2,
        vec![above_fact("w1", Some(tiled), false)],
        vec![],
        vec![],
        2500,
        true,
    );
    toggle_float(&mut r2, "w1", 1, Some(floated_target));
    let r2r = accepted(&mut engine, &r2);
    assert!(frame_row(&r2r, "w1").floating);
    // cmd2 unfloat (A1: float write accepted, async readback).
    let mut r3 = report(
        3,
        vec![above_fact("w1", Some(floated_target), true)],
        vec![],
        vec![attempt(
            "w1",
            floated_target,
            FrameSetter::Accepted,
            Some(tiled),
            2600,
        )],
        2600,
        true,
    );
    toggle_float(&mut r3, "w1", 2, None);
    let r3r = accepted(&mut engine, &r3);
    assert!(!frame_row(&r3r, "w1").floating);
    assert_eq!(
        frame_row(&r3r, "w1").frame_authority,
        ScopeAuthority::Controlled
    );
    // Empty (A: unfloat write accepted, async readback) -> one clamp hold.
    let r4 = accepted(
        &mut engine,
        &report(
            4,
            vec![above_fact("w1", Some(floated_target), true)],
            vec![],
            vec![attempt(
                "w1",
                tiled,
                FrameSetter::Accepted,
                Some(floated_target),
                2700,
            )],
            2700,
            true,
        ),
    );
    assert!(is_hold(&r4, "w1"), "async unfloat mismatch holds once");
    assert!(
        engine
            .world
            .settlement
            .frames
            .get(&key)
            .is_some_and(|memory| memory.clamped),
        "clamp lane pins the async pair: {:?}",
        engine.world.settlement.frames.get(&key)
    );
    assert_eq!(
        engine
            .world
            .settlement
            .frame_bursts
            .get(&key)
            .map(|entry| entry.attempts),
        Some(1),
        "first tiled spend: {:?}",
        engine.world.settlement.frame_bursts.get(&key)
    );
    // cmd3 float re-arms the tiled budget and retains its placement token.
    let mut r5 = report(
        5,
        vec![above_fact("w1", Some(tiled), false)],
        vec![],
        vec![],
        2800,
        true,
    );
    toggle_float(&mut r5, "w1", 3, Some(floated_target));
    let r5r = accepted(&mut engine, &r5);
    assert!(frame_row(&r5r, "w1").floating);
    assert!(frame_row(&r5r, "w1").frame_operation.is_some());
    // cmd4 unfloat (B: float write accepted, async readback) -> controlled.
    let mut r6 = report(
        6,
        vec![above_fact("w1", Some(floated_target), true)],
        vec![],
        vec![attempt(
            "w1",
            floated_target,
            FrameSetter::Accepted,
            Some(tiled),
            2900,
        )],
        2900,
        true,
    );
    toggle_float(&mut r6, "w1", 4, None);
    let r6r = accepted(&mut engine, &r6);
    assert!(!frame_row(&r6r, "w1").floating);
    assert_eq!(
        frame_row(&r6r, "w1").frame_authority,
        ScopeAuthority::Controlled
    );
    assert!(
        !engine.world.settlement.frame_bursts.contains_key(&key),
        "float excursion re-arms the tiled burst: {:?}",
        engine.world.settlement.frame_bursts.get(&key)
    );
    // Empty (C: unfloat write converged fast) -> controlled; the cmd3/cmd4
    // excursion re-armed the budget, so this exact-converge spend opens a
    // fresh burst at one instead of wedging at two.
    let r7 = accepted(
        &mut engine,
        &report(
            7,
            vec![above_fact("w1", Some(tiled), true)],
            vec![],
            vec![attempt(
                "w1",
                tiled,
                FrameSetter::Accepted,
                Some(tiled),
                3000,
            )],
            3000,
            true,
        ),
    );
    assert_eq!(
        frame_row(&r7, "w1").frame_authority,
        ScopeAuthority::Controlled
    );
    assert_eq!(
        engine
            .world
            .settlement
            .frame_bursts
            .get(&key)
            .map(|entry| entry.attempts),
        Some(1),
        "re-armed burst spends fresh: {:?}",
        engine.world.settlement.frame_bursts.get(&key)
    );
    // cmd5 float.
    let mut r8 = report(
        8,
        vec![above_fact("w1", Some(tiled), false)],
        vec![],
        vec![],
        3100,
        true,
    );
    toggle_float(&mut r8, "w1", 5, Some(floated_target));
    let r8r = accepted(&mut engine, &r8);
    assert!(frame_row(&r8r, "w1").floating);
    assert!(frame_row(&r8r, "w1").frame_operation.is_some());
    // cmd6 unfloat (D) -> must reconverge to CONTROLLED tiled desire.
    let mut r9 = report(
        9,
        vec![above_fact("w1", Some(floated_target), true)],
        vec![],
        vec![attempt(
            "w1",
            floated_target,
            FrameSetter::Accepted,
            Some(tiled),
            3200,
        )],
        3200,
        true,
    );
    toggle_float(&mut r9, "w1", 6, None);
    let r9r = accepted(&mut engine, &r9);
    assert!(!frame_row(&r9r, "w1").floating);
    assert_eq!(frame_row(&r9r, "w1").effective_frame, Some(tiled));
    assert_eq!(
        frame_row(&r9r, "w1").frame_authority,
        ScopeAuthority::Controlled,
        "third unfloat must not wedge: bursts={:?} frames={:?}",
        engine.world.settlement.frame_bursts.get(&key),
        engine.world.settlement.frames.get(&key)
    );
    // Settlement converges on the latest desired frame.
    let r10 = accepted(
        &mut engine,
        &report(
            10,
            vec![above_fact("w1", Some(tiled), false)],
            vec![],
            vec![],
            3300,
            true,
        ),
    );
    assert_eq!(
        frame_row(&r10, "w1").frame_authority,
        ScopeAuthority::Controlled
    );
    assert_eq!(frame_row(&r10, "w1").effective_frame, Some(tiled));
}

#[test]
fn rapid_toggle_burst_ending_float_keeps_token() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let first = accepted(
        &mut engine,
        &report(
            1,
            vec![above_fact("w1", Some(rect(0, 0, 800, 560)), false)],
            vec![],
            vec![],
            2400,
            true,
        ),
    );
    let tiled = frame_row(&first, "w1").effective_frame.expect("tiled");
    let floated_target = rect(100, 100, 200, 150);
    let mut r2 = report(
        2,
        vec![above_fact("w1", Some(tiled), false)],
        vec![],
        vec![],
        2500,
        true,
    );
    toggle_float(&mut r2, "w1", 1, Some(floated_target));
    accepted(&mut engine, &r2);
    let mut r3 = report(
        3,
        vec![above_fact("w1", Some(floated_target), true)],
        vec![],
        vec![attempt(
            "w1",
            floated_target,
            FrameSetter::Accepted,
            Some(tiled),
            2600,
        )],
        2600,
        true,
    );
    toggle_float(&mut r3, "w1", 2, None);
    accepted(&mut engine, &r3);
    // Burst ends on a float: untouched float row with the placement token.
    let mut r4 = report(
        4,
        vec![above_fact("w1", Some(tiled), false)],
        vec![],
        vec![],
        2700,
        true,
    );
    toggle_float(&mut r4, "w1", 3, Some(floated_target));
    let r4r = accepted(&mut engine, &r4);
    let row = frame_row(&r4r, "w1");
    assert!(row.floating);
    assert_eq!(row.frame_authority, ScopeAuthority::Untouched);
    assert_eq!(row.effective_frame, Some(floated_target));
    assert!(row.frame_operation.is_some());
}

#[test]
fn rapid_toggle_odd_burst_ending_float_keeps_token() {
    // One spent tiled attempt (odd burst length), then a core float
    // excursion ending float: the placement token survives and the
    // excursion re-arms the tiled burst for the next re-tiling.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let key = WindowId("w1".to_owned());
    let first = accepted(
        &mut engine,
        &report(
            1,
            vec![above_fact("w1", Some(rect(0, 0, 800, 560)), false)],
            vec![],
            vec![],
            2400,
            true,
        ),
    );
    let tiled = frame_row(&first, "w1").effective_frame.expect("tiled");
    let drifted = shrink(tiled, 100);
    accepted(
        &mut engine,
        &report(
            2,
            vec![above_fact("w1", Some(drifted), false)],
            vec![],
            vec![attempt(
                "w1",
                tiled,
                FrameSetter::Refused,
                Some(drifted),
                2500,
            )],
            2500,
            true,
        ),
    );
    assert_eq!(
        engine
            .world
            .settlement
            .frame_bursts
            .get(&key)
            .map(|entry| entry.attempts),
        Some(1),
        "single tiled spend: {:?}",
        engine.world.settlement.frame_bursts.get(&key)
    );
    // Core float excursion ending float.
    let floated_target = rect(100, 100, 200, 150);
    let mut r3 = report(
        3,
        vec![above_fact("w1", Some(drifted), false)],
        vec![],
        vec![],
        2600,
        true,
    );
    toggle_float(&mut r3, "w1", 1, Some(floated_target));
    let r3r = accepted(&mut engine, &r3);
    assert!(frame_row(&r3r, "w1").floating);
    assert!(frame_row(&r3r, "w1").frame_operation.is_some());
    // Floating observe while native still shows the old frame (async):
    // untouched row with the token outstanding, budget re-armed.
    let r4r = accepted(
        &mut engine,
        &report(
            4,
            vec![above_fact("w1", Some(drifted), false)],
            vec![],
            vec![],
            2700,
            true,
        ),
    );
    let row = frame_row(&r4r, "w1");
    assert!(row.floating);
    assert_eq!(row.frame_authority, ScopeAuthority::Untouched);
    assert_eq!(row.effective_frame, Some(floated_target));
    assert!(row.frame_operation.is_some());
    assert!(
        !engine.world.settlement.frame_bursts.contains_key(&key),
        "float excursion re-arms: {:?}",
        engine.world.settlement.frame_bursts.get(&key)
    );
    // Converged observe proves the placement: the one-shot token spends
    // while the row keeps the float target.
    let r5r = accepted(
        &mut engine,
        &report(
            5,
            vec![above_fact("w1", Some(floated_target), true)],
            vec![],
            vec![],
            2800,
            true,
        ),
    );
    let row = frame_row(&r5r, "w1");
    assert!(row.floating);
    assert_eq!(row.effective_frame, Some(floated_target));
    assert_eq!(row.frame_operation, None);
    assert!(!engine.world.settlement.frame_bursts.contains_key(&key));
}

#[test]
fn rapid_toggle_exhausted_burst_ending_float_keeps_token() {
    // Two spent tiled attempts (even, exhausted burst), then a core float
    // excursion ending float: the exhausted budget must not veto the
    // placement token, and the excursion re-arms for the next re-tiling.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let key = WindowId("w1".to_owned());
    let first = accepted(
        &mut engine,
        &report(
            1,
            vec![above_fact("w1", Some(rect(0, 0, 800, 560)), false)],
            vec![],
            vec![],
            2400,
            true,
        ),
    );
    let tiled = frame_row(&first, "w1").effective_frame.expect("tiled");
    let drifted1 = shrink(tiled, 100);
    let drifted2 = shrink(tiled, 50);
    accepted(
        &mut engine,
        &report(
            2,
            vec![above_fact("w1", Some(drifted1), false)],
            vec![],
            vec![attempt(
                "w1",
                tiled,
                FrameSetter::Refused,
                Some(drifted1),
                2500,
            )],
            2500,
            true,
        ),
    );
    let spent = accepted(
        &mut engine,
        &report(
            3,
            vec![above_fact("w1", Some(drifted2), false)],
            vec![],
            vec![attempt(
                "w1",
                tiled,
                FrameSetter::Refused,
                Some(drifted2),
                2600,
            )],
            2600,
            true,
        ),
    );
    assert!(is_hold(&spent, "w1"), "exhausted burst holds");
    assert_eq!(
        engine
            .world
            .settlement
            .frame_bursts
            .get(&key)
            .map(|entry| entry.attempts),
        Some(2),
        "both retries spent: {:?}",
        engine.world.settlement.frame_bursts.get(&key)
    );
    // Core float excursion ending float: token issued despite exhaustion.
    let floated_target = rect(100, 100, 200, 150);
    let mut r4 = report(
        4,
        vec![above_fact("w1", Some(drifted2), false)],
        vec![],
        vec![],
        2700,
        true,
    );
    toggle_float(&mut r4, "w1", 1, Some(floated_target));
    let r4r = accepted(&mut engine, &r4);
    assert!(frame_row(&r4r, "w1").floating);
    assert!(frame_row(&r4r, "w1").frame_operation.is_some());
    // Floating observe while native still shows the old frame (async):
    // untouched row with the token outstanding, budget re-armed.
    let r5r = accepted(
        &mut engine,
        &report(
            5,
            vec![above_fact("w1", Some(drifted2), false)],
            vec![],
            vec![],
            2800,
            true,
        ),
    );
    let row = frame_row(&r5r, "w1");
    assert!(row.floating);
    assert_eq!(row.frame_authority, ScopeAuthority::Untouched);
    assert_eq!(row.effective_frame, Some(floated_target));
    assert!(row.frame_operation.is_some());
    assert!(
        !engine.world.settlement.frame_bursts.contains_key(&key),
        "float excursion re-arms: {:?}",
        engine.world.settlement.frame_bursts.get(&key)
    );
    // Converged observe proves the placement: the one-shot token spends
    // while the row keeps the float target.
    let r6r = accepted(
        &mut engine,
        &report(
            6,
            vec![above_fact("w1", Some(floated_target), true)],
            vec![],
            vec![],
            2900,
            true,
        ),
    );
    let row = frame_row(&r6r, "w1");
    assert!(row.floating);
    assert_eq!(row.effective_frame, Some(floated_target));
    assert_eq!(row.frame_operation, None);
    assert!(!engine.world.settlement.frame_bursts.contains_key(&key));
}

#[test]
fn rapid_toggle_sticky_excursion_rearms_with_gap_protection() {
    // Only accepted core placement transitions re-arm the tiled burst
    // budget. Observation gaps and native-only fact flaps (transient or
    // sticky with no command) keep it. One spent tiled attempt, a
    // minimized gap (keeps), a transient flap (keeps), a sticky flap with
    // no command (keeps), a tiled drift observe (Controlled, keeps), a
    // fresh spend reaching the two-attempt cap, then an accepted native
    // SetSticky that resets the budget. Tight timestamps keep every
    // eligible observation inside one drift burst (no proven quiet).
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let key = WindowId("w1".to_owned());
    let first = accepted(
        &mut engine,
        &report(
            1,
            vec![fact("w1", Some(rect(0, 0, 40, 90)))],
            vec![],
            vec![],
            0,
            true,
        ),
    );
    let desired = frame_row(&first, "w1").effective_frame.expect("tiled");
    let drifted = shrink(desired, 100);
    accepted(
        &mut engine,
        &report(
            2,
            vec![fact("w1", Some(drifted))],
            vec![],
            vec![attempt(
                "w1",
                desired,
                FrameSetter::Refused,
                Some(drifted),
                1000,
            )],
            1000,
            true,
        ),
    );
    assert_eq!(
        engine
            .world
            .settlement
            .frame_bursts
            .get(&key)
            .map(|entry| entry.attempts),
        Some(1),
        "single tiled spend: {:?}",
        engine.world.settlement.frame_bursts.get(&key)
    );
    // Minimized gap: continuity breaks but the count survives.
    accepted(
        &mut engine,
        &report(3, vec![minimized_fact("w1")], vec![], vec![], 1100, true),
    );
    let burst = engine
        .world
        .settlement
        .frame_bursts
        .get(&key)
        .expect("gap keeps budget");
    assert_eq!(burst.attempts, 1);
    assert_eq!(burst.last_change_ms, 0);
    // Transient flap with no command: keeps the budget.
    accepted(
        &mut engine,
        &report(
            4,
            vec![transient_fact("w1", Some(drifted))],
            vec![],
            vec![],
            1200,
            true,
        ),
    );
    assert_eq!(
        engine
            .world
            .settlement
            .frame_bursts
            .get(&key)
            .map(|entry| entry.attempts),
        Some(1),
        "transient flap keeps budget: {:?}",
        engine.world.settlement.frame_bursts.get(&key)
    );
    // Sticky flap with no command: keeps the budget (an accepted sticky
    // command resets; a native-only fact change never does).
    accepted(
        &mut engine,
        &report(
            5,
            vec![sticky_fact("w1", Some(drifted))],
            vec![],
            vec![],
            1300,
            true,
        ),
    );
    assert_eq!(
        engine
            .world
            .settlement
            .frame_bursts
            .get(&key)
            .map(|entry| entry.attempts),
        Some(1),
        "sticky flap keeps budget: {:?}",
        engine.world.settlement.frame_bursts.get(&key)
    );
    // Tiled reconvergence on the exact target publishes controlled with
    // the budget intact (exact echoes never spend).
    let observed = accepted(
        &mut engine,
        &report(
            6,
            vec![fact("w1", Some(desired))],
            vec![],
            vec![],
            1400,
            true,
        ),
    );
    assert_eq!(
        frame_row(&observed, "w1").frame_authority,
        ScopeAuthority::Controlled
    );
    assert_eq!(
        engine
            .world
            .settlement
            .frame_bursts
            .get(&key)
            .map(|entry| entry.attempts),
        Some(1),
        "observe keeps budget: {:?}",
        engine.world.settlement.frame_bursts.get(&key)
    );
    // A fresh refusal spends the kept budget to the two-attempt cap.
    let capped = accepted(
        &mut engine,
        &report(
            7,
            vec![fact("w1", Some(shrink(desired, 50)))],
            vec![],
            vec![attempt(
                "w1",
                desired,
                FrameSetter::Refused,
                Some(shrink(desired, 50)),
                1500,
            )],
            1500,
            true,
        ),
    );
    assert!(is_hold(&capped, "w1"), "second attempt caps");
    assert_eq!(
        engine
            .world
            .settlement
            .frame_bursts
            .get(&key)
            .map(|entry| entry.attempts),
        Some(2),
        "two-attempt cap intact: {:?}",
        engine.world.settlement.frame_bursts.get(&key)
    );
    // An accepted native SetSticky is an applied core placement
    // transition: the budget resets and sticky provenance records.
    let mut sticky_cmd = report(
        8,
        vec![fact("w1", Some(shrink(desired, 50)))],
        vec![],
        vec![],
        1600,
        true,
    );
    set_sticky(&mut sticky_cmd, "w1", 1, true);
    let (stuck_outcome, stuck_settlements) = engine.handle_report(&sticky_cmd, &[]);
    let WorldOutcome::Accepted(_stuck) = stuck_outcome else {
        panic!("expected accepted, got {stuck_outcome:?}");
    };
    assert_eq!(stuck_settlements.len(), 1);
    assert!(
        matches!(
            stuck_settlements[0].disposition,
            crate::world_report::CommandDisposition::Executed(None)
        ),
        "sticky command accepted: {:?}",
        stuck_settlements
    );
    assert!(
        !engine.world.settlement.frame_bursts.contains_key(&key),
        "accepted sticky transition re-arms: {:?}",
        engine.world.settlement.frame_bursts.get(&key)
    );
    assert_eq!(
        engine.world.intent.restored_sticky.get(&key),
        Some(&false),
        "sticky records the tiled prior"
    );
}

#[test]
fn composed_sticky_round_trip_rearms_burst() {
    // Composed sticky route (no native capability): spend to the cap,
    // accept SetSticky(true) (resets), unfloat back to tiled (resets),
    // then spend fresh from one.
    use crate::connection::HostCapabilities;
    let mut engine = WorldEngine::new_test_bound_with_capabilities(
        "gen-1",
        "adapter-1",
        HostCapabilities {
            native_sticky: false,
            window_suppression: true,
            maximize: true,
            ..HostCapabilities::default()
        },
    )
    .expect("generation");
    let key = WindowId("w1".to_owned());
    let first = accepted(
        &mut engine,
        &report(
            1,
            vec![composed_fact("w1", Some(rect(0, 0, 40, 90)))],
            vec![],
            vec![],
            0,
            true,
        ),
    );
    let desired = frame_row(&first, "w1").effective_frame.expect("tiled");
    let drifted = shrink(desired, 100);
    let redrifted = shrink(desired, 50);
    for (seq, frame, ms) in [(2u64, drifted, 1000u64), (3u64, redrifted, 1100u64)] {
        accepted(
            &mut engine,
            &report(
                seq,
                vec![composed_fact("w1", Some(frame))],
                vec![],
                vec![attempt(
                    "w1",
                    desired,
                    FrameSetter::Refused,
                    Some(frame),
                    ms,
                )],
                ms,
                true,
            ),
        );
    }
    assert_eq!(
        engine
            .world
            .settlement
            .frame_bursts
            .get(&key)
            .map(|entry| entry.attempts),
        Some(2),
        "spent to cap: {:?}",
        engine.world.settlement.frame_bursts.get(&key)
    );
    // Accepted composed SetSticky(true) resets the exhausted budget.
    let mut sticky_on = report(
        4,
        vec![composed_fact("w1", Some(redrifted))],
        vec![],
        vec![],
        1200,
        true,
    );
    set_sticky(&mut sticky_on, "w1", 1, true);
    let (on_outcome, on_settlements) = engine.handle_report(&sticky_on, &[]);
    let WorldOutcome::Accepted(on_reply) = on_outcome else {
        panic!("expected accepted, got {on_outcome:?}");
    };
    assert_eq!(on_settlements.len(), 1);
    assert!(
        matches!(
            on_settlements[0].disposition,
            crate::world_report::CommandDisposition::Executed(None)
        ),
        "composed sticky accepted: {:?}",
        on_settlements
    );
    assert!(
        !engine.world.settlement.frame_bursts.contains_key(&key),
        "accepted sticky-on re-arms: {:?}",
        engine.world.settlement.frame_bursts.get(&key)
    );
    assert!(
        engine.world.intent.restored_sticky.contains_key(&key),
        "sticky provenance records"
    );
    assert!(
        frame_row(&on_reply, "w1").floating,
        "sticky-on floats the carrier"
    );
    // Accepted unfloat back to tiled resets again and reconverges.
    let mut unfloat = report(
        5,
        vec![composed_fact("w1", Some(desired))],
        vec![],
        vec![],
        1300,
        true,
    );
    toggle_float(&mut unfloat, "w1", 2, None);
    let (off_outcome, off_settlements) = engine.handle_report(&unfloat, &[]);
    let WorldOutcome::Accepted(off_reply) = off_outcome else {
        panic!("expected accepted, got {off_outcome:?}");
    };
    assert_eq!(
        off_settlements.first().map(|s| s.disposition.clone()),
        Some(crate::world_report::CommandDisposition::Executed(Some(
            crate::world_report::CommandResult::Float {
                window: key.clone(),
                rect: None,
                no_space: false,
            },
        ))),
        "unfloat publishes the applied withdraw result"
    );
    assert!(!frame_row(&off_reply, "w1").floating);
    assert_eq!(
        frame_row(&off_reply, "w1").frame_authority,
        ScopeAuthority::Controlled
    );
    assert!(
        !engine.world.settlement.frame_bursts.contains_key(&key),
        "accepted unfloat re-arms: {:?}",
        engine.world.settlement.frame_bursts.get(&key)
    );
    // A fresh refusal spends the re-armed budget from one.
    accepted(
        &mut engine,
        &report(
            6,
            vec![composed_fact("w1", Some(drifted))],
            vec![],
            vec![attempt(
                "w1",
                desired,
                FrameSetter::Refused,
                Some(drifted),
                1400,
            )],
            1400,
            true,
        ),
    );
    assert_eq!(
        engine
            .world
            .settlement
            .frame_bursts
            .get(&key)
            .map(|entry| entry.attempts),
        Some(1),
        "re-armed burst spends fresh: {:?}",
        engine.world.settlement.frame_bursts.get(&key)
    );
}

#[test]
fn float_command_refusal_keeps_budget_over_observation_gap() {
    // A float command issued against an observation gap (minimized or
    // unreadable fact) is refused on partial observation and keeps the
    // tiled burst budget: no placement transition applies, so nothing
    // re-arms. (An accepted float would reset despite the gap; that
    // outcome is covered by the sticky round-trip and rapid-toggle
    // tests. This test pins the verified refusal shape.)
    for (label, gap) in [
        ("minimized", minimized_fact("w1")),
        ("unreadable", fact("w1", None)),
    ] {
        let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
        let key = WindowId("w1".to_owned());
        let target = rect(100, 100, 200, 150);
        let first = accepted(
            &mut engine,
            &report(
                1,
                vec![fact("w1", Some(rect(0, 0, 40, 90)))],
                vec![],
                vec![],
                0,
                true,
            ),
        );
        let desired = frame_row(&first, "w1").effective_frame.expect("tiled");
        let drifted = shrink(desired, 100);
        accepted(
            &mut engine,
            &report(
                2,
                vec![fact("w1", Some(drifted))],
                vec![],
                vec![attempt(
                    "w1",
                    desired,
                    FrameSetter::Refused,
                    Some(drifted),
                    1000,
                )],
                1000,
                true,
            ),
        );
        assert_eq!(
            engine
                .world
                .settlement
                .frame_bursts
                .get(&key)
                .map(|entry| entry.attempts),
            Some(1),
            "{label}: single tiled spend"
        );
        let mut floated = report(3, vec![gap], vec![], vec![], 1100, true);
        toggle_float(&mut floated, "w1", 1, Some(target));
        match engine.handle_report(&floated, &[]) {
            (WorldOutcome::Accepted(reply), settlements) => {
                assert!(
                    !frame_row(&reply, "w1").floating,
                    "{label}: gap float must not place"
                );
                assert!(
                    matches!(
                        settlements.first().map(|s| &s.disposition),
                        Some(&crate::world_report::CommandDisposition::Refused(_))
                    ),
                    "{label}: gap float refuses: {:?}",
                    settlements
                );
                assert_eq!(
                    engine
                        .world
                        .settlement
                        .frame_bursts
                        .get(&key)
                        .map(|entry| entry.attempts),
                    Some(1),
                    "{label}: refused float keeps budget: {:?}",
                    engine.world.settlement.frame_bursts.get(&key)
                );
            }
            (WorldOutcome::Rejected { kind, message }, _) => {
                assert_eq!(
                    engine
                        .world
                        .settlement
                        .frame_bursts
                        .get(&key)
                        .map(|entry| entry.attempts),
                    Some(1),
                    "{label}: snapshot refusal ({kind} {message}) keeps budget: {:?}",
                    engine.world.settlement.frame_bursts.get(&key)
                );
            }
            other => panic!("{label}: unexpected outcome {other:?}"),
        }
    }
}

// --- frame-burst anti-loop bound (two attempts per observed-change burst) ---
fn is_hold(reply: &crate::world_report::WorldReplyV4, window: &str) -> bool {
    frame_row(reply, window).frame_authority == ScopeAuthority::Hold(HoldReason::ConstraintClamp)
}

fn shrink(rect: Rect, dw: i32) -> Rect {
    Rect {
        x: rect.x,
        y: rect.y,
        w: rect.w - dw,
        h: rect.h,
    }
}

#[test]
fn admission_exact_readback_then_center_drift_uses_only_burst_budget() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let first = accepted(
        &mut engine,
        &report(
            1,
            vec![fact("w1", Some(rect(0, 0, 40, 90)))],
            vec![],
            vec![],
            800,
            true,
        ),
    );
    let full = frame_row(&first, "w1").effective_frame.expect("full tile");
    let admission = accepted(
        &mut engine,
        &report(
            2,
            vec![
                fact("w1", Some(full)),
                fact(
                    "w2",
                    Some(rect(full.x + full.w / 4, full.y, full.w / 2, full.h)),
                ),
            ],
            vec![],
            vec![],
            900,
            true,
        ),
    );
    let left = frame_row(&admission, "w1")
        .effective_frame
        .expect("left tile");
    let right = frame_row(&admission, "w2");
    assert_eq!(right.frame_authority, ScopeAuthority::Controlled);
    let desired = right.effective_frame.expect("right tile");
    assert!(left.x + left.w <= desired.x);
    let centered = Rect {
        x: left.x + (desired.x - left.x) / 2,
        ..desired
    };
    assert_ne!(centered, desired);
    let key = WindowId("w2".to_owned());

    // Each write reaches the right tile synchronously, but the staged
    // snapshot shows the same-size window back in the center.
    for (seq, clock, count, authority) in [
        (3, 1000, 1, ScopeAuthority::Controlled),
        (
            4,
            1100,
            2,
            ScopeAuthority::Hold(HoldReason::ConstraintClamp),
        ),
    ] {
        let reply = accepted(
            &mut engine,
            &report(
                seq,
                vec![fact("w1", Some(left)), fact("w2", Some(centered))],
                vec![],
                vec![attempt(
                    "w2",
                    desired,
                    FrameSetter::Accepted,
                    Some(desired),
                    clock,
                )],
                clock,
                true,
            ),
        );
        let row = frame_row(&reply, "w2");
        assert_eq!(row.effective_frame, Some(desired));
        assert_eq!(row.frame_authority, authority);
        assert!(!engine.world.settlement.frames.contains_key(&key));
        assert_eq!(learned_of(&engine, "w2"), (None, None));
        let burst = engine
            .world
            .settlement
            .frame_bursts
            .get(&key)
            .expect("each accepted attempt spends budget");
        assert_eq!(burst.desired, desired);
        assert_eq!(burst.attempts, count);
    }
}

#[test]
fn burst_two_attempt_cap_holds_despite_redrift() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let first = accepted(
        &mut engine,
        &report(
            1,
            vec![fact("w1", Some(rect(0, 0, 40, 90)))],
            vec![],
            vec![],
            0,
            true,
        ),
    );
    let desired = frame_row(&first, "w1").effective_frame.expect("tiled");
    let r1 = shrink(desired, 100);
    let r2 = shrink(desired, 50);
    let r3 = shrink(desired, 70);
    // Two refused attempts inside one fast drift burst (readable facts, so
    // the transient lane alone would expire 500ms after ms=1100).
    accepted(
        &mut engine,
        &report(
            2,
            vec![fact("w1", Some(r1))],
            vec![],
            vec![attempt("w1", desired, FrameSetter::Refused, Some(r1), 1000)],
            1000,
            true,
        ),
    );
    accepted(
        &mut engine,
        &report(
            3,
            vec![fact("w1", Some(r2))],
            vec![],
            vec![attempt("w1", desired, FrameSetter::Refused, Some(r2), 1100)],
            1100,
            true,
        ),
    );
    // Still inside continuous observed change: every publish stays held.
    // Every report drifts, so the transient lane re-arms on the changed
    // pair (expiring outright past ms=1600): only the burst bound can hold.
    for (seq, clock, frame) in [
        (4u64, 1200u64, r3),
        (5, 1300, r1),
        (6, 1400, r2),
        (7, 1500, r3),
        (8, 1600, r1),
        (9, 1700, r2),
        (10, 1800, r3),
    ] {
        let reply = accepted(
            &mut engine,
            &report(
                seq,
                vec![fact("w1", Some(frame))],
                vec![],
                vec![],
                clock,
                true,
            ),
        );
        assert!(is_hold(&reply, "w1"), "drift stays held at ms={clock}");
    }
    // A lost-ack redelivery of the consumed ms=1100 attempt is ignored and
    // changes nothing: still held, still no new budget.
    let redelivered = attempt("w1", desired, FrameSetter::Refused, Some(r2), 1100);
    let replayed = accepted(
        &mut engine,
        &report(
            11,
            vec![fact("w1", Some(r1))],
            vec![],
            vec![redelivered],
            1900,
            true,
        ),
    );
    assert!(is_hold(&replayed, "w1"), "stale redelivery stays held");
}

#[test]
fn burst_quiet_stability_rearms() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let first = accepted(
        &mut engine,
        &report(
            1,
            vec![fact("w1", Some(rect(0, 0, 40, 90)))],
            vec![],
            vec![],
            0,
            true,
        ),
    );
    let desired = frame_row(&first, "w1").effective_frame.expect("tiled");
    let held = shrink(desired, 100);
    accepted(
        &mut engine,
        &report(
            2,
            vec![fact("w1", Some(held))],
            vec![],
            vec![attempt(
                "w1",
                desired,
                FrameSetter::Refused,
                Some(held),
                1000,
            )],
            1000,
            true,
        ),
    );
    let third = accepted(
        &mut engine,
        &report(
            3,
            vec![fact("w1", Some(held))],
            vec![],
            vec![attempt(
                "w1",
                desired,
                FrameSetter::Refused,
                Some(held),
                1100,
            )],
            1100,
            true,
        ),
    );
    assert!(is_hold(&third, "w1"), "exhausted burst holds");
    // Stable observation plus time past both lanes reopens the budget with
    // no timer: the transient backoff (1000ms from ms=1100) has expired and
    // the quiet gap (1000 -> 2200) rearms the burst.
    let fourth = accepted(
        &mut engine,
        &report(4, vec![fact("w1", Some(held))], vec![], vec![], 2200, true),
    );
    assert_eq!(
        frame_row(&fourth, "w1").frame_authority,
        ScopeAuthority::Controlled
    );
    // A fresh retry after rearm consumes a new budget cleanly.
    let fifth = accepted(
        &mut engine,
        &report(
            5,
            vec![fact("w1", Some(held))],
            vec![],
            vec![attempt(
                "w1",
                desired,
                FrameSetter::Refused,
                Some(held),
                2300,
            )],
            2300,
            true,
        ),
    );
    assert!(is_hold(&fifth, "w1"), "fresh retry re-suppresses");
}

#[test]
fn burst_layout_target_change_rearms() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let first = accepted(
        &mut engine,
        &report(1, two_facts(), vec![], vec![], 0, true),
    );
    let desired = frame_row(&first, "w1").effective_frame.expect("tiled");
    let sibling = frame_row(&first, "w2").effective_frame.expect("tiled");
    let r1 = shrink(desired, 100);
    let r2 = shrink(desired, 50);
    accepted(
        &mut engine,
        &report(
            2,
            vec![fact("w1", Some(r1)), fact("w2", Some(sibling))],
            vec![],
            vec![attempt("w1", desired, FrameSetter::Refused, Some(r1), 1000)],
            1000,
            true,
        ),
    );
    let third = accepted(
        &mut engine,
        &report(
            3,
            vec![fact("w1", Some(r2)), fact("w2", Some(sibling))],
            vec![],
            vec![attempt("w1", desired, FrameSetter::Refused, Some(r2), 1100)],
            1100,
            true,
        ),
    );
    assert!(is_hold(&third, "w1"), "exhausted burst holds");
    // Closing the sibling regrows the w1 tile: a new desired target drops
    // the old budget even though the observation never matched.
    let fourth = accepted(
        &mut engine,
        &report(
            4,
            vec![fact("w1", Some(r2))],
            vec!["w2"],
            vec![],
            1200,
            true,
        ),
    );
    let row = frame_row(&fourth, "w1");
    assert_eq!(row.frame_authority, ScopeAuthority::Controlled);
    assert_ne!(
        row.effective_frame.expect("tiled"),
        desired,
        "sibling close regrows the tile"
    );
}

#[test]
fn burst_zero_clock_never_time_rearms() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let first = accepted(
        &mut engine,
        &report(
            1,
            vec![fact("w1", Some(rect(0, 0, 40, 90)))],
            vec![],
            vec![],
            0,
            true,
        ),
    );
    let desired = frame_row(&first, "w1").effective_frame.expect("tiled");
    let r1 = shrink(desired, 100);
    let r2 = shrink(desired, 50);
    let r3 = shrink(desired, 70);
    // First attempt: budget opens (a transient never suppresses at now=0).
    let second = accepted(
        &mut engine,
        &report(
            2,
            vec![fact("w1", Some(r1))],
            vec![],
            vec![attempt("w1", desired, FrameSetter::Refused, Some(r1), 1000)],
            0,
            true,
        ),
    );
    assert_eq!(
        frame_row(&second, "w1").frame_authority,
        ScopeAuthority::Controlled
    );
    // Second attempt exhausts the budget; with no clock the gate can never
    // time-rearm, so every later publish holds fail-closed.
    let third = accepted(
        &mut engine,
        &report(
            3,
            vec![fact("w1", Some(r2))],
            vec![],
            vec![attempt("w1", desired, FrameSetter::Refused, Some(r2), 1100)],
            0,
            true,
        ),
    );
    assert!(is_hold(&third, "w1"), "zero clock holds after two attempts");
    let fourth = accepted(
        &mut engine,
        &report(4, vec![fact("w1", Some(r3))], vec![], vec![], 0, true),
    );
    assert!(is_hold(&fourth, "w1"), "zero clock never reopens");
}

#[test]
fn burst_stale_redelivery_does_not_consume_budget() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let first = accepted(
        &mut engine,
        &report(
            1,
            vec![fact("w1", Some(rect(0, 0, 40, 90)))],
            vec![],
            vec![],
            0,
            true,
        ),
    );
    let desired = frame_row(&first, "w1").effective_frame.expect("tiled");
    let r1 = shrink(desired, 100);
    let r2 = shrink(desired, 50);
    let r3 = shrink(desired, 70);
    let old = attempt("w1", desired, FrameSetter::Refused, Some(r1), 1000);
    accepted(
        &mut engine,
        &report(
            2,
            vec![fact("w1", Some(r1))],
            vec![],
            vec![old.clone()],
            1000,
            true,
        ),
    );
    // Redelivering the consumed attempt while the frame drifts is stale: it
    // must not spend budget, so the reply stays controlled (burst count is
    // still one, transient pair changed).
    let third = accepted(
        &mut engine,
        &report(3, vec![fact("w1", Some(r2))], vec![], vec![old], 1100, true),
    );
    assert_eq!(
        frame_row(&third, "w1").frame_authority,
        ScopeAuthority::Controlled
    );
    // The second FRESH attempt exhausts the budget.
    let fourth = accepted(
        &mut engine,
        &report(
            4,
            vec![fact("w1", Some(r2))],
            vec![],
            vec![attempt("w1", desired, FrameSetter::Refused, Some(r2), 1200)],
            1200,
            true,
        ),
    );
    assert!(is_hold(&fourth, "w1"), "second fresh attempt holds");
    // Drift continues inside the burst, past the transient backoff
    // (500ms from ms=1200): the burst bound alone must hold. Had the stale
    // redelivery consumed, the counts would differ but the visible proof is
    // the controlled third report above plus this hold.
    let fifth = accepted(
        &mut engine,
        &report(5, vec![fact("w1", Some(r3))], vec![], vec![], 1300, true),
    );
    assert!(
        is_hold(&fifth, "w1"),
        "drift holds after two fresh attempts"
    );
    let sixth = accepted(
        &mut engine,
        &report(6, vec![fact("w1", Some(r1))], vec![], vec![], 1750, true),
    );
    assert!(is_hold(&sixth, "w1"), "burst alone holds past transient");
}

#[test]
fn burst_sibling_shares_unaffected() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let first = accepted(
        &mut engine,
        &report(1, two_facts(), vec![], vec![], 0, true),
    );
    let desired = frame_row(&first, "w1").effective_frame.expect("tiled");
    let sibling = frame_row(&first, "w2").effective_frame.expect("tiled");
    let r1 = shrink(desired, 100);
    let r2 = shrink(desired, 50);
    let r3 = shrink(desired, 70);
    accepted(
        &mut engine,
        &report(
            2,
            vec![fact("w1", Some(r1)), fact("w2", Some(sibling))],
            vec![],
            vec![attempt("w1", desired, FrameSetter::Refused, Some(r1), 1000)],
            1000,
            true,
        ),
    );
    accepted(
        &mut engine,
        &report(
            3,
            vec![fact("w1", Some(r2)), fact("w2", Some(sibling))],
            vec![],
            vec![attempt("w1", desired, FrameSetter::Refused, Some(r2), 1100)],
            1100,
            true,
        ),
    );
    // Keep w1 drifting in small steps so continuity never breaks, past the
    // transient backoff: w1 stays held while the untouched sibling publishes
    // controlled with a stable target.
    for (seq, clock, frame) in [
        (4u64, 1200u64, r3),
        (5, 1300, r1),
        (6, 1400, r2),
        (7, 1500, r3),
        (8, 1650, r1),
    ] {
        let reply = accepted(
            &mut engine,
            &report(
                seq,
                vec![fact("w1", Some(frame)), fact("w2", Some(sibling))],
                vec![],
                vec![],
                clock,
                true,
            ),
        );
        assert!(is_hold(&reply, "w1"), "w1 stays held at ms={clock}");
        assert_eq!(
            frame_row(&reply, "w2").frame_authority,
            ScopeAuthority::Controlled,
            "sibling unaffected at ms={clock}"
        );
        assert_eq!(
            frame_row(&reply, "w2").effective_frame.expect("tiled"),
            sibling,
            "sibling target stable at ms={clock}"
        );
    }
}

#[test]
fn burst_close_prunes_budget() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let first = accepted(
        &mut engine,
        &report(
            1,
            vec![fact("w1", Some(rect(0, 0, 40, 90)))],
            vec![],
            vec![],
            0,
            true,
        ),
    );
    let desired = frame_row(&first, "w1").effective_frame.expect("tiled");
    accepted(
        &mut engine,
        &report(
            2,
            vec![fact("w1", Some(shrink(desired, 100)))],
            vec![],
            vec![attempt(
                "w1",
                desired,
                FrameSetter::Refused,
                Some(shrink(desired, 100)),
                1000,
            )],
            1000,
            true,
        ),
    );
    accepted(
        &mut engine,
        &report(
            3,
            vec![fact("w1", Some(shrink(desired, 50)))],
            vec![],
            vec![attempt(
                "w1",
                desired,
                FrameSetter::Refused,
                Some(shrink(desired, 50)),
                1100,
            )],
            1100,
            true,
        ),
    );
    // Explicit close prunes the budget with the other frame maps.
    accepted(
        &mut engine,
        &report(4, vec![], vec!["w1"], vec![], 1200, true),
    );
    // A returning lifetime with the same id starts with a clean budget.
    let fifth = accepted(
        &mut engine,
        &report(
            5,
            vec![fact("w1", Some(rect(0, 0, 40, 90)))],
            vec![],
            vec![],
            1300,
            true,
        ),
    );
    assert_eq!(
        frame_row(&fifth, "w1").frame_authority,
        ScopeAuthority::Controlled
    );
}

#[test]
fn burst_float_attempts_never_acquire_tiled_budget() {
    use crate::boundary::CoreCommand;
    use crate::world_report::WorldCommand;
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    accepted(
        &mut engine,
        &report(
            1,
            vec![fact("w1", Some(rect(0, 0, 40, 90)))],
            vec![],
            vec![],
            0,
            true,
        ),
    );
    let target = rect(600, 400, 150, 120);
    let mut floated = report(
        2,
        vec![fact("w1", Some(rect(0, 0, 40, 90)))],
        vec![],
        vec![],
        0,
        true,
    );
    floated.command_seq = Some(9);
    floated.command = Some(WorldCommand::Operation(CoreCommand::ToggleFloat {
        window: crate::directional::WindowSubject::Window(crate::directional::WindowId(
            "w1".to_owned(),
        )),
        float_rect: Some(target),
    }));
    floated.request_id = "req-2".to_owned();
    let placed = accepted(&mut engine, &floated);
    assert!(frame_row(&placed, "w1").floating);
    // Failed placements against a floating lifetime never enter the tiled
    // burst budget, and the float path never consults it: the row keeps its
    // retained target with untouched authority past every backoff.
    let drifting = || {
        let mut floating = fact("w1", Some(rect(10, 10, 150, 120)));
        floating.transient = Some(true);
        floating
    };
    accepted(
        &mut engine,
        &report(
            3,
            vec![drifting()],
            vec![],
            vec![attempt(
                "w1",
                target,
                FrameSetter::Refused,
                Some(rect(0, 0, 40, 90)),
                1000,
            )],
            1000,
            true,
        ),
    );
    accepted(
        &mut engine,
        &report(
            4,
            vec![drifting()],
            vec![],
            vec![attempt(
                "w1",
                target,
                FrameSetter::Refused,
                Some(rect(10, 10, 150, 120)),
                1100,
            )],
            1100,
            true,
        ),
    );
    let fifth = accepted(
        &mut engine,
        &report(5, vec![drifting()], vec![], vec![], 2200, true),
    );
    let row = frame_row(&fifth, "w1");
    assert!(row.floating);
    assert_eq!(row.effective_frame, Some(target));
    assert_eq!(row.frame_authority, ScopeAuthority::Untouched);
}

#[test]
fn burst_accepted_exact_readback_spends_budget() {
    // Async accepted shape: the synchronous readback proves the write
    // landed exactly at target while the later staged fact holds the
    // app-pulled size. The accepted attempt spends burst budget like any
    // other setter and, absent a corroborated mismatch, authorizes one
    // correction; the second attempt spends the last retry and holds.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let first = accepted(
        &mut engine,
        &report(
            1,
            vec![fact("w1", Some(rect(0, 0, 40, 90)))],
            vec![],
            vec![],
            0,
            true,
        ),
    );
    let desired = frame_row(&first, "w1").effective_frame.expect("tiled");
    let held = shrink(desired, 100);
    let second = accepted(
        &mut engine,
        &report(
            2,
            vec![fact("w1", Some(held))],
            vec![],
            vec![attempt(
                "w1",
                desired,
                FrameSetter::Accepted,
                Some(desired),
                1000,
            )],
            1000,
            true,
        ),
    );
    let burst = engine
        .world
        .settlement
        .frame_bursts
        .get(&WindowId("w1".to_owned()))
        .expect("accepted attempt spends budget");
    assert_eq!(burst.attempts, 1);
    assert_eq!(burst.desired, desired);
    assert_eq!(
        frame_row(&second, "w1").frame_authority,
        ScopeAuthority::Controlled,
        "the first exact-readback attempt authorizes a correction"
    );
    assert_eq!(frame_row(&second, "w1").effective_frame, Some(desired));
    assert!(engine.world.settlement.frames.is_empty());
    // A second exact-readback attempt in the same burst spends the last
    // retry; the hold is the burst budget, not a clamp.
    let drifted = shrink(desired, 50);
    let third = accepted(
        &mut engine,
        &report(
            3,
            vec![fact("w1", Some(drifted))],
            vec![],
            vec![attempt(
                "w1",
                desired,
                FrameSetter::Accepted,
                Some(desired),
                1100,
            )],
            1100,
            true,
        ),
    );
    assert_eq!(
        engine
            .world
            .settlement
            .frame_bursts
            .get(&WindowId("w1".to_owned()))
            .expect("budget retained")
            .attempts,
        2
    );
    assert!(is_hold(&third, "w1"));
    assert!(engine.world.settlement.frames.is_empty());
    // A >=500ms quiet gap in observed changes re-arms the budget: the
    // unchanged target becomes actionable again. This distinguishes the
    // burst hold from a stable clamp, which the corroborated control test
    // keeps held past quiet.
    let rearmed = accepted(
        &mut engine,
        &report(
            4,
            vec![fact("w1", Some(drifted))],
            vec![],
            vec![],
            1600,
            true,
        ),
    );
    assert_eq!(
        frame_row(&rearmed, "w1").frame_authority,
        ScopeAuthority::Controlled
    );
    assert_eq!(frame_row(&rearmed, "w1").effective_frame, Some(desired));
    assert!(engine.world.settlement.frames.is_empty());
    assert_eq!(
        engine
            .world
            .settlement
            .frame_bursts
            .get(&WindowId("w1".to_owned()))
            .expect("budget retained")
            .attempts,
        0
    );
}

#[test]
fn burst_exact_echo_then_redrift_preserves_budget() {
    // An exact target echo refreshes continuity without resetting the
    // count; a fast redrift inside the burst preserves it too.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let first = accepted(
        &mut engine,
        &report(
            1,
            vec![fact("w1", Some(rect(0, 0, 40, 90)))],
            vec![],
            vec![],
            0,
            true,
        ),
    );
    let desired = frame_row(&first, "w1").effective_frame.expect("tiled");
    let key = WindowId("w1".to_owned());
    let drifted = shrink(desired, 50);
    accepted(
        &mut engine,
        &report(
            2,
            vec![fact("w1", Some(desired))],
            vec![],
            vec![attempt(
                "w1",
                desired,
                FrameSetter::Accepted,
                Some(desired),
                1000,
            )],
            1000,
            true,
        ),
    );
    assert_eq!(
        engine
            .world
            .settlement
            .frame_bursts
            .get(&key)
            .expect("budget spent")
            .attempts,
        1
    );
    // Exact target echo with no attempt: controlled, count kept.
    let third = accepted(
        &mut engine,
        &report(
            3,
            vec![fact("w1", Some(desired))],
            vec![],
            vec![],
            1100,
            true,
        ),
    );
    assert_eq!(
        frame_row(&third, "w1").frame_authority,
        ScopeAuthority::Controlled
    );
    let burst = engine
        .world
        .settlement
        .frame_bursts
        .get(&key)
        .expect("echo keeps budget");
    assert_eq!(burst.attempts, 1);
    assert_eq!(burst.observed, desired);
    // Fast redrift inside the burst: controlled, still no reset.
    let fourth = accepted(
        &mut engine,
        &report(
            4,
            vec![fact("w1", Some(drifted))],
            vec![],
            vec![],
            1200,
            true,
        ),
    );
    assert_eq!(
        frame_row(&fourth, "w1").frame_authority,
        ScopeAuthority::Controlled
    );
    assert_eq!(
        engine
            .world
            .settlement
            .frame_bursts
            .get(&key)
            .expect("redrift keeps budget")
            .attempts,
        1
    );
    // The second fresh attempt spends the last retry and holds.
    let fifth = accepted(
        &mut engine,
        &report(
            5,
            vec![fact("w1", Some(drifted))],
            vec![],
            vec![attempt(
                "w1",
                desired,
                FrameSetter::Refused,
                Some(drifted),
                1300,
            )],
            1300,
            true,
        ),
    );
    assert_eq!(
        engine
            .world
            .settlement
            .frame_bursts
            .get(&key)
            .expect("budget spent")
            .attempts,
        2
    );
    assert!(is_hold(&fifth, "w1"));
    // Even after exhaustion, an exact observation clears pair suppression
    // without clearing the burst: another fast redrift remains held.
    accepted(
        &mut engine,
        &report(
            6,
            vec![fact("w1", Some(desired))],
            vec![],
            vec![],
            1400,
            true,
        ),
    );
    let seventh = accepted(
        &mut engine,
        &report(
            7,
            vec![fact("w1", Some(drifted))],
            vec![],
            vec![],
            1500,
            true,
        ),
    );
    assert!(is_hold(&seventh, "w1"));
}

#[test]
fn burst_observation_gap_never_manufactures_quiet() {
    // Minimized then unreadable gaps break continuity (timestamp clears)
    // without spending budget; resuming on a changed frame thousands of
    // milliseconds later proves no quiet, so the count survives.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let first = accepted(
        &mut engine,
        &report(
            1,
            vec![fact("w1", Some(rect(0, 0, 40, 90)))],
            vec![],
            vec![],
            0,
            true,
        ),
    );
    let desired = frame_row(&first, "w1").effective_frame.expect("tiled");
    let key = WindowId("w1".to_owned());
    let held = shrink(desired, 100);
    let drifted = shrink(desired, 50);
    accepted(
        &mut engine,
        &report(
            2,
            vec![fact("w1", Some(held))],
            vec![],
            vec![attempt(
                "w1",
                desired,
                FrameSetter::Refused,
                Some(held),
                1000,
            )],
            1000,
            true,
        ),
    );
    assert_eq!(
        engine
            .world
            .settlement
            .frame_bursts
            .get(&key)
            .expect("budget spent")
            .attempts,
        1
    );
    // Minimized gap with long elapsed time: continuity breaks, count kept.
    accepted(
        &mut engine,
        &report(3, vec![minimized_fact("w1")], vec![], vec![], 6000, true),
    );
    let burst = engine
        .world
        .settlement
        .frame_bursts
        .get(&key)
        .expect("gap keeps budget");
    assert_eq!(burst.attempts, 1);
    assert_eq!(burst.last_change_ms, 0);
    // Unreadable gap, still later: still broken, still kept.
    accepted(
        &mut engine,
        &report(4, vec![fact("w1", None)], vec![], vec![], 9000, true),
    );
    let burst = engine
        .world
        .settlement
        .frame_bursts
        .get(&key)
        .expect("gap keeps budget");
    assert_eq!(burst.attempts, 1);
    assert_eq!(burst.last_change_ms, 0);
    // Resume on a changed frame long after: no quiet can be proven across
    // the gap, so no reset even though 9000ms elapsed.
    let fifth = accepted(
        &mut engine,
        &report(
            5,
            vec![fact("w1", Some(drifted))],
            vec![],
            vec![],
            10000,
            true,
        ),
    );
    assert_eq!(
        frame_row(&fifth, "w1").frame_authority,
        ScopeAuthority::Controlled
    );
    assert_eq!(
        engine
            .world
            .settlement
            .frame_bursts
            .get(&key)
            .expect("resume keeps budget")
            .attempts,
        1
    );
    // The next fresh attempt still spends the final retry.
    let resumed = frame_row(&fifth, "w1").effective_frame.expect("tiled");
    let sixth = accepted(
        &mut engine,
        &report(
            6,
            vec![fact("w1", Some(drifted))],
            vec![],
            vec![attempt(
                "w1",
                resumed,
                FrameSetter::Refused,
                Some(drifted),
                10100,
            )],
            10100,
            true,
        ),
    );
    assert!(is_hold(&sixth, "w1"));
}
