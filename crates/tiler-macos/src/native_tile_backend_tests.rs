#![cfg(test)]
//! Mechanical split of `native_tile_backend.rs` cfg tests (no behavior change).
use crate::native_tile_backend::*;

const INTERVAL: u64 = 1_000;

#[test]
fn backstop_covers_missed_notifications_after_one_interval() {
    // Silence is the minimize/close defect: zero notifications after
    // the last read must still reread once the interval elapses.
    assert!(!scoped_backstop_due(
        false,
        false,
        0,
        Some(0),
        None,
        INTERVAL
    ));
    assert!(!scoped_backstop_due(
        false,
        false,
        999,
        Some(0),
        None,
        INTERVAL
    ));
    assert!(scoped_backstop_due(
        false,
        false,
        1_000,
        Some(0),
        None,
        INTERVAL
    ));
    assert!(scoped_backstop_due(
        false,
        false,
        60_000,
        Some(0),
        None,
        INTERVAL
    ));
    // Never read at all: due immediately (a read is always safe).
    assert!(scoped_backstop_due(false, false, 0, None, None, INTERVAL));
}

#[test]
fn backstop_notification_rereads_immediately_and_stop_withholds() {
    // A delivered notification rereads at once, even right after a read.
    assert!(scoped_backstop_due(
        false,
        true,
        10,
        Some(10),
        None,
        INTERVAL
    ));
    // Stop withholds everything, even a due backstop or notification.
    assert!(!scoped_backstop_due(
        true,
        false,
        60_000,
        Some(0),
        None,
        INTERVAL
    ));
    assert!(!scoped_backstop_due(
        true,
        true,
        60_000,
        Some(0),
        None,
        INTERVAL
    ));
    assert!(!scoped_backstop_due(true, false, 0, None, None, INTERVAL));
}

#[test]
fn backstop_failure_backs_off_at_the_same_cadence() {
    // A failed reread at t=1000 never retries fast: silence inside the
    // next interval stays quiet, then the backstop refires.
    assert!(!scoped_backstop_due(
        false,
        false,
        1_500,
        Some(0),
        Some(1_000),
        INTERVAL
    ));
    assert!(!scoped_backstop_due(
        false,
        false,
        1_999,
        Some(0),
        Some(1_000),
        INTERVAL
    ));
    assert!(scoped_backstop_due(
        false,
        false,
        2_000,
        Some(0),
        Some(1_000),
        INTERVAL
    ));
    // A notification still rereads immediately despite backoff (fresh
    // truth may have arrived; the failure was about the last read).
    assert!(scoped_backstop_due(
        false,
        true,
        1_500,
        Some(0),
        Some(1_000),
        INTERVAL
    ));
}

#[test]
fn registered_backstop_bounds_are_2s_for_silence_and_failure() {
    // D1: the registered-observer backstop cadence is 2 s (silence and
    // failure backoff alike), distinct from the unchanged 1 s
    // observer-registration retry.
    let interval_ms = SCOPED_BACKSTOP_INTERVAL
        .as_millis()
        .min(u128::from(u64::MAX)) as u64;
    assert_eq!(interval_ms, 2_000);
    assert_eq!(
        OBSERVER_REGISTRATION_RETRY_INTERVAL,
        std::time::Duration::from_secs(1)
    );
    // Registered silence: due only once the full 2 s elapses.
    assert!(!scoped_backstop_due(
        false,
        false,
        1_999,
        Some(0),
        None,
        interval_ms
    ));
    assert!(scoped_backstop_due(
        false,
        false,
        2_000,
        Some(0),
        None,
        interval_ms
    ));
    // Registered failure at t=1000 backs off for the same 2 s.
    assert!(!scoped_backstop_due(
        false,
        false,
        2_999,
        Some(0),
        Some(1_000),
        interval_ms
    ));
    assert!(scoped_backstop_due(
        false,
        false,
        3_000,
        Some(0),
        Some(1_000),
        interval_ms
    ));
    // Notification precedence is unchanged: immediate even inside 2 s.
    assert!(scoped_backstop_due(
        false,
        true,
        10,
        Some(0),
        Some(1_000),
        interval_ms
    ));
}

#[test]
fn observer_registration_retry_waits_for_its_deadline_unless_first_creation() {
    use std::time::{Duration, Instant};

    let now = Instant::now();
    // First creation is immediate (not a retry), even while paused.
    assert!(observer_registration_attempt_due(None, now, false));
    assert!(observer_registration_attempt_due(None, now, true));
    // Early unrelated wakes before the retry deadline never attempt.
    assert!(!observer_registration_attempt_due(
        Some(now + Duration::from_millis(1)),
        now,
        false
    ));
    // At the deadline the retry is due...
    assert!(observer_registration_attempt_due(Some(now), now, false));
    // ...and stays due after it, unless the game pause withholds it.
    let past = now - Duration::from_millis(1);
    assert!(observer_registration_attempt_due(Some(past), now, false));
    assert!(!observer_registration_attempt_due(Some(past), now, true));
    assert!(!observer_registration_attempt_due(
        Some(now + Duration::from_secs(1)),
        now,
        true
    ));
}

#[test]
fn missing_observer_deadline_parks_without_context_but_recovers_with_one() {
    use std::time::{Duration, Instant};

    let now = Instant::now();
    let stale = Some(now - Duration::from_secs(5));
    let future = Some(now + Duration::from_secs(1));
    // Spin regression: no observer and a cleared native context. The poll
    // refuses before any registration attempt, so no retry instant — stale
    // in the past or still ahead — may arm an immediate/future deadline;
    // the owner parks event-driven until republication wakes it.
    assert_eq!(observer_retry_poll_deadline(false, false, stale), None);
    assert_eq!(observer_retry_poll_deadline(false, false, future), None);
    assert_eq!(observer_retry_poll_deadline(false, false, None), None);
    // Game pause withholds the deadline even with a context (unchanged).
    assert_eq!(observer_retry_poll_deadline(true, true, stale), None);
    // Real recovery preserved: with a context published the retry instant
    // is honoured as-is — a stale one is due and runs on the next poll, a
    // future one keeps its backoff, and first creation stays immediate.
    assert_eq!(observer_retry_poll_deadline(false, true, stale), stale);
    assert_eq!(observer_retry_poll_deadline(false, true, future), future);
    assert_eq!(observer_retry_poll_deadline(false, true, None), None);
}

#[test]
fn window_subscription_set_carries_the_minimize_pair() {
    // The tile-path consumer of the window-level set: minimize and
    // deminimize must ride alongside move/resize/destroyed, or the
    // minimize-reflow leg can never observe. Membership is
    // order-independent; emptiness or a missing pair fails.
    for name in [
        "AXMoved",
        "AXResized",
        "AXUIElementDestroyed",
        "AXWindowMiniaturized",
        "AXWindowDeminiaturized",
    ] {
        assert!(
            crate::ffi::AX_SESSION_WINDOW_NOTIFICATIONS.contains(&name),
            "{name} must be window-observed for the tile backstop to see it"
        );
    }
    assert!(
        crate::ffi::AX_SESSION_APP_NOTIFICATIONS.contains(&"AXMainWindowChanged"),
        "AXMainWindowChanged must be app-observed"
    );
}

#[test]
fn reread_line_names_notification_vs_backstop_vs_initial() {
    // A baseline must tell a notification-driven reread from the silence
    // backstop: the trigger token is the discriminator.
    assert_eq!(
        format_scoped_reread_line(4242, "notification", 9100),
        "tiler-macos tile reread pid=4242 trigger=notification now_ms=9100",
    );
    assert_eq!(
        format_scoped_reread_line(4242, "backstop", 10100),
        "tiler-macos tile reread pid=4242 trigger=backstop now_ms=10100",
    );
    assert_eq!(
        format_scoped_reread_line(4242, "initial", 9000),
        "tiler-macos tile reread pid=4242 trigger=initial now_ms=9000",
    );
}

#[test]
fn frame_set_line_reports_actual_readback_not_the_request() {
    // Success reflects the exact AX readback: dispatch truth (`outcome`)
    // plus observed truth (`exact` plus the readback rect). An applied
    // dispatch with a mismatched readback is not arrival.
    assert_eq!(
        format_frame_set_line(
            4242,
            7,
            77,
            (0, 30, 1150, 1139),
            Some((0, 30, 1150, 1139)),
            "applied",
            true,
            12,
            9100,
            [
                (&LegOutcome::Applied, false),
                (&LegOutcome::Applied, false),
                (&LegOutcome::SkippedRedundant, false),
            ],
            None,
        ),
        "tiler-macos tile frame-set pid=4242 wid=7 revision=77 requested=(0, 30, 1150, 1139) readback=Some((0, 30, 1150, 1139)) outcome=applied exact=true elapsed_ms=12 now_ms=9100 size_first_fence=none position_fence=none size_fence=none",
    );
    assert_eq!(
        format_frame_set_line(
            4242,
            7,
            77,
            (0, 30, 1150, 1139),
            Some((10, 30, 1140, 1139)),
            "applied",
            false,
            12,
            9100,
            [(&LegOutcome::Applied, false); 3],
            None,
        ),
        "tiler-macos tile frame-set pid=4242 wid=7 revision=77 requested=(0, 30, 1150, 1139) readback=Some((10, 30, 1140, 1139)) outcome=applied exact=false elapsed_ms=12 now_ms=9100 size_first_fence=none position_fence=none size_fence=none",
    );
    // Unreadable readback renders explicit (never guessed).
    assert_eq!(
        format_frame_set_line(
            4242,
            7,
            77,
            (0, 30, 1150, 1139),
            None,
            "partial-applied",
            false,
            12,
            9100,
            [
                (&LegOutcome::Applied, false),
                (
                    &LegOutcome::SkippedSafety(
                        "superseded by a newer desired set mid-plan; withholding".to_owned(),
                    ),
                    false,
                ),
                (
                    &LegOutcome::SkippedSafety("Space membership unreadable; refusing".to_owned()),
                    false,
                ),
            ],
            None,
        ),
        "tiler-macos tile frame-set pid=4242 wid=7 revision=77 requested=(0, 30, 1150, 1139) readback=None outcome=partial-applied exact=false elapsed_ms=12 now_ms=9100 size_first_fence=none position_fence=frame-superseded size_fence=membership-unreadable",
    );
}

#[test]
fn frame_set_line_emits_only_the_bounded_authority_witness() {
    // Mid-plan authority loss names a fixed old/new category, never a
    // window title, bundle text, path, or formatted id.
    assert_eq!(
        format_frame_set_line(
            4242,
            7,
            77,
            (0, 30, 1150, 1139),
            Some((0, 30, 1150, 1139)),
            "applied",
            true,
            12,
            9100,
            [(&LegOutcome::Applied, false); 3],
            Some("controlled:held"),
        ),
        "tiler-macos tile frame-set pid=4242 wid=7 revision=77 requested=(0, 30, 1150, 1139) readback=Some((0, 30, 1150, 1139)) outcome=applied exact=true elapsed_ms=12 now_ms=9100 size_first_fence=none position_fence=none size_fence=none fence_witness=controlled:held",
    );
}

#[test]
fn frame_set_line_never_emits_raw_fence_or_setter_error_text() {
    let raw = "unrecognized title-bearing error".to_owned();
    let line = format_frame_set_line(
        4242,
        7,
        77,
        (0, 30, 1150, 1139),
        None,
        "partial-applied",
        false,
        12,
        9100,
        [
            (&LegOutcome::Applied, false),
            (&LegOutcome::SkippedSafety(raw.clone()), false),
            (&LegOutcome::Refused(raw), false),
        ],
        None,
    );
    assert!(line.ends_with("position_fence=failed-backend size_fence=none"));
    assert!(!line.contains("title-bearing"));
}

#[test]
fn frame_set_line_distinguishes_pre_call_rejoin_from_setter_refusal() {
    let line = format_frame_set_line(
        4242,
        7,
        77,
        (0, 30, 1150, 1139),
        None,
        "partial-applied",
        false,
        12,
        9100,
        [
            (
                &LegOutcome::Refused("pid 4242 wid 7: not joined to owned pid".to_owned()),
                true,
            ),
            (&LegOutcome::SkippedRedundant, false),
            (
                &LegOutcome::Refused("size: kAXErrorCannotComplete".to_owned()),
                false,
            ),
        ],
        None,
    );
    assert!(line.ends_with("size_first_fence=wid-not-joined position_fence=none size_fence=none"));
}

#[test]
fn reread_line_names_topology_and_arrival_triggers() {
    // The event-driven attribution: a revision-changing publication lands
    // as `topology`, a verified arrival at an unchanged revision as
    // `arrival` - same line shape, only the token differs.
    assert_eq!(
        format_scoped_reread_line(4242, "topology", 9100),
        "tiler-macos tile reread pid=4242 trigger=topology now_ms=9100",
    );
    assert_eq!(
        format_scoped_reread_line(4242, "arrival", 9110),
        "tiler-macos tile reread pid=4242 trigger=arrival now_ms=9110",
    );
}

#[test]
fn reread_generation_consumes_once_and_coalesces() {
    // Never consumed adopts without requesting: startup already
    // published, so the first pump manufactures no reread.
    assert_eq!(consume_reread_generation(None, 5), (false, 5));
    // Steady state stays quiet.
    assert_eq!(consume_reread_generation(Some(5), 5), (false, 5));
    // One bump requests exactly one reread; adopting it keeps the next
    // pump quiet with no new bump (bursts coalesce, failures never
    // replay - the caller adopts even on failure).
    let (due, seen) = consume_reread_generation(Some(4), 7);
    assert!(due);
    assert_eq!(consume_reread_generation(Some(seen), 7), (false, 7));
}

#[test]
fn trigger_selects_notification_topology_arrival_backstop() {
    // A delivered notification rereads immediately (existing precedence:
    // the bump is still consumed by the caller alongside it).
    assert_eq!(
        select_scoped_reread_trigger(true, false, false, false, false),
        Some("notification")
    );
    assert_eq!(
        select_scoped_reread_trigger(true, true, true, true, false),
        Some("notification")
    );
    // A consumed bump rereads even when the backstop is silent: the
    // revision move attributes `topology`, an unchanged revision
    // `arrival` (verified native arrival needs no topology change).
    assert_eq!(
        select_scoped_reread_trigger(false, true, true, false, false),
        Some("topology")
    );
    assert_eq!(
        select_scoped_reread_trigger(false, true, false, false, false),
        Some("arrival")
    );
    // Silence past the interval still backstops; a never-read owner reads
    // immediately; otherwise the owner stays quiet.
    assert_eq!(
        select_scoped_reread_trigger(false, false, false, true, false),
        Some("backstop")
    );
    assert_eq!(
        select_scoped_reread_trigger(false, false, false, false, true),
        Some("initial")
    );
    assert_eq!(
        select_scoped_reread_trigger(false, false, true, false, false),
        None
    );
    assert_eq!(
        select_scoped_reread_trigger(false, false, false, false, false),
        None
    );
}

#[test]
fn close_recovery_waits_50_100_200_deadlines_50_150_350() {
    // Exponential waits between attempts: exact held WID arms at +50;
    // each still-owned CG answer spends one attempt and waits the
    // NEXT interval (100, then 200) — ideal deadlines 50/150/350.
    let mut sched = CloseRecoveryScheduler::default();
    sched.sync(&[7], 1_000);
    assert_eq!(sched.next_deadline_ms(false), Some(1_050));
    assert_eq!(
        sched.due_action(1_049, false, false),
        CloseRecoveryAction::Wait
    );
    assert_eq!(
        sched.due_action(1_050, false, false),
        CloseRecoveryAction::QueryCg(vec![7])
    );
    assert_eq!(
        sched.record_cg_query(1_050, &[7], true, &[7, 8]),
        CloseRecoveryOutcome::StillOwned
    );
    assert_eq!(sched.next_deadline_ms(false), Some(1_150));
    assert_eq!(
        sched.record_cg_query(1_150, &[7], true, &[7]),
        CloseRecoveryOutcome::StillOwned
    );
    assert_eq!(sched.next_deadline_ms(false), Some(1_350));
    assert_eq!(
        sched.record_cg_query(1_350, &[7], true, &[7]),
        CloseRecoveryOutcome::StillOwned
    );
    assert_eq!(
        sched.next_deadline_ms(false),
        None,
        "third still-owned answer exhausts the cap"
    );
}

#[test]
fn close_recovery_unreadable_spends_and_exhaustion_never_refills_on_reread() {
    let mut sched = CloseRecoveryScheduler::default();
    sched.sync(&[7], 0);
    // Unreadable oracle spends the attempt exactly like still-owned:
    // no disappearance, no snapshot decision, next attempt +50.
    assert_eq!(
        sched.record_cg_query(50, &[7], false, &[]),
        CloseRecoveryOutcome::StillOwned
    );
    assert_eq!(sched.next_deadline_ms(false), Some(150));
    sched.record_cg_query(150, &[7], false, &[]);
    sched.record_cg_query(350, &[7], false, &[]);
    assert_eq!(sched.next_deadline_ms(false), None);
    // Unrelated re-reads re-syncing the same continuing hold must not
    // refill the spent cap.
    sched.sync(&[7], 10_000);
    assert_eq!(sched.next_deadline_ms(false), None);
    assert_eq!(
        sched.due_action(10_000, false, false),
        CloseRecoveryAction::Wait
    );
}

#[test]
fn close_recovery_disappearance_terminal_until_hold_clears() {
    let mut sched = CloseRecoveryScheduler::default();
    sched.sync(&[7], 1_000);
    // First actual disappearance: snapshot-now outcome, arm terminal
    // so the same still-published hold cannot re-arm and spin.
    assert_eq!(
        sched.record_cg_query(1_050, &[7], true, &[8]),
        CloseRecoveryOutcome::Disappeared(vec![7])
    );
    assert_eq!(sched.next_deadline_ms(false), None);
    sched.sync(&[7], 2_000);
    assert_eq!(sched.next_deadline_ms(false), None);
    // Accepted reappearance/gone clears the published hold: episode ends.
    sched.sync(&[], 3_000);
    sched.sync(&[7], 4_000);
    assert_eq!(
        sched.next_deadline_ms(false),
        Some(4_050),
        "a fresh hold episode arms fresh"
    );
    // Per-WID independence: a newly held sibling arms without refilling
    // an exhausted wid.
    let mut sched = CloseRecoveryScheduler::default();
    sched.sync(&[7], 0);
    for t in [50, 150, 350] {
        sched.record_cg_query(t, &[7], true, &[7]);
    }
    sched.sync(&[7, 9], 500);
    assert_eq!(sched.next_deadline_ms(false), Some(550));
    assert_eq!(
        sched.due_action(550, false, false),
        CloseRecoveryAction::QueryCg(vec![9]),
        "only the fresh wid is due; the exhausted wid stays spent"
    );
}

#[test]
fn close_recovery_pause_freezes_and_resume_fires_overdue_once() {
    let mut sched = CloseRecoveryScheduler::default();
    sched.sync(&[7], 1_000);
    // Focused-fullscreen game pause: no CG poll runs, no deadline
    // exists, attempts and schedule are frozen (not refilled).
    assert_eq!(
        sched.due_action(5_000, true, false),
        CloseRecoveryAction::Wait
    );
    assert_eq!(sched.next_deadline_ms(true), None);
    // Resume long past +50: exactly one overdue attempt fires, and the
    // next attempt is spaced from the actual fire time (no spin burst).
    assert_eq!(
        sched.due_action(5_000, false, false),
        CloseRecoveryAction::QueryCg(vec![7])
    );
    sched.record_cg_query(5_000, &[7], true, &[7]);
    assert_eq!(sched.next_deadline_ms(false), Some(5_100));
    assert_eq!(
        sched.due_action(5_000, false, false),
        CloseRecoveryAction::Wait
    );
}

#[test]
fn close_recovery_event_wins_over_due_cg_query_and_no_hold_never_arms() {
    let mut sched = CloseRecoveryScheduler::default();
    // No hold: nothing arms, however much time passes.
    sched.sync(&[], 0);
    assert_eq!(sched.next_deadline_ms(false), None);
    sched.sync(&[7], 0);
    // A delivered event/generation reread in the same turn wins: the CG
    // attempt is not spent on an event turn.
    assert_eq!(sched.due_action(50, false, true), CloseRecoveryAction::Wait);
    assert_eq!(sched.next_deadline_ms(false), Some(50));
    // Context/lifetime invalidation disarms fully.
    sched.clear();
    assert_eq!(sched.next_deadline_ms(false), None);
    assert_eq!(
        sched.due_action(10_000, false, false),
        CloseRecoveryAction::Wait
    );
}

#[test]
fn close_recovery_mixed_result_spends_every_queried_wid() {
    // Due [7, 8], oracle lists only 8: 7 disappears AND 8's attempt is
    // spent (next wait 100 from the fire) — no immediate CG retry for
    // the still-owned sibling.
    let mut sched = CloseRecoveryScheduler::default();
    sched.sync(&[7, 8], 0);
    assert_eq!(
        sched.due_action(50, false, false),
        CloseRecoveryAction::QueryCg(vec![7, 8])
    );
    assert_eq!(
        sched.record_cg_query(50, &[7, 8], true, &[8]),
        CloseRecoveryOutcome::Disappeared(vec![7])
    );
    assert_eq!(sched.next_deadline_ms(false), Some(150));
    assert_eq!(
        sched.due_action(50, false, false),
        CloseRecoveryAction::Wait,
        "still-owned 8 was spent, not immediately re-queried"
    );
    assert_eq!(
        sched.due_action(150, false, false),
        CloseRecoveryAction::QueryCg(vec![8]),
        "only the spent sibling reschedules; the disappeared wid is terminal"
    );
}

#[test]
fn cg_held_gate_missing_clears_stale_suppresses_and_resume_retains_budget() {
    use crate::runtime_shared::PublishedCgHeld;
    use std::sync::Arc;
    let entry = |generation: u64, revision: u64, wids: &[u32]| PublishedCgHeld {
        generation,
        revision,
        wids: Arc::from(wids),
    };
    // Absent entry is the authoritative no-hold state, distinct from
    // stale: the poll clears its scheduler on Missing.
    assert_eq!(cg_held_gate(None, 3, 7), CgHeldGate::Missing);
    // Stale launch generation or stale context revision: suppressed.
    let stale_gen = entry(2, 7, &[7]);
    assert_eq!(cg_held_gate(Some(&stale_gen), 3, 7), CgHeldGate::Stale);
    let stale_rev = entry(3, 6, &[7]);
    assert_eq!(cg_held_gate(Some(&stale_rev), 3, 7), CgHeldGate::Stale);
    // Current entry syncs the exact held slice.
    let current = entry(3, 7, &[7]);
    assert_eq!(
        cg_held_gate(Some(&current), 3, 7),
        CgHeldGate::Current(&[7][..])
    );
    // Scheduler consequence as poll/park drive it: arm and spend once
    // under a current entry, then the entry goes stale (revision
    // move) — ALL periodic CG due/deadline activity suspends while
    // the attempt count is retained; on resume the overdue attempt
    // fires exactly once and the next wait proves the budget (350,
    // not a refilled 150/50 schedule).
    let mut sched = CloseRecoveryScheduler::default();
    sched.sync(&[7], 0);
    sched.record_cg_query(50, &[7], true, &[7]);
    assert_eq!(sched.next_deadline_ms(false), Some(150));
    let suspended = matches!(cg_held_gate(Some(&stale_rev), 3, 7), CgHeldGate::Stale);
    assert!(suspended);
    assert_eq!(
        sched.due_action(150, suspended, false),
        CloseRecoveryAction::Wait
    );
    assert_eq!(sched.next_deadline_ms(suspended), None);
    assert_eq!(
        sched.due_action(150, false, false),
        CloseRecoveryAction::QueryCg(vec![7]),
        "resume fires the retained overdue attempt exactly once"
    );
    sched.record_cg_query(150, &[7], true, &[7]);
    assert_eq!(
        sched.next_deadline_ms(false),
        Some(350),
        "attempt count retained across the stale window, not refilled"
    );
    // Missing entry clears retained arms outright (authoritative
    // no-hold: emptied / terminated / context-cleared).
    match cg_held_gate(None, 3, 7) {
        CgHeldGate::Missing => sched.clear(),
        other => panic!("expected Missing, got {other:?}"),
    }
    assert_eq!(sched.next_deadline_ms(false), None);
}

#[test]
fn periodic_backstop_and_poll_deadline_suspend_while_game_paused() {
    // While paused the periodic backstop is suspended even far past
    // its interval, and no poll deadline exists (backstop, observer
    // retry, and recovery all park until an event or the pause edge).
    assert!(!periodic_backstop_due(
        true,
        false,
        60_000,
        Some(0),
        None,
        INTERVAL
    ));
    assert!(periodic_backstop_due(
        false,
        false,
        60_000,
        Some(0),
        None,
        INTERVAL
    ));
    assert_eq!(poll_deadline_ms(true, Some(1_000), Some(50)), None);
    assert_eq!(poll_deadline_ms(false, Some(1_000), Some(50)), Some(50));
    assert_eq!(poll_deadline_ms(false, Some(1_000), None), Some(1_000));
    // Event paths stay intact under pause: a notification still selects
    // an immediate reread even with the periodic backstop suspended.
    let backstop = periodic_backstop_due(true, false, 60_000, Some(0), None, INTERVAL);
    assert_eq!(
        select_scoped_reread_trigger(true, false, false, backstop, false),
        Some("notification")
    );
}

#[test]
fn owner_consumes_real_cell_topology_and_arrival_without_ax() {
    use std::sync::Arc;

    use crate::runtime::NativeContextCell;
    use crate::runtime_types::NativeContext;
    fn ctx(revision: u64) -> Arc<NativeContext> {
        Arc::new(NativeContext {
            revision,
            domains: Vec::new(),
            skipped: Vec::new(),
            detached_spaces: std::collections::BTreeMap::new(),
        })
    }
    let cell = NativeContextCell::new();
    // Startup publication (topology revision 7).
    cell.store(Some(ctx(7)));
    let mut seen: Option<u64> = None;
    let mut last_revision: Option<u64>;
    // First pump adopts without requesting (startup already published).
    let (loaded, generation) = cell.load_versioned();
    let (due, next) = consume_reread_generation(seen, generation);
    assert!(!due);
    seen = Some(next);
    last_revision = loaded.map(|c| c.revision);
    // Quiet pump: nothing due (no AX ran - pure cell plus decision).
    let (_, generation) = cell.load_versioned();
    assert!(!consume_reread_generation(seen, generation).0);
    // Verified arrival at an unchanged revision: the bump requests a
    // reread even though the revision and the backstop are both silent.
    cell.request_reread();
    let (loaded, generation) = cell.load_versioned();
    let (due, next) = consume_reread_generation(seen, generation);
    assert!(due);
    let revision_changed =
        last_revision.is_none_or(|last| Some(last) != loaded.as_ref().map(|c| c.revision));
    assert!(!revision_changed);
    assert_eq!(
        select_scoped_reread_trigger(false, due, revision_changed, false, false),
        Some("arrival")
    );
    seen = Some(next);
    last_revision = loaded.map(|c| c.revision);
    // No replay without a new bump (failed or not, the mark is spent).
    let (_, generation) = cell.load_versioned();
    assert!(!consume_reread_generation(seen, generation).0);
    // Changed topology revision: same-revision republish stays quiet,
    // the revision move requests with `topology` attribution.
    cell.store(Some(ctx(7)));
    let (_, generation) = cell.load_versioned();
    assert!(!consume_reread_generation(seen, generation).0);
    cell.store(Some(ctx(8)));
    let (loaded, generation) = cell.load_versioned();
    let (due, next) = consume_reread_generation(seen, generation);
    assert!(due);
    let revision_changed =
        last_revision.is_none_or(|last| Some(last) != loaded.as_ref().map(|c| c.revision));
    assert!(revision_changed);
    assert_eq!(
        select_scoped_reread_trigger(false, due, revision_changed, false, false),
        Some("topology")
    );
    seen = Some(next);
    // Context invalidation (clear): the loss is consumed once; downstream
    // still refuses the cleared cell (existing no-context fence).
    cell.store(None);
    let (loaded, generation) = cell.load_versioned();
    assert!(loaded.is_none());
    let (due, next) = consume_reread_generation(seen, generation);
    assert!(due);
    seen = Some(next);
    let (_, generation) = cell.load_versioned();
    assert!(!consume_reread_generation(seen, generation).0);
}

#[test]
fn runtime_producer_bumps_cell_generation_without_new_seams() {
    // Producer shape: topology publication routes through the cell store
    // (changed revisions bump), invalidation clears through it, and the
    // verified-arrival request bumps unconditionally - all under brief
    // locks, with no new bus, timer, or thread on the path.
    let runtime = include_str!("runtime.rs");
    assert!(
        runtime.contains("guard.native_cell.store(context)"),
        "topology publication must route through the invalidation cell"
    );
    assert!(
        runtime.contains("guard.native_cell.store(None)"),
        "invalidation must clear through the invalidation cell"
    );
    assert!(
        runtime.contains("pub fn request_owner_reread(&self)")
            && runtime.contains("native_cell.request_reread()"),
        "verified arrival must bump the owner generation via the handle"
    );
    // Stale/current fences are untouched: superseded revisions and absent
    // contexts still refuse instead of actuating.
    assert!(runtime.contains("stale-revision-rejected"));
    assert!(runtime.contains("no-topology-rejected"));
    let worker = include_str!("runtime_worker.rs");
    assert!(worker.contains("revision-superseded"));
    // No polling slice, no pump cadence to cover a missing route, and no
    // shared-core change: the owner parks on source wakes plus one genuine
    // backend deadline.
    assert!(!worker.contains("OBSERVE_SLICE"));
    assert!(!worker.contains("pump("));
    assert!(worker.contains("next_poll_deadline"));
    let backend = include_str!("native_tile_backend.rs");
    assert!(!backend.contains("NATIVE_PUMP_SLICE"));
    assert!(!backend.contains("observer.pump("));
    assert!(
        backend.contains("forbid(unsafe_code)"),
        "no new unsafe on the tile path"
    );
}

#[test]
fn producer_path_stays_off_main_and_unsafe_free() {
    // The tile owner never reads the main-thread display snapshot and the
    // module keeps its unsafe ban: phase logging adds no new unsafe and
    // no new main-thread touch.
    let source = include_str!("native_tile_backend.rs");
    assert!(
        !source.contains("ns_display_snapshot"),
        "tile owner must not read the main-thread display snapshot"
    );
    assert!(
        source.contains("forbid(unsafe_code)"),
        "no new unsafe on the tile path"
    );
    assert!(
        source.contains("format_scoped_reread_line") && source.contains("format_frame_set_line"),
        "phase attribution stays on the metadata-only formatters"
    );
}

// --- Redundant setter-step skips: scripted gates/setter plus call counts.

use std::cell::{Cell, RefCell};

use crate::dev_selection::TileScope;
use crate::ffi::AxFrame;
use crate::runtime_types::AxCompletion;
use crate::scope::{AppScope, ProcessIdentity};

const SKIP_PID: u32 = 4242;
const SKIP_WID: u32 = 7;
const SKIP_REVISION: u64 = 77;

fn skip_frame() -> AxFrame {
    AxFrame {
        x: 8.0,
        y: 38.0,
        w: 1108.0,
        h: 1123.0,
    }
}

fn skip_scope() -> TileScope {
    TileScope::Scoped(AppScope {
        allowed: vec!["com.apple.TextEdit".to_owned()],
    })
}

fn skip_identity() -> ProcessIdentity {
    ProcessIdentity::bind(
        SKIP_PID,
        Some("com.apple.TextEdit"),
        "/Applications/TextEdit.app/Contents/MacOS/TextEdit",
        "skip-start-token",
    )
    .expect("test identity binds")
}

struct AllowGates {
    show_calls: Cell<usize>,
    fail_show_at: usize,
}

impl AllowGates {
    fn passing() -> Self {
        Self {
            show_calls: Cell::new(0),
            fail_show_at: 0,
        }
    }
}

impl TileGates for AllowGates {
    fn revalidate_identity(&self) -> Result<(), String> {
        Ok(())
    }
    fn scope_bundle(&self) -> Option<String> {
        Some("com.apple.TextEdit".to_owned())
    }
    fn cg_owner(&self, _pid: u32, _wid: u32) -> Result<(), String> {
        Ok(())
    }
    fn membership(&self, _wid: u32) -> Result<Vec<u64>, String> {
        Ok(vec![7])
    }
    fn current_user_space(&self) -> Result<u64, String> {
        Ok(7)
    }
    fn topology_revision(&self) -> Result<u64, String> {
        Ok(SKIP_REVISION)
    }
    fn show_state(&self, _wid: u32) -> Result<WindowShowState, String> {
        let next = self.show_calls.get() + 1;
        self.show_calls.set(next);
        if self.fail_show_at == next {
            return Err("scripted fence refusal".to_owned());
        }
        Ok(WindowShowState {
            fullscreen: false,
            minimized: false,
            hidden_app: false,
        })
    }
    fn effect_alive(&self) -> Result<(), String> {
        Ok(())
    }
    fn session_safe(&self) -> Result<(), String> {
        Ok(())
    }
}

struct CountingSetter {
    size_calls: Cell<usize>,
    position_calls: Cell<usize>,
    readback_calls: Cell<usize>,
    reads: RefCell<Vec<Option<AxFrame>>>,
    size_err: Option<String>,
}

impl CountingSetter {
    /// `reads` are consumed in call order; script exactly one per expected
    /// readback (three per full transaction, fewer after a safety skip).
    fn new(reads: Vec<Option<AxFrame>>) -> Self {
        Self {
            size_calls: Cell::new(0),
            position_calls: Cell::new(0),
            readback_calls: Cell::new(0),
            reads: RefCell::new(reads.into_iter().rev().collect()),
            size_err: None,
        }
    }
}

impl AxSetter for CountingSetter {
    fn set_position(&mut self, _wid: u32, _frame: &AxFrame) -> Result<(), String> {
        self.position_calls.set(self.position_calls.get() + 1);
        Ok(())
    }
    fn set_size(&mut self, _wid: u32, _frame: &AxFrame) -> Result<(), String> {
        self.size_calls.set(self.size_calls.get() + 1);
        if let Some(reason) = self.size_err.clone() {
            return Err(reason);
        }
        Ok(())
    }
    fn set_focus(
        &mut self,
        _wid: u32,
        _route: crate::focus_route::FocusRoute,
    ) -> Result<(), String> {
        Ok(())
    }
    fn readback(&mut self, _wid: u32) -> Result<Option<AxFrame>, String> {
        self.readback_calls.set(self.readback_calls.get() + 1);
        Ok(self.reads.borrow_mut().pop().unwrap_or(None))
    }
}

#[test]
fn redundant_position_and_final_size_skip_on_exact_readbacks() {
    // Requested geometry already landed after the size-first leg: both
    // later setters are redundant writes, so neither issues an AX call,
    // while all three proof readbacks still run.
    let frame = skip_frame();
    let gates = AllowGates::passing();
    let mut setter = CountingSetter::new(vec![Some(frame), Some(frame), Some(frame)]);
    let (completion, report) = apply_scoped_frame(
        &skip_scope(),
        &skip_identity(),
        &gates,
        &mut setter,
        SKIP_PID,
        SKIP_WID,
        &frame,
        SKIP_REVISION,
        0,
    );
    assert!(matches!(completion, AxCompletion::Applied { .. }));
    assert_eq!(report.size_first, LegOutcome::Applied);
    assert_eq!(report.position, LegOutcome::SkippedRedundant);
    assert_eq!(report.size, LegOutcome::SkippedRedundant);
    assert_eq!(setter.size_calls.get(), 1);
    assert_eq!(setter.position_calls.get(), 0);
    assert_eq!(setter.readback_calls.get(), 3);
    assert_eq!(report.readback, Some(frame));
    assert!(!report.readback_unreadable);
    match completion {
        AxCompletion::Applied { readback_xywh, .. } => assert_eq!(
            readback_xywh,
            Some((8, 38, 1108, 1123)),
            "an accepted write carries its bounded post-write readback"
        ),
        other => panic!("expected Applied, got {other:?}"),
    }
}

#[test]
fn position_applies_when_readback_differs_then_final_size_skips() {
    // A moved window: the size-first readback names a stale position, so
    // the position setter still fires; the fresh position-leg readback
    // already names the requested size, so the final size setter skips.
    let frame = skip_frame();
    let stale = AxFrame {
        x: 1124.0,
        y: 38.0,
        w: 1108.0,
        h: 1123.0,
    };
    let gates = AllowGates::passing();
    let mut setter = CountingSetter::new(vec![Some(stale), Some(frame), Some(frame)]);
    let (completion, report) = apply_scoped_frame(
        &skip_scope(),
        &skip_identity(),
        &gates,
        &mut setter,
        SKIP_PID,
        SKIP_WID,
        &frame,
        SKIP_REVISION,
        0,
    );
    assert!(matches!(completion, AxCompletion::Applied { .. }));
    assert_eq!(report.size_first, LegOutcome::Applied);
    assert_eq!(report.position, LegOutcome::Applied);
    assert_eq!(report.size, LegOutcome::SkippedRedundant);
    assert_eq!(setter.size_calls.get(), 1);
    assert_eq!(setter.position_calls.get(), 1);
    assert_eq!(setter.readback_calls.get(), 3);
}

#[test]
fn final_size_heals_after_position_perturbs_size() {
    // The position write perturbs the size (the finicky-AX case behind
    // SIZE-POSITION-SIZE): the fresh position-leg readback proves the
    // mismatch, so the final size setter still fires exactly once.
    let frame = skip_frame();
    let moved = AxFrame {
        x: 8.0,
        y: 38.0,
        w: 1108.0,
        h: 1123.0,
    };
    let perturbed = AxFrame {
        x: 8.0,
        y: 38.0,
        w: 900.0,
        h: 1123.0,
    };
    let gates = AllowGates::passing();
    let mut setter = CountingSetter::new(vec![Some(moved), Some(perturbed), Some(frame)]);
    let (completion, report) = apply_scoped_frame(
        &skip_scope(),
        &skip_identity(),
        &gates,
        &mut setter,
        SKIP_PID,
        SKIP_WID,
        &frame,
        SKIP_REVISION,
        0,
    );
    assert!(matches!(completion, AxCompletion::Applied { .. }));
    assert_eq!(report.position, LegOutcome::SkippedRedundant);
    assert_eq!(report.size, LegOutcome::Applied);
    assert_eq!(setter.size_calls.get(), 2);
    assert_eq!(setter.position_calls.get(), 0);
    assert_eq!(setter.readback_calls.get(), 3);
    assert_eq!(report.readback, Some(frame));
}

#[test]
fn unreadable_readback_never_skips_a_setter() {
    // No proof, no skip: unreadable legs attempt every setter and the
    // completion stays honest about the missing proof.
    let frame = skip_frame();
    let gates = AllowGates::passing();
    let mut setter = CountingSetter::new(vec![None, None, None]);
    let (completion, report) = apply_scoped_frame(
        &skip_scope(),
        &skip_identity(),
        &gates,
        &mut setter,
        SKIP_PID,
        SKIP_WID,
        &frame,
        SKIP_REVISION,
        0,
    );
    assert!(matches!(completion, AxCompletion::Applied { .. }));
    assert_eq!(setter.size_calls.get(), 2);
    assert_eq!(setter.position_calls.get(), 1);
    assert_eq!(setter.readback_calls.get(), 3);
    assert_eq!(report.readback, None);
    assert!(report.readback_unreadable);
}

#[test]
fn safety_skip_keeps_precedence_over_redundancy() {
    // The inter-leg fence fails before position even though the fresh
    // readback already matches: the leg reports SkippedSafety (never
    // SkippedRedundant), the position readback is withheld while the final
    // leg still attempts. The size-first setter did run, so this is honest
    // partial truth (`PartialApplied`), never the pre-call shape.
    let frame = skip_frame();
    let gates = AllowGates {
        show_calls: Cell::new(0),
        fail_show_at: 2,
    };
    let mut setter = CountingSetter::new(vec![Some(frame), Some(frame)]);
    let (completion, report) = apply_scoped_frame(
        &skip_scope(),
        &skip_identity(),
        &gates,
        &mut setter,
        SKIP_PID,
        SKIP_WID,
        &frame,
        SKIP_REVISION,
        0,
    );
    match completion {
        AxCompletion::PartialApplied {
            size_first_applied,
            position_applied,
            size_applied,
            readback_xywh,
            readback_unreadable,
            ..
        } => {
            assert!(size_first_applied, "the size-first call did happen");
            assert!(!position_applied, "the fenced leg never reported");
            assert!(
                size_applied,
                "the final leg is fenced separately and still attempts"
            );
            assert_eq!(readback_xywh, Some((8, 38, 1108, 1123)));
            assert!(!readback_unreadable);
        }
        other => panic!("expected PartialApplied, got {other:?}"),
    }
    assert!(matches!(report.position, LegOutcome::SkippedSafety(_)));
    assert_eq!(report.leg_readbacks[0], Some(frame));
    assert_eq!(report.leg_readbacks[1], None);
    assert_eq!(setter.position_calls.get(), 0);
    assert_eq!(setter.readback_calls.get(), 2);
}

#[test]
fn entry_fence_refusal_is_a_typed_no_call() {
    // The entry fence runs before any setter: a refusal there is a pre-call
    // outcome, so it must never look like a failed call (which core would
    // feed into its burst/transient budget).
    let frame = skip_frame();
    let gates = AllowGates {
        show_calls: Cell::new(0),
        fail_show_at: 1,
    };
    let mut setter = CountingSetter::new(Vec::new());
    let (completion, report) = apply_scoped_frame(
        &skip_scope(),
        &skip_identity(),
        &gates,
        &mut setter,
        SKIP_PID,
        SKIP_WID,
        &frame,
        SKIP_REVISION,
        0,
    );
    match completion {
        AxCompletion::FencedNoCall { reason } => {
            assert!(
                reason.contains("scripted fence refusal"),
                "the fence reason rides verbatim, got {reason}"
            );
        }
        other => panic!("expected FencedNoCall, got {other:?}"),
    }
    assert_eq!(setter.size_calls.get(), 0, "no setter ran");
    assert_eq!(setter.position_calls.get(), 0);
    assert_eq!(setter.readback_calls.get(), 0, "no readback ran either");
    assert!(matches!(report.size_first, LegOutcome::Refused(_)));
}

#[test]
fn degenerate_frame_is_a_typed_no_call() {
    // A degenerate request is refused before AX too: no setter, no readback.
    let frame = AxFrame {
        w: 0.0,
        ..skip_frame()
    };
    let gates = AllowGates::passing();
    let mut setter = CountingSetter::new(Vec::new());
    let (completion, report) = apply_scoped_frame(
        &skip_scope(),
        &skip_identity(),
        &gates,
        &mut setter,
        SKIP_PID,
        SKIP_WID,
        &frame,
        SKIP_REVISION,
        0,
    );
    match completion {
        AxCompletion::FencedNoCall { reason } => assert_eq!(reason, "degenerate frame"),
        other => panic!("expected FencedNoCall, got {other:?}"),
    }
    assert_eq!(setter.size_calls.get(), 0);
    assert_eq!(setter.readback_calls.get(), 0);
    assert!(matches!(report.size_first, LegOutcome::Refused(_)));
}

#[test]
fn refused_first_leg_reports_partial_with_redundant_rest() {
    // A refused size-first leg still yields partial truth: the redundant
    // legs count as settled, so only the refused leg reads as unapplied.
    let frame = skip_frame();
    let gates = AllowGates::passing();
    let mut setter = CountingSetter::new(vec![Some(frame), Some(frame), Some(frame)]);
    setter.size_err = Some("AXFailure".to_owned());
    let (completion, report) = apply_scoped_frame(
        &skip_scope(),
        &skip_identity(),
        &gates,
        &mut setter,
        SKIP_PID,
        SKIP_WID,
        &frame,
        SKIP_REVISION,
        0,
    );
    match completion {
        AxCompletion::PartialApplied {
            size_first_applied,
            position_applied,
            size_applied,
            readback_xywh,
            readback_unreadable,
            ..
        } => {
            assert!(!size_first_applied);
            assert!(position_applied);
            assert!(size_applied);
            assert_eq!(readback_xywh, Some((8, 38, 1108, 1123)));
            assert!(!readback_unreadable);
        }
        other => panic!("expected PartialApplied, got {other:?}"),
    }
    assert!(matches!(report.size_first, LegOutcome::Refused(_)));
    assert_eq!(setter.size_calls.get(), 1);
    assert_eq!(setter.position_calls.get(), 0);
}

/// Detached owner-membership proof over the exact anchor retained for a
/// genuine snapshot. The capture3 Away fixture supplies the regression:
/// w0 WID 10747 is layer-0, offscreen, and valid on target SID 320, while
/// `AXWindows` listed only the windowed sibling w1 WID 10808.
#[cfg(target_os = "macos")]
mod retained_membership_tests {
    use crate::detached_membership::classify_membership;
    use crate::ffi::{CgBounds, CgWindowBasic};
    use crate::native_tile_backend::{
        RetainedAnchorFacts, RetainedMembershipFacts, classify_retained_membership,
    };

    const PID: u32 = 12_168;
    const W0: u32 = 10_747;
    const W1: u32 = 10_808;
    const TARGET: u64 = 320;

    fn row(pid: u32, wid: u32, layer: i32, onscreen: bool, w: f64, h: f64) -> CgWindowBasic {
        CgWindowBasic {
            wid,
            pid,
            layer,
            onscreen,
            bounds: CgBounds {
                x: 0.0,
                y: 0.0,
                w,
                h,
            },
        }
    }

    fn away_cg() -> Vec<CgWindowBasic> {
        vec![
            // The true fullscreen member: layer 0, offscreen, 2240x1260.
            row(PID, W0, 0, false, 2240.0, 1260.0),
            // The windowed sibling `AXWindows` did list at Away.
            row(PID, W1, 0, true, 800.0, 632.0),
        ]
    }

    fn anchor(wid: u32) -> RetainedAnchorFacts {
        RetainedAnchorFacts {
            wid: Some(wid),
            fullscreen: Some(true),
            before_minimized: Some(false),
            after_minimized: Some(false),
        }
    }

    fn facts(cg: Option<&[CgWindowBasic]>) -> RetainedMembershipFacts<'_> {
        RetainedMembershipFacts {
            identity_current: true,
            anchor: Some(anchor(W0)),
            cg,
            spaces: vec![TARGET],
            frame: Some((0, 0, 2240, 1260)),
            before_hidden: Some(false),
            after_hidden: Some(false),
        }
    }

    #[test]
    fn capture3_away_offscreen_member_proves_exact_surface() {
        let cg = away_cg();
        let read = classify_retained_membership(PID, W0, &facts(Some(&cg)))
            .expect("the offscreen retained fullscreen member proves");
        assert_eq!(read.wid, W0);
        assert_eq!(read.owner_pid, Some(PID));
        assert_eq!(read.spaces, vec![TARGET]);
        assert_eq!(
            read.frame,
            Some((0, 0, 2240, 1260)),
            "the retained fullscreen frame rides through unchanged"
        );
        assert_eq!(classify_membership(Some(&read), PID, W0, TARGET), Ok(true));
        assert!(!cg[0].onscreen, "capture3 Away w0 was offscreen");
        assert!(
            !cg.iter().any(|row| row.wid == W0 && row.onscreen),
            "on-screen is never required for the true member"
        );
    }

    #[test]
    fn foreign_ambiguous_or_duplicate_cg_owner_refuses() {
        let foreign = [row(9999, W0, 0, false, 2240.0, 1260.0)];
        assert!(classify_retained_membership(PID, W0, &facts(Some(&foreign))).is_none());

        let dual = [
            row(PID, W0, 0, false, 2240.0, 1260.0),
            row(9999, W0, 0, false, 2240.0, 1260.0),
        ];
        assert!(
            classify_retained_membership(PID, W0, &facts(Some(&dual))).is_none(),
            "a wid under a foreign owner is not an exact unique (pid, wid)"
        );

        let duplicate = [
            row(PID, W0, 0, false, 2240.0, 1260.0),
            row(PID, W0, 0, false, 2240.0, 1260.0),
        ];
        assert!(classify_retained_membership(PID, W0, &facts(Some(&duplicate))).is_none());
    }

    #[test]
    fn layer_or_degenerate_cg_bounds_refuse() {
        for cg in [
            vec![row(PID, W0, 1, false, 2240.0, 1260.0)],
            vec![row(PID, W0, -1, false, 2240.0, 1260.0)],
            vec![row(PID, W0, 0, true, 0.0, 1260.0)],
            vec![row(PID, W0, 0, true, 2240.0, -1.0)],
            vec![row(PID, W0, 0, true, f64::NAN, 1260.0)],
            vec![row(PID, W0, 0, true, 2240.0, f64::INFINITY)],
        ] {
            assert!(classify_retained_membership(PID, W0, &facts(Some(&cg))).is_none());
        }
    }

    #[test]
    fn missing_or_unreadable_cg_and_sls_refuse() {
        assert!(classify_retained_membership(PID, W0, &facts(None)).is_none());
        let empty: Vec<CgWindowBasic> = Vec::new();
        assert!(classify_retained_membership(PID, W0, &facts(Some(&empty))).is_none());

        let cg = away_cg();
        let mut unreadable = facts(Some(&cg));
        unreadable.spaces = Vec::new();
        assert!(classify_retained_membership(PID, W0, &unreadable).is_none());
    }

    #[test]
    fn anchor_liveness_identity_fullscreen_and_minimized_refuse() {
        let cg = away_cg();
        let base = facts(Some(&cg));

        let mut absent = base.clone();
        absent.anchor = None;
        assert!(
            classify_retained_membership(PID, W0, &absent).is_none(),
            "no live non-tombstoned anchor never proves"
        );

        let mut replaced = base.clone();
        replaced.anchor = Some(anchor(W1));
        assert!(
            classify_retained_membership(PID, W0, &replaced).is_none(),
            "a retained anchor naming another wid never proves"
        );

        for fullscreen in [None, Some(false)] {
            let mut drifted = base.clone();
            drifted.anchor = Some(RetainedAnchorFacts {
                fullscreen,
                ..anchor(W0)
            });
            assert!(classify_retained_membership(PID, W0, &drifted).is_none());
        }

        for (before, after) in [
            (Some(true), Some(false)),
            (Some(false), Some(true)),
            (None, Some(false)),
            (Some(false), None),
        ] {
            let mut minimized = base.clone();
            minimized.anchor = Some(RetainedAnchorFacts {
                before_minimized: before,
                after_minimized: after,
                ..anchor(W0)
            });
            assert!(classify_retained_membership(PID, W0, &minimized).is_none());
        }

        let mut recycled = base.clone();
        recycled.identity_current = false;
        assert!(
            classify_retained_membership(PID, W0, &recycled).is_none(),
            "a recycled/replaced process never inherits the anchor"
        );
    }

    #[test]
    fn wrong_or_multi_sid_is_a_readable_non_member() {
        let cg = away_cg();
        let read = classify_retained_membership(PID, W0, &facts(Some(&cg)))
            .expect("readable membership facts");
        assert_eq!(
            classify_membership(Some(&read), PID, W0, 319),
            Ok(false),
            "a different readable singleton is definitely not this surface"
        );

        let mut split = facts(Some(&cg));
        split.spaces = vec![TARGET, 319];
        let read =
            classify_retained_membership(PID, W0, &split).expect("multi-Space stays readable");
        assert_eq!(classify_membership(Some(&read), PID, W0, TARGET), Ok(false));
    }
}

// --- Native tile identity-binding refusal reasons and production tally ---

const IDENTITY_PID: u32 = 4242;
const IDENTITY_EXE: &str = "/Applications/TextEdit.app/Contents/MacOS/TextEdit";
const IDENTITY_START: &str = "launch-token";

fn identity_scope() -> TileScope {
    TileScope::Scoped(AppScope {
        allowed: vec!["com.apple.TextEdit".to_owned()],
    })
}

#[test]
fn identity_refusal_reasons_cover_every_validation_predicate() {
    let scope = identity_scope();
    let textedit = Some("com.apple.TextEdit");
    // PID range comes first and carries the exact legacy message.
    assert_eq!(
        classify_identity_triple(
            &scope,
            0,
            textedit,
            Some(IDENTITY_EXE),
            Some(IDENTITY_START)
        ),
        Err(IdentityRefusalReason::PidOutOfRange)
    );
    assert_eq!(
        validate_identity_triple(
            &scope,
            0,
            textedit,
            Some(IDENTITY_EXE),
            Some(IDENTITY_START)
        )
        .unwrap_err(),
        "refusing out-of-range pid 0"
    );
    // Own-process suppression keeps its message and reason.
    assert_eq!(
        classify_identity_triple(
            &scope,
            std::process::id(),
            textedit,
            Some(IDENTITY_EXE),
            Some(IDENTITY_START),
        ),
        Err(IdentityRefusalReason::OwnProcess)
    );
    assert_eq!(
        validate_identity_triple(
            &scope,
            std::process::id(),
            textedit,
            Some(IDENTITY_EXE),
            Some(IDENTITY_START),
        )
        .unwrap_err(),
        "refusing own-process identity"
    );
    // Scoped selection predicates each stay distinct.
    for (bundle, reason, message) in [
        (
            "com.mitchellh.ghostty",
            IdentityRefusalReason::GhosttyScoped,
            "refusing Ghostty identity",
        ),
        (
            crate::BUNDLE_ID,
            IdentityRefusalReason::OwnBundleScoped,
            "refusing own-bundle identity",
        ),
        (
            crate::HELPER_BUNDLE_ID,
            IdentityRefusalReason::OwnHelperBundleScoped,
            "refusing own helper-bundle identity (unscoped product run; scoped fixtures list it explicitly)",
        ),
        (
            "com.apple.Calculator",
            IdentityRefusalReason::OutOfScope,
            "out of scope: refusing owner",
        ),
    ] {
        assert_eq!(
            classify_identity_triple(
                &scope,
                IDENTITY_PID,
                Some(bundle),
                Some(IDENTITY_EXE),
                Some(IDENTITY_START),
            ),
            Err(reason)
        );
        assert_eq!(
            validate_identity_triple(
                &scope,
                IDENTITY_PID,
                Some(bundle),
                Some(IDENTITY_EXE),
                Some(IDENTITY_START),
            )
            .unwrap_err(),
            message
        );
    }
    // Missing bundle (unknown provenance) is distinct from out of scope.
    assert_eq!(
        classify_identity_triple(
            &scope,
            IDENTITY_PID,
            None,
            Some(IDENTITY_EXE),
            Some(IDENTITY_START),
        ),
        Err(IdentityRefusalReason::UnknownBundle)
    );
    assert_eq!(
        validate_identity_triple(
            &scope,
            IDENTITY_PID,
            None,
            Some(IDENTITY_EXE),
            Some(IDENTITY_START),
        )
        .unwrap_err(),
        "unknown bundle: refusing owner"
    );
    // Missing executable and missing launch date stay distinct.
    assert_eq!(
        classify_identity_triple(&scope, IDENTITY_PID, textedit, None, Some(IDENTITY_START)),
        Err(IdentityRefusalReason::MissingExecutable)
    );
    assert_eq!(
        classify_identity_triple(
            &scope,
            IDENTITY_PID,
            textedit,
            Some(""),
            Some(IDENTITY_START)
        ),
        Err(IdentityRefusalReason::MissingExecutable)
    );
    assert_eq!(
        validate_identity_triple(&scope, IDENTITY_PID, textedit, None, Some(IDENTITY_START))
            .unwrap_err(),
        "refusing identity without an executable path"
    );
    assert_eq!(
        classify_identity_triple(&scope, IDENTITY_PID, textedit, Some(IDENTITY_EXE), None),
        Err(IdentityRefusalReason::MissingLaunchDate)
    );
    assert_eq!(
        classify_identity_triple(&scope, IDENTITY_PID, textedit, Some(IDENTITY_EXE), Some("")),
        Err(IdentityRefusalReason::MissingLaunchDate)
    );
    assert_eq!(
        validate_identity_triple(&scope, IDENTITY_PID, textedit, Some(IDENTITY_EXE), None)
            .unwrap_err(),
        "refusing identity without a launch date (no PID-reuse protection)"
    );
    // The complete triple binds through the typed path exactly as before.
    assert!(
        classify_identity_triple(
            &scope,
            IDENTITY_PID,
            textedit,
            Some(IDENTITY_EXE),
            Some(IDENTITY_START),
        )
        .is_ok()
    );
}

#[test]
fn unscoped_finder_is_ordinary_and_provenance_gaps_are_distinct() {
    let unscoped = TileScope::Unscoped { excluded: vec![] };
    let finder = "com.apple.finder";
    let finder_exe = "/System/Library/CoreServices/Finder.app/Contents/MacOS/Finder";
    let start = "finder-launch-token";
    // Finder is an ordinary unscoped candidate, not a refusal class: the
    // production discovery predicate and the binding gate both admit it.
    assert!(unscoped.allows_effect(Some(finder)));
    assert!(crate::dev_selection::launchable(
        &unscoped,
        IDENTITY_PID,
        finder
    ));
    let identity = classify_identity_triple(
        &unscoped,
        IDENTITY_PID,
        Some(finder),
        Some(finder_exe),
        Some(start),
    )
    .expect("a complete Finder triple binds unscoped");
    assert_eq!(identity.bundle.as_deref(), Some(finder));
    assert_eq!(identity.pid, IDENTITY_PID);
    assert!(
        validate_identity_triple(
            &unscoped,
            IDENTITY_PID,
            Some(finder),
            Some(finder_exe),
            Some(start),
        )
        .is_ok()
    );
    // Each missing provenance leg is its own reason: unknown bundle is not
    // folded into out-of-scope, and neither missing exe nor missing launch
    // date is folded into unknown bundle.
    assert_eq!(
        classify_identity_triple(&unscoped, IDENTITY_PID, None, Some(finder_exe), Some(start)),
        Err(IdentityRefusalReason::UnknownBundle)
    );
    assert_eq!(
        classify_identity_triple(&unscoped, IDENTITY_PID, Some(finder), None, Some(start)),
        Err(IdentityRefusalReason::MissingExecutable)
    );
    assert_eq!(
        classify_identity_triple(
            &unscoped,
            IDENTITY_PID,
            Some(finder),
            Some(finder_exe),
            None
        ),
        Err(IdentityRefusalReason::MissingLaunchDate)
    );
    // An explicit exclusion is out of scope, not missing provenance.
    let excluded = TileScope::Unscoped {
        excluded: vec![finder.to_owned()],
    };
    assert_eq!(
        classify_identity_triple(
            &excluded,
            IDENTITY_PID,
            Some(finder),
            Some(finder_exe),
            Some(start),
        ),
        Err(IdentityRefusalReason::OutOfScope)
    );
    // Scoped mode refuses an unlisted Finder by scope with the SAME
    // complete provenance: never misreported as a missing leg.
    assert_eq!(
        classify_identity_triple(
            &identity_scope(),
            IDENTITY_PID,
            Some(finder),
            Some(finder_exe),
            Some(start),
        ),
        Err(IdentityRefusalReason::OutOfScope)
    );
    assert_eq!(
        IdentityRefusalReason::UnknownBundle.token(),
        "identity-unknown-bundle"
    );
    assert_eq!(
        IdentityRefusalReason::OutOfScope.token(),
        "identity-out-of-scope"
    );
}

#[test]
fn identity_refusal_reason_tokens_are_bounded_and_unique() {
    let mut tokens = IdentityRefusalReason::ALL
        .iter()
        .map(|reason| reason.token())
        .collect::<Vec<_>>();
    assert_eq!(tokens.len(), 10);
    for token in &tokens {
        assert!(!token.is_empty());
        assert!(
            token
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'),
            "token {token} is fixed lowercase vocabulary"
        );
    }
    tokens.sort_unstable();
    tokens.dedup();
    assert_eq!(tokens.len(), 10, "every reason has its own token");
}

#[test]
fn identity_refusal_tally_counts_repeated_attempts_in_fixed_order() {
    let tally = IdentityRefusalTally::new();
    assert!(tally.snapshot().is_empty());
    tally.record(IdentityRefusalReason::OwnBundleScoped);
    tally.record(IdentityRefusalReason::OwnBundleScoped);
    tally.record(IdentityRefusalReason::MissingLaunchDate);
    assert_eq!(
        tally.snapshot(),
        vec![
            IdentityRefusalCount {
                reason: "identity-own-bundle".to_owned(),
                count: 2,
            },
            IdentityRefusalCount {
                reason: "identity-no-launch-date".to_owned(),
                count: 1,
            },
        ],
        "repeated generations tally separately in fixed reason order"
    );
}

#[test]
fn factory_records_each_actual_identity_refusal_once() {
    use crate::runtime_backend::AxBackendFactory;
    use std::sync::Arc;

    let tally = Arc::new(IdentityRefusalTally::new());
    let factory = ScopedAxFactory::new(AppScope {
        allowed: vec!["com.apple.TextEdit".to_owned()],
    })
    .expect("scope validates")
    .with_identity_refusal_tally(Arc::clone(&tally));
    // Reserved PIDs refuse before any live AppKit read, so this exercises
    // the real factory refusal path on every platform.
    for pid in [0u32, 1, 1] {
        let reason = match factory.create(pid) {
            Ok(_) => panic!("reserved pid {pid} must refuse"),
            Err(reason) => reason,
        };
        assert_eq!(reason, format!("refusing out-of-range pid {pid}"));
    }
    assert_eq!(
        tally.snapshot(),
        vec![IdentityRefusalCount {
            reason: "pid-out-of-range".to_owned(),
            count: 3,
        }],
        "each failed create records exactly once, repeated attempts included"
    );
}

#[test]
fn scoped_factory_worker_entry_is_temporary_for_pid_with_no_app() {
    use crate::runtime_backend::AxBackendFactory;
    use crate::runtime_types::WorkerStartupFailureKind;

    let factory = ScopedAxFactory::new(AppScope {
        allowed: vec!["com.apple.TextEdit".to_owned()],
    })
    .expect("scope validates");
    // No live app at this pid: the worker's independent read finds no
    // bundle, a temporary race (discovery only launched a pid whose
    // bundle it had just read non-empty). The legacy entry keeps the
    // exact pre-existing message.
    let failure = factory
        .create_for_worker(424242)
        .err()
        .expect("no app refuses");
    assert_eq!(failure.kind, WorkerStartupFailureKind::Temporary);
    assert_eq!(failure.reason, "unknown bundle: refusing owner");
    assert_eq!(
        factory.create(424242).err(),
        Some("unknown bundle: refusing owner".to_owned())
    );
}

#[test]
fn startup_failure_kind_retries_only_the_independent_read_gaps() {
    use crate::runtime_types::WorkerStartupFailureKind;
    // Only the independent-read gaps between discovery's read and the
    // worker's are temporary startup failures; every other identity
    // refusal keeps the permanent class.
    for reason in IdentityRefusalReason::ALL {
        let expected = match reason {
            IdentityRefusalReason::UnknownBundle
            | IdentityRefusalReason::MissingExecutable
            | IdentityRefusalReason::MissingLaunchDate => WorkerStartupFailureKind::Temporary,
            _ => WorkerStartupFailureKind::Permanent,
        };
        assert_eq!(reason.startup_failure_kind(), expected, "{reason:?}");
    }
}
