//! Persistent-above owner tests.

use crate::directional::{WindowId, WorkspaceId};
use crate::session::DomainKey;
use crate::world_engine::WorldEngine;
use crate::world_report::{
    AttemptOutcome, FrameSetter, ScopeAuthority, StateAttempt, StateProperty, StateTarget,
    WindowFact,
};
use crate::world_settlement_state::MAX_LIFETIME_RECOVERY_RETRIES;
use crate::world_v4_support_tests::{accepted, fact, float_fact, report_full, screen};

fn caps_above() -> crate::connection::HostCapabilities {
    crate::connection::HostCapabilities {
        fullscreen: true,
        maximize: true,
        native_sticky: true,
        above: true,
        ..Default::default()
    }
}

fn engine_above() -> WorldEngine {
    WorldEngine::new_test_bound_with_capabilities("gen-1", "adapter-1", caps_above())
        .expect("generation")
}

fn engine_no_above() -> WorldEngine {
    WorldEngine::new_test_bound_with_capabilities(
        "gen-1",
        "adapter-1",
        crate::connection::HostCapabilities::default(),
    )
    .expect("generation")
}

fn above_row(reply: &crate::world_report::WorldReplyV4, window: &str) -> Option<StateTarget> {
    reply
        .windows
        .iter()
        .find(|row| row.lifetime.0 == window)?
        .state
        .iter()
        .find(|row| row.property == StateProperty::Above)
        .copied()
}

#[test]
fn commandless_acquire_on_safe_float() {
    let mut engine = engine_above();
    let reply = accepted(
        &mut engine,
        &report_full(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![float_fact("win-a", "out-a", 100, 100)],
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    let row = above_row(&reply, "win-a").expect("above target minted");
    assert!(row.value);
    assert_eq!(row.authority, ScopeAuthority::Controlled);
    assert_eq!(row.command_seq, None);
    let binding = engine
        .world
        .settlement
        .retained_states
        .get(&(WindowId("win-a".to_owned()), StateProperty::Above))
        .expect("binding retained");
    assert!(binding.target.value);
    assert_eq!(binding.target.revision, reply.state_revision);
    assert!(binding.above_meta().is_some());
    assert!(!binding.spent);
}

#[test]
fn refused_acquire_retries_once_per_healthy_edge_and_three_per_lifetime() {
    let mut engine = engine_above();
    let window = WindowId("win-a".to_owned());
    let capture = |seq, scale| {
        let mut screen = screen("out-a", 0);
        screen.scale = scale;
        report_full(
            seq,
            seq,
            vec![screen],
            vec![float_fact("win-a", "out-a", 100, 100)],
            vec![],
            "win-a",
            None,
            None,
        )
    };
    let mut seq = 1;
    let mut scale = 1.0;
    let mut issued = accepted(&mut engine, &capture(seq, scale));
    for used in 0..=MAX_LIFETIME_RECOVERY_RETRIES {
        assert_eq!(
            above_row(&issued, "win-a").unwrap().authority,
            ScopeAuthority::Controlled
        );
        seq += 1;
        let mut refusal = capture(seq, scale);
        refusal.state_attempts.push(StateAttempt {
            window: window.clone(),
            property: StateProperty::Above,
            target: true,
            revision: issued.state_revision,
            disposition: FrameSetter::Refused,
            pre: Some(false),
            post: Some(false),
            attempt_ms: seq,
        });
        let refused = accepted(&mut engine, &refusal);
        assert_ne!(
            above_row(&refused, "win-a").unwrap().authority,
            ScopeAuthority::Controlled
        );
        seq += 1;
        let steady = accepted(&mut engine, &capture(seq, scale));
        assert_ne!(
            above_row(&steady, "win-a").unwrap().authority,
            ScopeAuthority::Controlled
        );
        seq += 1;
        scale += 0.25;
        issued = accepted(&mut engine, &capture(seq, scale));
        assert_eq!(
            above_row(&issued, "win-a").unwrap().authority == ScopeAuthority::Controlled,
            used < MAX_LIFETIME_RECOVERY_RETRIES,
        );
    }
    assert_eq!(
        engine.world.settlement.above_recovery_retries.get(&window),
        Some(&MAX_LIFETIME_RECOVERY_RETRIES),
    );
    let mut closed = capture(seq + 1, scale);
    closed.windows.clear();
    closed.closed.push(window.clone());
    closed.focused_global.clear();
    closed.foreground_known = false;
    accepted(&mut engine, &closed);
    assert!(
        !engine
            .world
            .settlement
            .above_recovery_retries
            .contains_key(&window)
    );
}

#[test]
fn acquire_accepts_unproduced_below_when_adapter_declares_it_unavailable() {
    // Windows declares `below` unavailable (no persistent below band) and
    // therefore reports `below: None`. The acquire gate must not demand a
    // fabricated negative, but a present below=true still refuses.
    let mut caps = caps_above();
    caps.unavailable_facts = vec![crate::connection::FactName::Below];
    let mut engine = WorldEngine::new_test_bound_with_capabilities("gen-1", "adapter-1", caps)
        .expect("generation");
    let mut plain = float_fact("win-a", "out-a", 100, 100);
    plain.below = None;
    let reply = accepted(
        &mut engine,
        &report_full(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![plain],
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    let row = above_row(&reply, "win-a").expect("above target minted without a below fact");
    assert!(row.value);

    let mut below = float_fact("win-b", "out-a", 100, 100);
    below.below = Some(true);
    let reply = accepted(
        &mut engine,
        &report_full(
            2,
            1,
            vec![screen("out-a", 0)],
            vec![below],
            vec![],
            "win-b",
            None,
            None,
        ),
    );
    assert!(
        above_row(&reply, "win-b").is_none(),
        "a present below=true still refuses acquisition"
    );
}

#[test]
fn exact_proof_owns_and_holds_without_renewal() {
    let mut engine = engine_above();
    let first = accepted(
        &mut engine,
        &report_full(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![float_fact("win-a", "out-a", 100, 100)],
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    let rev = first.state_revision;
    let mut shown = float_fact("win-a", "out-a", 100, 100);
    shown.above = Some(true);
    let mut proven = report_full(
        2,
        2,
        vec![screen("out-a", 0)],
        vec![shown],
        vec![],
        "win-a",
        None,
        None,
    );
    proven.state_attempts = vec![StateAttempt {
        window: WindowId("win-a".to_owned()),
        property: StateProperty::Above,
        target: true,
        revision: rev,
        disposition: FrameSetter::Accepted,
        pre: Some(false),
        post: Some(true),
        attempt_ms: 7,
    }];
    let reply = accepted(&mut engine, &proven);
    let binding = engine
        .world
        .settlement
        .retained_states
        .get(&(WindowId("win-a".to_owned()), StateProperty::Above))
        .expect("binding retained");
    assert!(binding.spent);
    assert_eq!(binding.disposition, AttemptOutcome::Applied);
    // Spent proof never reauthorizes: no Controlled renewal.
    assert!(
        above_row(&reply, "win-a").is_none_or(|row| row.authority != ScopeAuthority::Controlled)
    );
    // Observation-only followup renews nothing.
    let quiet = accepted(
        &mut engine,
        &report_full(
            3,
            3,
            vec![screen("out-a", 0)],
            vec![{
                let mut row = float_fact("win-a", "out-a", 100, 100);
                row.above = Some(true);
                row
            }],
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    let binding = engine
        .world
        .settlement
        .retained_states
        .get(&(WindowId("win-a".to_owned()), StateProperty::Above))
        .expect("binding retained");
    assert_eq!(binding.target.revision, rev);
    assert!(
        above_row(&quiet, "win-a").is_none_or(|row| row.authority != ScopeAuthority::Controlled)
    );
}

#[test]
fn lost_acquire_republish_accepts_republished_stamp() {
    // Lost commandless acquire at R: the observation-only republish at
    // R+1 carries the Controlled row (`command_seq: None`) with the
    // same binding revision, and the first acted-on attempt stamps R+1
    // and latches as the original raw evidence.
    let mut engine = engine_above();
    let first = accepted(
        &mut engine,
        &report_full(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![float_fact("win-a", "out-a", 100, 100)],
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    let rev = first.state_revision;
    let row = above_row(&first, "win-a").expect("acquire target");
    assert!(row.value);
    assert_eq!(row.authority, ScopeAuthority::Controlled);
    assert_eq!(row.command_seq, None);
    // The acquire reply is lost: native stays below, so the next
    // observation-only reply republishes Controlled with the same
    // binding revision.
    let second = accepted(
        &mut engine,
        &report_full(
            2,
            2,
            vec![screen("out-a", 0)],
            vec![float_fact("win-a", "out-a", 100, 100)],
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    assert_eq!(second.state_revision, rev + 1);
    let row = above_row(&second, "win-a").expect("republished target");
    assert!(row.value);
    assert_eq!(row.authority, ScopeAuthority::Controlled);
    assert_eq!(row.command_seq, None);
    assert_eq!(
        engine
            .world
            .settlement
            .retained_states
            .get(&(WindowId("win-a".to_owned()), StateProperty::Above))
            .expect("binding retained")
            .target
            .revision,
        rev,
    );
    // First acted-on attempt stamps the republish revision R+1.
    let mut shown = float_fact("win-a", "out-a", 100, 100);
    shown.above = Some(true);
    let mut proven = report_full(
        3,
        3,
        vec![screen("out-a", 0)],
        vec![shown],
        vec![],
        "win-a",
        None,
        None,
    );
    let attempt_row = StateAttempt {
        window: WindowId("win-a".to_owned()),
        property: StateProperty::Above,
        target: true,
        revision: rev + 1,
        disposition: FrameSetter::Accepted,
        pre: Some(false),
        post: Some(true),
        attempt_ms: 7,
    };
    proven.state_attempts = vec![attempt_row.clone()];
    accepted(&mut engine, &proven);
    let binding = engine
        .world
        .settlement
        .retained_states
        .get(&(WindowId("win-a".to_owned()), StateProperty::Above))
        .expect("binding retained");
    assert!(binding.spent);
    assert_eq!(
        binding.pending.as_ref(),
        Some(&crate::world_attempts::PropertyAttempt::from_state_attempt(
            &attempt_row
        ))
    );
    assert_eq!(binding.disposition, AttemptOutcome::Applied);
}

#[test]
fn float_to_tile_releases_false_only_after_proof() {
    let mut engine = engine_above();
    let first = accepted(
        &mut engine,
        &report_full(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![float_fact("win-a", "out-a", 100, 100)],
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    let rev = first.state_revision;
    let mut shown = float_fact("win-a", "out-a", 100, 100);
    shown.above = Some(true);
    let mut proven = report_full(
        2,
        2,
        vec![screen("out-a", 0)],
        vec![shown],
        vec![],
        "win-a",
        None,
        None,
    );
    proven.state_attempts = vec![StateAttempt {
        window: WindowId("win-a".to_owned()),
        property: StateProperty::Above,
        target: true,
        revision: rev,
        disposition: FrameSetter::Accepted,
        pre: Some(false),
        post: Some(true),
        attempt_ms: 7,
    }];
    accepted(&mut engine, &proven);
    // Tile the window: ordinary fact drops float membership while native
    // still holds the proven true (core must clear it).
    let mut tiled = fact("win-a", "out-a", 0);
    tiled.above = Some(true);
    let reply = accepted(
        &mut engine,
        &report_full(
            3,
            3,
            vec![screen("out-a", 0)],
            vec![tiled],
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    let row = above_row(&reply, "win-a").expect("release minted");
    assert!(!row.value);
    assert_eq!(row.authority, ScopeAuthority::Controlled);
    assert_eq!(row.command_seq, None);
    let binding = engine
        .world
        .settlement
        .retained_states
        .get(&(WindowId("win-a".to_owned()), StateProperty::Above))
        .expect("binding retained");
    assert!(!binding.target.value);
    assert!(binding.target.revision > rev);
    assert!(!binding.spent);
}

#[test]
fn unproven_float_to_tile_releases_nothing() {
    let mut engine = engine_above();
    accepted(
        &mut engine,
        &report_full(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![float_fact("win-a", "out-a", 100, 100)],
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    assert!(
        engine
            .world
            .settlement
            .retained_states
            .contains_key(&(WindowId("win-a".to_owned()), StateProperty::Above))
    );
    // Tile before any proof: no owned preimage, so no false write and
    // no stale latch.
    let reply = accepted(
        &mut engine,
        &report_full(
            2,
            2,
            vec![screen("out-a", 0)],
            vec![fact("win-a", "out-a", 0)],
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    assert!(above_row(&reply, "win-a").is_none());
    assert!(
        !engine
            .world
            .settlement
            .retained_states
            .contains_key(&(WindowId("win-a".to_owned()), StateProperty::Above))
    );
}

#[test]
fn preexisting_stacking_facts_mint_nothing() {
    for (above, below) in [
        (Some(true), Some(false)),
        (Some(false), Some(true)),
        (Some(true), Some(true)),
        (None, Some(false)),
        (Some(false), None),
    ] {
        let mut engine = engine_above();
        let mut row = float_fact("win-a", "out-a", 100, 100);
        row.above = above;
        row.below = below;
        let reply = accepted(
            &mut engine,
            &report_full(
                1,
                1,
                vec![screen("out-a", 0)],
                vec![row],
                vec![],
                "win-a",
                None,
                None,
            ),
        );
        assert!(
            above_row(&reply, "win-a").is_none(),
            "above={above:?} below={below:?}"
        );
        assert!(
            !engine
                .world
                .settlement
                .retained_states
                .contains_key(&(WindowId("win-a".to_owned()), StateProperty::Above)),
            "above={above:?} below={below:?}"
        );
    }
}

#[test]
fn no_capability_means_no_binding_or_target() {
    let mut engine = engine_no_above();
    let reply = accepted(
        &mut engine,
        &report_full(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![float_fact("win-a", "out-a", 100, 100)],
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    assert!(above_row(&reply, "win-a").is_none());
    assert!(engine.world.settlement.retained_states.is_empty());
}

#[test]
fn failed_acquire_never_retries_or_invents_ownership() {
    let mut engine = engine_above();
    let first = accepted(
        &mut engine,
        &report_full(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![float_fact("win-a", "out-a", 100, 100)],
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    let rev = first.state_revision;
    let mut refused = report_full(
        2,
        2,
        vec![screen("out-a", 0)],
        vec![float_fact("win-a", "out-a", 100, 100)],
        vec![],
        "win-a",
        None,
        None,
    );
    refused.state_attempts = vec![StateAttempt {
        window: WindowId("win-a".to_owned()),
        property: StateProperty::Above,
        target: true,
        revision: rev,
        disposition: FrameSetter::Refused,
        pre: Some(false),
        post: Some(false),
        attempt_ms: 7,
    }];
    accepted(&mut engine, &refused);
    let binding = engine
        .world
        .settlement
        .retained_states
        .get(&(WindowId("win-a".to_owned()), StateProperty::Above))
        .expect("binding retained");
    assert!(binding.spent);
    assert_eq!(binding.disposition, AttemptOutcome::RefusedProven);
    // Still floating, still false: no blind retry, same revision.
    let reply = accepted(
        &mut engine,
        &report_full(
            3,
            3,
            vec![screen("out-a", 0)],
            vec![float_fact("win-a", "out-a", 100, 100)],
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    let binding = engine
        .world
        .settlement
        .retained_states
        .get(&(WindowId("win-a".to_owned()), StateProperty::Above))
        .expect("binding retained");
    assert_eq!(binding.target.revision, rev);
    assert!(
        above_row(&reply, "win-a").is_none_or(|row| row.authority != ScopeAuthority::Controlled)
    );
}

/// Drive one keep-above owner through acquire proof, tile release, and
/// one proven release refusal. Returns the refused release target
/// revision and the next unused report/observation sequence.
fn refuse_owned_release(engine: &mut WorldEngine, window: &str) -> (u64, u64) {
    let tiled = || {
        let mut row = fact(window, "out-a", 0);
        row.above = Some(true);
        row
    };
    let first = accepted(
        engine,
        &report_full(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![float_fact(window, "out-a", 100, 100)],
            vec![],
            window,
            None,
            None,
        ),
    );
    prove_above(engine, 2, window, first.state_revision, false);
    let release = accepted(
        engine,
        &report_full(
            3,
            3,
            vec![screen("out-a", 0)],
            vec![tiled()],
            vec![],
            window,
            None,
            None,
        ),
    );
    assert!(
        !above_row(&release, window)
            .expect("release target minted")
            .value
    );
    let mut refusal = report_full(
        4,
        4,
        vec![screen("out-a", 0)],
        vec![tiled()],
        vec![],
        window,
        None,
        None,
    );
    refusal.state_attempts = vec![StateAttempt {
        window: WindowId(window.to_owned()),
        property: StateProperty::Above,
        target: false,
        revision: release.state_revision,
        disposition: FrameSetter::Refused,
        pre: Some(true),
        post: Some(true),
        attempt_ms: 7,
    }];
    accepted(engine, &refusal);
    let binding = engine
        .world
        .settlement
        .retained_states
        .get(&(WindowId(window.to_owned()), StateProperty::Above))
        .expect("failed release keeps ownership");
    assert!(binding.spent);
    assert_eq!(binding.disposition, AttemptOutcome::RefusedProven);
    (release.state_revision, 5)
}

#[test]
fn refused_release_retries_once_per_healthy_edge_and_three_per_lifetime() {
    let mut engine = engine_above();
    let window = WindowId("win-a".to_owned());
    let (_, mut seq) = refuse_owned_release(&mut engine, "win-a");
    let capture = |seq: u64, scale: f64| {
        let mut screen = screen("out-a", 0);
        screen.scale = scale;
        let mut tiled = fact("win-a", "out-a", 0);
        tiled.above = Some(true);
        report_full(
            seq,
            seq,
            vec![screen],
            vec![tiled],
            vec![],
            "win-a",
            None,
            None,
        )
    };
    let mut scale = 1.0;
    let mut last_rev = 0;
    for used in 0..=MAX_LIFETIME_RECOVERY_RETRIES {
        seq += 1;
        scale += 0.25;
        let recovered = accepted(&mut engine, &capture(seq, scale));
        let row = above_row(&recovered, "win-a").expect("failed release keeps a row");
        assert!(!row.value);
        assert_eq!(
            row.authority == ScopeAuthority::Controlled,
            used < MAX_LIFETIME_RECOVERY_RETRIES,
            "failed release retry {used} within the lifetime budget"
        );
        if used == MAX_LIFETIME_RECOVERY_RETRIES {
            break;
        }
        last_rev = recovered.state_revision;
        seq += 1;
        let mut refusal = capture(seq, scale);
        refusal.state_attempts.push(StateAttempt {
            window: window.clone(),
            property: StateProperty::Above,
            target: false,
            revision: last_rev,
            disposition: FrameSetter::Refused,
            pre: Some(true),
            post: Some(true),
            attempt_ms: seq,
        });
        let refused = accepted(&mut engine, &refusal);
        assert_ne!(
            above_row(&refused, "win-a").unwrap().authority,
            ScopeAuthority::Controlled
        );
        seq += 1;
        let steady = accepted(&mut engine, &capture(seq, scale));
        assert_ne!(
            above_row(&steady, "win-a").unwrap().authority,
            ScopeAuthority::Controlled
        );
    }
    assert_eq!(
        engine.world.settlement.above_recovery_retries.get(&window),
        Some(&MAX_LIFETIME_RECOVERY_RETRIES),
    );
    let binding = engine
        .world
        .settlement
        .retained_states
        .get(&(window, StateProperty::Above))
        .expect("exhausted failed release keeps ownership");
    assert!(!binding.target.value);
    assert_eq!(binding.target.revision, last_rev);
    assert_eq!(binding.disposition, AttemptOutcome::RefusedProven);
}

#[test]
fn refused_suspension_release_retries_while_still_floating() {
    let mut engine = engine_above();
    let window = WindowId("win-a".to_owned());
    // Alternate a second output between held and complete: each
    // recovery capture is a readable recovery edge without changing
    // out-a's topology or fences while the fullscreen owner holds.
    let capture = |seq: u64, recovered: bool| {
        let mut screens = vec![screen("out-a", 0)];
        if recovered {
            screens.push(screen("out-b", 800));
        }
        let mut owned = float_fact("win-a", "out-a", 100, 100);
        owned.above = Some(true);
        let mut full = fact("win-full", "out-a", 300);
        full.fullscreen = Some(true);
        let mut report = report_full(
            seq,
            seq,
            screens,
            vec![owned, full],
            vec![],
            "win-full",
            None,
            None,
        );
        if !recovered {
            report.held_screens = vec![crate::world_report::HeldScreenRow {
                output: crate::directional::OutputId("out-b".to_owned()),
                ordinal: 1,
                diagnostic: crate::world_report::RowDiagnostic {
                    scope: crate::world_report::AuthorityScope::Output(
                        crate::directional::OutputId("out-b".to_owned()),
                    ),
                    row: crate::world_report::RowDiagnosticLane::Screen,
                    id: Some("out-b".to_owned()),
                    kind: crate::world_report::RowDiagnosticKind::Unreadable,
                },
            }];
        }
        report
    };
    let first = accepted(
        &mut engine,
        &report_full(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![float_fact("win-a", "out-a", 100, 100)],
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    prove_above(&mut engine, 2, "win-a", first.state_revision, false);
    // Focused fullscreen on the float's home suspends the owner with a
    // false transition while the window stays floating.
    let mut seq = 3;
    let suspended = accepted(&mut engine, &capture(seq, false));
    let row = above_row(&suspended, "win-a").expect("suspension release");
    assert!(!row.value);
    assert_eq!(row.authority, ScopeAuthority::Controlled);
    seq += 1;
    let mut refusal = capture(seq, false);
    refusal.state_attempts.push(StateAttempt {
        window: window.clone(),
        property: StateProperty::Above,
        target: false,
        revision: suspended.state_revision,
        disposition: FrameSetter::Refused,
        pre: Some(true),
        post: Some(true),
        attempt_ms: seq,
    });
    let refused = accepted(&mut engine, &refusal);
    assert_ne!(
        above_row(&refused, "win-a").unwrap().authority,
        ScopeAuthority::Controlled
    );
    let binding = engine
        .world
        .settlement
        .retained_states
        .get(&(window.clone(), StateProperty::Above))
        .expect("failed suspension release keeps ownership");
    assert!(!binding.target.value);
    assert_eq!(binding.disposition, AttemptOutcome::RefusedProven);
    // Still floating under the focused fullscreen: recovery edges retry
    // the suspension release within the shared lifetime budget.
    let mut last_rev = 0;
    for used in 0..=MAX_LIFETIME_RECOVERY_RETRIES {
        seq += 1;
        let recovered = accepted(&mut engine, &capture(seq, true));
        let row = above_row(&recovered, "win-a").expect("failed suspension keeps a row");
        assert!(!row.value);
        assert_eq!(
            row.authority == ScopeAuthority::Controlled,
            used < MAX_LIFETIME_RECOVERY_RETRIES,
            "failed suspension retry {used} within the lifetime budget"
        );
        if used == MAX_LIFETIME_RECOVERY_RETRIES {
            break;
        }
        last_rev = recovered.state_revision;
        seq += 1;
        let mut refusal = capture(seq, false);
        refusal.state_attempts.push(StateAttempt {
            window: window.clone(),
            property: StateProperty::Above,
            target: false,
            revision: last_rev,
            disposition: FrameSetter::Refused,
            pre: Some(true),
            post: Some(true),
            attempt_ms: seq,
        });
        let refused = accepted(&mut engine, &refusal);
        assert_ne!(
            above_row(&refused, "win-a").unwrap().authority,
            ScopeAuthority::Controlled
        );
        seq += 1;
        let steady = accepted(&mut engine, &capture(seq, false));
        assert_ne!(
            above_row(&steady, "win-a").unwrap().authority,
            ScopeAuthority::Controlled
        );
    }
    assert_eq!(
        engine.world.settlement.above_recovery_retries.get(&window),
        Some(&MAX_LIFETIME_RECOVERY_RETRIES),
    );
    let binding = engine
        .world
        .settlement
        .retained_states
        .get(&(window, StateProperty::Above))
        .expect("exhausted suspension keeps ownership");
    assert!(!binding.target.value);
    assert_eq!(binding.target.revision, last_rev);
    assert_eq!(binding.disposition, AttemptOutcome::RefusedProven);
}

#[test]
fn refused_release_converges_when_native_above_reads_false() {
    let mut engine = engine_above();
    let (refused_rev, seq) = refuse_owned_release(&mut engine, "win-a");
    let mut cleared = fact("win-a", "out-a", 0);
    cleared.above = Some(false);
    accepted(
        &mut engine,
        &report_full(
            seq,
            seq,
            vec![screen("out-a", 0)],
            vec![cleared],
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    let binding = engine
        .world
        .settlement
        .retained_states
        .get(&(WindowId("win-a".to_owned()), StateProperty::Above))
        .expect("converged refusal retained");
    assert_eq!(
        binding.disposition,
        AttemptOutcome::Applied,
        "a proven refusal converges once the host reads the refused target"
    );
    assert_eq!(binding.target.revision, refused_rev);
    assert!(binding.spent);
    let mut floating = float_fact("win-a", "out-a", 100, 100);
    floating.above = Some(false);
    let reply = accepted(
        &mut engine,
        &report_full(
            seq + 1,
            seq + 1,
            vec![screen("out-a", 0)],
            vec![floating],
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    let row = above_row(&reply, "win-a").expect("reacquire after refusal convergence");
    assert!(row.value);
    assert_eq!(row.authority, ScopeAuthority::Controlled);
    let binding = engine
        .world
        .settlement
        .retained_states
        .get(&(WindowId("win-a".to_owned()), StateProperty::Above))
        .expect("reacquired binding");
    assert!(binding.target.value);
    assert!(binding.target.revision > refused_rev);
    assert_eq!(binding.disposition, AttemptOutcome::Unattempted);
}

#[test]
fn refused_release_convergence_preserves_external_below_latch() {
    let mut engine = engine_above();
    let (_, seq) = refuse_owned_release(&mut engine, "win-a");
    let mut cleared_below = fact("win-a", "out-a", 0);
    cleared_below.above = Some(false);
    cleared_below.below = Some(true);
    accepted(
        &mut engine,
        &report_full(
            seq,
            seq,
            vec![screen("out-a", 0)],
            vec![cleared_below],
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    let binding = engine
        .world
        .settlement
        .retained_states
        .get(&(WindowId("win-a".to_owned()), StateProperty::Above))
        .expect("latched refusal retained");
    assert_eq!(binding.disposition, AttemptOutcome::Applied);
    assert!(binding.above_meta().is_some_and(|meta| meta.latched));
    // A latched tombstone still blocks reacquisition even once the
    // below band clears.
    let mut floating = float_fact("win-a", "out-a", 100, 100);
    floating.above = Some(false);
    floating.below = Some(false);
    let reply = accepted(
        &mut engine,
        &report_full(
            seq + 1,
            seq + 1,
            vec![screen("out-a", 0)],
            vec![floating],
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    assert!(above_row(&reply, "win-a").is_none());
    assert!(
        engine
            .world
            .settlement
            .retained_states
            .get(&(WindowId("win-a".to_owned()), StateProperty::Above))
            .is_some_and(|binding| binding.above_meta().is_some_and(|meta| meta.latched))
    );
    // Native preowned-above still resets the latch and stays untouched.
    let mut preowned = float_fact("win-a", "out-a", 100, 100);
    preowned.above = Some(true);
    let reply = accepted(
        &mut engine,
        &report_full(
            seq + 2,
            seq + 2,
            vec![screen("out-a", 0)],
            vec![preowned],
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    assert!(above_row(&reply, "win-a").is_none());
    assert!(
        !engine
            .world
            .settlement
            .retained_states
            .contains_key(&(WindowId("win-a".to_owned()), StateProperty::Above))
    );
}

#[test]
fn refused_release_convergence_skips_already_latched_binding() {
    let mut engine = engine_above();
    let (_, seq) = refuse_owned_release(&mut engine, "win-a");
    let mut belowed = fact("win-a", "out-a", 0);
    belowed.above = Some(true);
    belowed.below = Some(true);
    accepted(
        &mut engine,
        &report_full(
            seq,
            seq,
            vec![screen("out-a", 0)],
            vec![belowed],
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    let binding = engine
        .world
        .settlement
        .retained_states
        .get(&(WindowId("win-a".to_owned()), StateProperty::Above))
        .expect("latched refusal retained");
    assert_eq!(binding.disposition, AttemptOutcome::RefusedProven);
    assert!(binding.above_meta().is_some_and(|meta| meta.latched));
    // A later native false reading never rewrites an already-latched
    // refusal, so the latch ordering and evidence stay untouched.
    let mut cleared = fact("win-a", "out-a", 0);
    cleared.above = Some(false);
    cleared.below = Some(true);
    accepted(
        &mut engine,
        &report_full(
            seq + 1,
            seq + 1,
            vec![screen("out-a", 0)],
            vec![cleared],
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    let binding = engine
        .world
        .settlement
        .retained_states
        .get(&(WindowId("win-a".to_owned()), StateProperty::Above))
        .expect("already-latched refusal retained");
    assert_eq!(binding.disposition, AttemptOutcome::RefusedProven);
    assert!(binding.above_meta().is_some_and(|meta| meta.latched));
}

#[test]
fn observed_above_target_promotes_and_adopts_ownership() {
    // R1 Above arm: an adapter-invoked but unreported acquire converges
    // when the host later reads the target true. The promoted Applied
    // binding is adopted as owned producer state (Controlled row), not
    // retired, and no retry/write is issued.
    let mut engine = engine_above();
    let first = accepted(
        &mut engine,
        &report_full(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![float_fact("win-a", "out-a", 100, 100)],
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    let rev = first.state_revision;
    let mut unresolved = report_full(
        2,
        2,
        vec![screen("out-a", 0)],
        vec![float_fact("win-a", "out-a", 100, 100)],
        vec![],
        "win-a",
        None,
        None,
    );
    unresolved.state_attempts = vec![StateAttempt {
        window: WindowId("win-a".to_owned()),
        property: StateProperty::Above,
        target: true,
        revision: rev,
        disposition: FrameSetter::Threw,
        pre: Some(false),
        post: None,
        attempt_ms: 7,
    }];
    accepted(&mut engine, &unresolved);
    let binding = engine
        .world
        .settlement
        .retained_states
        .get(&(WindowId("win-a".to_owned()), StateProperty::Above))
        .expect("binding retained");
    assert_eq!(binding.disposition, AttemptOutcome::PossiblyExecuted);
    let mut owned = float_fact("win-a", "out-a", 100, 100);
    owned.above = Some(true);
    let reply = accepted(
        &mut engine,
        &report_full(
            3,
            3,
            vec![screen("out-a", 0)],
            vec![owned],
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    let binding = engine
        .world
        .settlement
        .retained_states
        .get(&(WindowId("win-a".to_owned()), StateProperty::Above))
        .expect("owned binding retained");
    assert_eq!(binding.disposition, AttemptOutcome::Applied);
    assert!(binding.target.value, "owned target retained");
    let row = above_row(&reply, "win-a").expect("target row retained");
    assert!(row.value);
    assert!(
        row.authority != ScopeAuthority::Controlled,
        "spent convergence never renews Controlled authority"
    );
}

#[test]
fn raw_true_alone_never_invents_ownership() {
    // No binding exists: raw true with no exact proof mints nothing
    // and records nothing, even though the fact reads applied.
    let mut engine = engine_above();
    let mut row = float_fact("win-a", "out-a", 100, 100);
    row.above = Some(true);
    let reply = accepted(
        &mut engine,
        &report_full(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![row],
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    assert!(above_row(&reply, "win-a").is_none());
    assert!(
        !engine
            .world
            .settlement
            .retained_states
            .contains_key(&(WindowId("win-a".to_owned()), StateProperty::Above))
    );
}

fn prove_above(engine: &mut WorldEngine, seq: u64, window: &str, rev: u64, pre: bool) {
    let mut shown = float_fact(window, "out-a", 100, 100);
    shown.above = Some(true);
    let mut report = report_full(
        seq,
        seq,
        vec![screen("out-a", 0)],
        vec![shown],
        vec![],
        window,
        None,
        None,
    );
    report.state_attempts = vec![StateAttempt {
        window: WindowId(window.to_owned()),
        property: StateProperty::Above,
        target: true,
        revision: rev,
        disposition: FrameSetter::Accepted,
        pre: Some(pre),
        post: Some(true),
        attempt_ms: 7,
    }];
    accepted(engine, &report);
}

#[test]
fn focused_fullscreen_suspends_homed_scope_then_resumes() {
    let mut engine = engine_above();
    let first = accepted(
        &mut engine,
        &report_full(
            1,
            1,
            vec![screen("out-a", 0), screen("out-b", 800)],
            vec![
                float_fact("win-float", "out-a", 100, 100),
                float_fact("win-other", "out-b", 900, 100),
                fact("win-full", "out-a", 300),
            ],
            vec![],
            "win-float",
            None,
            None,
        ),
    );
    let rev = first.state_revision;
    // Prove both acquisitions sequentially (same authorizing revision).
    for (seq, window) in [(2u64, "win-float"), (3u64, "win-other")] {
        let mut a = float_fact("win-float", "out-a", 100, 100);
        a.above = Some(true);
        let mut b = float_fact("win-other", "out-b", 900, 100);
        b.above = Some(true);
        let mut report = report_full(
            seq,
            seq,
            vec![screen("out-a", 0), screen("out-b", 800)],
            vec![a, b, fact("win-full", "out-a", 300)],
            vec![],
            window,
            None,
            None,
        );
        report.state_attempts = vec![StateAttempt {
            window: WindowId(window.to_owned()),
            property: StateProperty::Above,
            target: true,
            revision: rev,
            disposition: FrameSetter::Accepted,
            pre: Some(false),
            post: Some(true),
            attempt_ms: 7,
        }];
        accepted(&mut engine, &report);
    }
    for window in ["win-float", "win-other"] {
        let binding = engine
            .world
            .settlement
            .retained_states
            .get(&(WindowId(window.to_owned()), StateProperty::Above))
            .expect("proven binding");
        assert_eq!(binding.disposition, AttemptOutcome::Applied);
        assert!(binding.spent);
    }
    // Focused fullscreen on out-a suspends the homed float only.
    let mut full = fact("win-full", "out-a", 300);
    full.fullscreen = Some(true);
    let mut a = float_fact("win-float", "out-a", 100, 100);
    a.above = Some(true);
    let mut b = float_fact("win-other", "out-b", 900, 100);
    b.above = Some(true);
    let reply = accepted(
        &mut engine,
        &report_full(
            4,
            4,
            vec![screen("out-a", 0), screen("out-b", 800)],
            vec![a, b, full],
            vec![],
            "win-full",
            None,
            None,
        ),
    );
    let suspended = above_row(&reply, "win-float").expect("suspension false");
    assert!(!suspended.value);
    assert_eq!(suspended.authority, ScopeAuthority::Controlled);
    assert_eq!(suspended.command_seq, None);
    // Other output unaffected: no fresh false, revision stable.
    let other_rev = engine
        .world
        .settlement
        .retained_states
        .get(&(WindowId("win-other".to_owned()), StateProperty::Above))
        .expect("other retained")
        .target
        .revision;
    assert!(
        above_row(&reply, "win-other")
            .is_none_or(|row| row.value || row.authority != ScopeAuthority::Controlled)
    );
    let suspension_rev = engine
        .world
        .settlement
        .retained_states
        .get(&(WindowId("win-float".to_owned()), StateProperty::Above))
        .expect("suspension binding")
        .target
        .revision;
    assert!(
        suspension_rev > rev,
        "suspension is a fresh transition, not a retry"
    );
    assert_eq!(
        engine
            .world
            .settlement
            .retained_states
            .get(&(WindowId("win-other".to_owned()), StateProperty::Above))
            .expect("other retained")
            .target
            .revision,
        other_rev
    );
    // Prove the suspension false, then exit fullscreen and resume true.
    let mut a = float_fact("win-float", "out-a", 100, 100);
    a.above = Some(false);
    let mut b = float_fact("win-other", "out-b", 900, 100);
    b.above = Some(true);
    let mut full = fact("win-full", "out-a", 300);
    full.fullscreen = Some(true);
    let mut proven = report_full(
        5,
        5,
        vec![screen("out-a", 0), screen("out-b", 800)],
        vec![a, b, full],
        vec![],
        "win-full",
        None,
        None,
    );
    proven.state_attempts = vec![StateAttempt {
        window: WindowId("win-float".to_owned()),
        property: StateProperty::Above,
        target: false,
        revision: suspension_rev,
        disposition: FrameSetter::Accepted,
        pre: Some(true),
        post: Some(false),
        attempt_ms: 7,
    }];
    accepted(&mut engine, &proven);
    let binding = engine
        .world
        .settlement
        .retained_states
        .get(&(WindowId("win-float".to_owned()), StateProperty::Above))
        .expect("proven suspension");
    assert_eq!(binding.disposition, AttemptOutcome::Applied);
    assert!(!binding.target.value);
    let mut a = float_fact("win-float", "out-a", 100, 100);
    a.above = Some(false);
    let mut b = float_fact("win-other", "out-b", 900, 100);
    b.above = Some(true);
    let resumed = accepted(
        &mut engine,
        &report_full(
            6,
            6,
            vec![screen("out-a", 0), screen("out-b", 800)],
            vec![a, b, fact("win-full", "out-a", 300)],
            vec![],
            "win-float",
            None,
            None,
        ),
    );
    let row = above_row(&resumed, "win-float").expect("resume true");
    assert!(row.value);
    assert_eq!(row.authority, ScopeAuthority::Controlled);
    assert_eq!(row.command_seq, None);
}

/// Builds the two-output scene through real reports and commands
/// only (finding 5): bootstrap reports admit the shown/other floats
/// and prove their above, a real `SelectTrailing` command creates a
/// second workspace on `out-a`, sticky+hidden floats are admitted
/// while it is shown, then a real `SelectWorkspace` returns to the
/// first workspace. Consumes seq 1..=7 and proves shown, sticky and
/// other above. Workspace ids are read back from retained mapping
/// after the real commands mint them; no state is written here.
fn real_above_scene(engine: &mut WorldEngine, full_template: &WindowFact) {
    use crate::directional::OutputId;
    let plain_full = || full_template.clone();
    let mut shown = float_fact("win-shown", "out-a", 200, 100);
    shown.above = Some(false);
    let mut other = float_fact("win-other", "out-b", 900, 100);
    other.above = Some(false);
    let first = accepted(
        engine,
        &above_scene_report(1, vec![plain_full(), shown, other], "win-shown"),
    );
    let rev = first.state_revision;
    let shown_ws = engine.world.workspace.views["out-a"].clone();
    // Prove shown (seq2) and other (seq3) acquisitions.
    for (seq, window) in [(2u64, "win-shown"), (3u64, "win-other")] {
        let mut shown = float_fact("win-shown", "out-a", 200, 100);
        shown.above = Some(true);
        let mut other = float_fact("win-other", "out-b", 900, 100);
        other.above = Some(window == "win-other");
        let mut report = above_scene_report(seq, vec![plain_full(), shown, other], window);
        report.state_attempts = vec![StateAttempt {
            window: WindowId(window.to_owned()),
            property: StateProperty::Above,
            target: true,
            revision: rev,
            disposition: FrameSetter::Accepted,
            pre: Some(false),
            post: Some(true),
            attempt_ms: 7,
        }];
        accepted(engine, &report);
    }
    // Real trailing creation+selection on out-a (seq4). The shown
    // float is host-hidden while its workspace is unshown (seq4-7).
    let mut shown = float_fact("win-shown", "out-a", 200, 100);
    shown.above = Some(true);
    shown.host_hidden = Some(true);
    let mut other = float_fact("win-other", "out-b", 900, 100);
    other.above = Some(true);
    accepted(
        engine,
        &report_full(
            4,
            4,
            vec![screen("out-a", 0), screen("out-b", 800)],
            vec![plain_full(), shown, other],
            vec![],
            "win-shown",
            Some(4),
            Some(crate::world_report::WorldCommand::SelectTrailing {
                output: Some(OutputId("out-a".to_owned())),
            }),
        ),
    );
    let trailing_ws = engine.world.workspace.mapping["out-a"]
        .iter()
        .find(|id| *id != &shown_ws)
        .expect("SelectTrailing created a second workspace on out-a")
        .clone();
    // Sticky and host-hidden floats admitted on the trailing
    // workspace while it is shown (seq5), sticky proven (seq6).
    for (seq, sticky_above) in [(5u64, false), (6u64, true)] {
        let mut sticky = float_fact("win-sticky", "out-a", 100, 100);
        sticky.sticky = Some(true);
        sticky.above = Some(sticky_above);
        let mut shown = float_fact("win-shown", "out-a", 200, 100);
        shown.above = Some(true);
        shown.host_hidden = Some(true);
        let mut hidden = float_fact("win-hidden", "out-a", 300, 100);
        hidden.host_hidden = Some(true);
        let mut other = float_fact("win-other", "out-b", 900, 100);
        other.above = Some(true);
        let mut report = above_scene_report(
            seq,
            vec![plain_full(), sticky, shown, hidden, other],
            "win-sticky",
        );
        if sticky_above {
            let sticky_rev = scene_binding(engine, "win-sticky").target.revision;
            report.state_attempts = vec![StateAttempt {
                window: WindowId("win-sticky".to_owned()),
                property: StateProperty::Above,
                target: true,
                revision: sticky_rev,
                disposition: FrameSetter::Accepted,
                pre: Some(false),
                post: Some(true),
                attempt_ms: 7,
            }];
        }
        accepted(engine, &report);
    }
    assert_eq!(
        engine
            .world
            .staged
            .homing
            .get(&WindowId("win-sticky".to_owned()))
            .map(|home| (home.output.0.clone(), home.workspace.0.clone())),
        Some(("out-a".to_owned(), trailing_ws.clone())),
        "sticky float admitted on the trailing workspace"
    );
    // Real select back to the shown workspace (seq7).
    accepted(
        engine,
        &report_full(
            7,
            7,
            vec![screen("out-a", 0), screen("out-b", 800)],
            vec![
                plain_full(),
                {
                    let mut sticky = float_fact("win-sticky", "out-a", 100, 100);
                    sticky.sticky = Some(true);
                    sticky.above = Some(true);
                    sticky
                },
                {
                    let mut shown = float_fact("win-shown", "out-a", 200, 100);
                    shown.above = Some(true);
                    shown.host_hidden = Some(true);
                    shown
                },
                {
                    let mut hidden = float_fact("win-hidden", "out-a", 300, 100);
                    hidden.host_hidden = Some(true);
                    hidden
                },
                {
                    let mut other = float_fact("win-other", "out-b", 900, 100);
                    other.above = Some(true);
                    other
                },
            ],
            vec![],
            "win-shown",
            Some(7),
            Some(crate::world_report::WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: WorkspaceId(shown_ws),
            }),
        ),
    );
    for window in ["win-shown", "win-sticky", "win-other"] {
        let binding = scene_binding(engine, window);
        assert_eq!(binding.disposition, AttemptOutcome::Applied, "{window}");
        assert!(binding.spent, "{window}");
        assert!(binding.target.value, "{window}");
    }
}

fn above_scene_facts(
    full: WindowFact,
    sticky_above: bool,
    shown_above: bool,
    other_above: bool,
) -> Vec<WindowFact> {
    let mut sticky = float_fact("win-sticky", "out-a", 100, 100);
    sticky.sticky = Some(true);
    sticky.above = Some(sticky_above);
    let mut shown = float_fact("win-shown", "out-a", 200, 100);
    shown.above = Some(shown_above);
    let mut hidden = float_fact("win-hidden", "out-a", 300, 100);
    hidden.host_hidden = Some(true);
    let mut other = float_fact("win-other", "out-b", 900, 100);
    other.above = Some(other_above);
    vec![full, sticky, shown, hidden, other]
}

fn above_scene_report(
    seq: u64,
    facts: Vec<WindowFact>,
    focused: &str,
) -> crate::world_report::WorldReportV4 {
    report_full(
        seq,
        seq,
        vec![screen("out-a", 0), screen("out-b", 800)],
        facts,
        vec![],
        focused,
        None,
        None,
    )
}

fn scene_prove_above(
    engine: &mut WorldEngine,
    seq: u64,
    window: &str,
    rev: u64,
    facts: Vec<WindowFact>,
) {
    let mut report = above_scene_report(seq, facts, window);
    report.state_attempts = vec![StateAttempt {
        window: WindowId(window.to_owned()),
        property: StateProperty::Above,
        target: true,
        revision: rev,
        disposition: FrameSetter::Accepted,
        pre: Some(false),
        post: Some(true),
        attempt_ms: 7,
    }];
    accepted(engine, &report);
}

fn scene_binding(engine: &WorldEngine, window: &str) -> crate::world_state::RetainedStateBinding {
    engine
        .world
        .settlement
        .retained_states
        .get(&(WindowId(window.to_owned()), StateProperty::Above))
        .expect("binding retained")
        .clone()
}

#[test]
fn focused_fullscreen_suspends_sticky_on_other_workspace_same_output() {
    let mut engine = engine_above();
    real_above_scene(&mut engine, &fact("win-full", "out-a", 400));
    assert!(
        !engine
            .world
            .settlement
            .retained_states
            .contains_key(&(WindowId("win-hidden".to_owned()), StateProperty::Above)),
        "host-hidden workspace float never acquires"
    );
    let other_rev = scene_binding(&engine, "win-other").target.revision;
    let shown_rev = scene_binding(&engine, "win-shown").target.revision;
    let sticky_rev = scene_binding(&engine, "win-sticky").target.revision;
    // Focused fullscreen on the shown workspace of out-a (seq8).
    let mut full = fact("win-full", "out-a", 400);
    full.fullscreen = Some(true);
    let suspended = accepted(
        &mut engine,
        &above_scene_report(
            8,
            above_scene_facts(full.clone(), true, true, true),
            "win-full",
        ),
    );
    for (window, acquire_rev) in [("win-sticky", sticky_rev), ("win-shown", shown_rev)] {
        let row = above_row(&suspended, window)
            .unwrap_or_else(|| panic!("suspension false for {window}"));
        assert!(!row.value, "{window} must suspend under focused fullscreen");
        assert_eq!(row.authority, ScopeAuthority::Controlled, "{window}");
        assert_eq!(row.command_seq, None, "{window}");
        assert!(
            scene_binding(&engine, window).target.revision > acquire_rev,
            "{window} suspension is a fresh transition"
        );
    }
    let sticky_suspension_rev = scene_binding(&engine, "win-sticky").target.revision;
    // Other display unaffected; hidden workspace mints nothing.
    assert_eq!(
        scene_binding(&engine, "win-other").target.revision,
        other_rev
    );
    assert!(
        above_row(&suspended, "win-other")
            .is_none_or(|row| row.value || row.authority != ScopeAuthority::Controlled)
    );
    assert!(
        above_row(&suspended, "win-hidden")
            .is_none_or(|row| row.value || row.authority != ScopeAuthority::Controlled),
        "hidden-workspace float must not mint a suspension Controlled row"
    );
    assert!(
        !engine
            .world
            .settlement
            .retained_states
            .contains_key(&(WindowId("win-hidden".to_owned()), StateProperty::Above))
    );
    // Prove the sticky suspension false (seq9).
    let mut proven = above_scene_report(
        9,
        above_scene_facts(full.clone(), false, false, true),
        "win-full",
    );
    proven.state_attempts = vec![StateAttempt {
        window: WindowId("win-sticky".to_owned()),
        property: StateProperty::Above,
        target: false,
        revision: sticky_suspension_rev,
        disposition: FrameSetter::Accepted,
        pre: Some(true),
        post: Some(false),
        attempt_ms: 7,
    }];
    accepted(&mut engine, &proven);
    let binding = scene_binding(&engine, "win-sticky");
    assert_eq!(binding.disposition, AttemptOutcome::Applied);
    assert!(!binding.target.value);
    // Loss of focus: fullscreen still true but unfocused must reacquire (seq10).
    let unfocused = accepted(
        &mut engine,
        &above_scene_report(
            10,
            above_scene_facts(full.clone(), false, false, true),
            "win-sticky",
        ),
    );
    let row = above_row(&unfocused, "win-sticky").expect("unfocused reacquire true");
    assert!(row.value);
    assert_eq!(row.authority, ScopeAuthority::Controlled);
    let reacquire_rev = scene_binding(&engine, "win-sticky").target.revision;
    assert!(reacquire_rev > sticky_suspension_rev);
    let sticky_rev_now = reacquire_rev;
    scene_prove_above(
        &mut engine,
        11,
        "win-sticky",
        sticky_rev_now,
        above_scene_facts(full.clone(), true, false, true),
    );
    // Refocusing the fullscreen game suspends again (seq12).
    let resuspended = accepted(
        &mut engine,
        &above_scene_report(
            12,
            above_scene_facts(full.clone(), true, false, true),
            "win-full",
        ),
    );
    let row = above_row(&resuspended, "win-sticky").expect("resuspension false");
    assert!(!row.value);
    assert_eq!(row.authority, ScopeAuthority::Controlled);
    let resuspension_rev = scene_binding(&engine, "win-sticky").target.revision;
    assert!(resuspension_rev > reacquire_rev);
    let mut proven = above_scene_report(
        13,
        above_scene_facts(full.clone(), false, false, true),
        "win-full",
    );
    proven.state_attempts = vec![StateAttempt {
        window: WindowId("win-sticky".to_owned()),
        property: StateProperty::Above,
        target: false,
        revision: resuspension_rev,
        disposition: FrameSetter::Accepted,
        pre: Some(true),
        post: Some(false),
        attempt_ms: 7,
    }];
    accepted(&mut engine, &proven);
    // Exit fullscreen reacquires (seq14).
    let exited = accepted(
        &mut engine,
        &above_scene_report(
            14,
            above_scene_facts(fact("win-full", "out-a", 400), false, false, true),
            "win-full",
        ),
    );
    let row = above_row(&exited, "win-sticky").expect("exit reacquire true");
    assert!(row.value);
    assert_eq!(row.authority, ScopeAuthority::Controlled);
    assert!(scene_binding(&engine, "win-sticky").target.revision > resuspension_rev);
}

#[test]
fn focused_fullscreen_without_staged_home_suspends_on_its_output() {
    // Excluded (privileged) focused fullscreen: staged facts carry
    // it, but logical homing refuses it, so there is no homed scope.
    // The scene itself is built by real reports/commands above.
    let mut engine = engine_above();
    let mut full = fact("win-full", "out-a", 400);
    full.privileged = Some(true);
    real_above_scene(&mut engine, &full);
    assert!(
        !engine
            .world
            .staged
            .homing
            .contains_key(&WindowId("win-full".to_owned())),
        "excluded fullscreen game has no staged home"
    );
    let other_rev = scene_binding(&engine, "win-other").target.revision;
    full.fullscreen = Some(true);
    // The excluded fact stays excluded (unhomed), never homed (seq8).
    let reply = accepted(
        &mut engine,
        &above_scene_report(8, above_scene_facts(full, true, true, true), "win-full"),
    );
    assert!(
        !engine
            .world
            .staged
            .homing
            .contains_key(&WindowId("win-full".to_owned())),
        "focused fullscreen game is unhomed/excluded on this report too"
    );
    assert!(
        engine
            .world
            .staged
            .derived
            .get(&WindowId("win-full".to_owned()))
            .is_some_and(|derived| derived.excluded),
        "unhomed reason on this report is exclusion, not held/detached"
    );
    for window in ["win-sticky", "win-shown"] {
        let row = above_row(&reply, window)
            .unwrap_or_else(|| panic!("suspension false for {window} without staged home"));
        assert!(!row.value, "{window}");
        assert_eq!(row.authority, ScopeAuthority::Controlled, "{window}");
    }
    assert_eq!(
        scene_binding(&engine, "win-other").target.revision,
        other_rev
    );
    assert!(
        above_row(&reply, "win-other")
            .is_none_or(|row| row.value || row.authority != ScopeAuthority::Controlled)
    );
}

#[test]
fn detached_focused_fullscreen_displayed_suspends_by_surface_output() {
    // Capability-valid detached fixture (finding 5): a
    // `detached_fullscreen_view: true`, host-owned per-output engine,
    // a fact-row `detached_surface`, and a matching native row with
    // `detached_current` - the exact producer wire shape. The one
    // unavoidable exception: accepted-run domain assembly is not a
    // test seam for a detached home (same justification as
    // `world_detached_selection_tests::seed_home_scene`), so only
    // the retained ring/view/native binding/membership for the
    // detached member and the sticky float are seeded; acquisition,
    // proof, suspension and resume all run through real reports.
    use crate::directional::OutputId;
    use crate::world_report::{
        DetachedRef, NativeObservation, NativeOccupancy, NativeWorkspaceFact,
    };
    let mut caps = caps_above();
    caps.host_owned = true;
    caps.detached_fullscreen_view = true;
    caps.native_selector_scope = crate::connection::NativeSelectorScope::PerOutput;
    let mut engine =
        WorldEngine::new_test_bound_with_initial_settings("gen-1", "adapter-1", caps, vec![])
            .expect("generation");
    let key = |workspace: &str| DomainKey {
        output: OutputId("out-a".to_owned()),
        workspace: WorkspaceId(workspace.to_owned()),
    };
    engine.world.workspace.mapping.insert(
        "out-a".to_owned(),
        vec!["ws-home".to_owned(), "ws-away".to_owned()],
    );
    engine
        .world
        .workspace
        .views
        .insert("out-a".to_owned(), "ws-home".to_owned());
    engine.world.settlement.native_map.insert(
        ("out-a".to_owned(), "n-home".to_owned()),
        "ws-home".to_owned(),
    );
    engine.world.settlement.native_map.insert(
        ("out-a".to_owned(), "n-away".to_owned()),
        "ws-away".to_owned(),
    );
    for (window, workspace, floating) in [
        ("win-full", "ws-away", false),
        ("win-sticky", "ws-away", true),
    ] {
        engine.world.workspace.members.insert(
            WindowId(window.to_owned()),
            crate::world_members::MemberState {
                home: key(workspace),
                floating,
                minimized: false,
                geometry: None,
            },
        );
    }
    let surface = DetachedRef {
        output: OutputId("out-a".to_owned()),
        surface: crate::ids::DetachedSurfaceId::parse("surf-away").expect("surface id"),
    };
    let mut full = fact("win-full", "out-a", 400);
    full.fullscreen = Some(true);
    full.native_workspace = NativeWorkspaceFact::Null;
    full.detached_surface = Some(surface.clone());
    let sticky_fact = |above: bool| {
        let mut sticky = float_fact("win-sticky", "out-a", 100, 100);
        sticky.sticky = Some(true);
        sticky.native_workspace = NativeWorkspaceFact::Value("n-away".to_owned());
        sticky.above = Some(above);
        sticky
    };
    let native_row = |displayed: bool| NativeObservation {
        output: OutputId("out-a".to_owned()),
        native_order: vec!["n-home".to_owned(), "n-away".to_owned()],
        current_native: if displayed {
            None
        } else {
            Some("n-home".to_owned())
        },
        occupancy: ["n-home", "n-away"]
            .iter()
            .map(|native| NativeOccupancy {
                native: (*native).to_owned(),
                count: None,
            })
            .collect(),
        current_known: true,
        detached_current: displayed.then(|| surface.clone()),
    };
    let report = |seq: u64, sticky_above: bool, focused: &str, displayed: bool| {
        let mut report = report_full(
            seq,
            seq,
            vec![screen("out-a", 0)],
            vec![full.clone(), sticky_fact(sticky_above)],
            vec![],
            focused,
            None,
            None,
        );
        report.native = vec![native_row(displayed)];
        report
    };
    // Acquire on the sticky float (seq1) and prove it (seq2), with
    // the detached surface displayed throughout but unfocused.
    let first = accepted(&mut engine, &report(1, false, "win-sticky", true));
    let rev = first.state_revision;
    assert!(
        above_row(&first, "win-sticky").is_some_and(|row| row.value),
        "sticky float acquires above before the surface is focused"
    );
    let mut proven = report(2, true, "win-sticky", true);
    proven.state_attempts = vec![StateAttempt {
        window: WindowId("win-sticky".to_owned()),
        property: StateProperty::Above,
        target: true,
        revision: rev,
        disposition: FrameSetter::Accepted,
        pre: Some(false),
        post: Some(true),
        attempt_ms: 7,
    }];
    accepted(&mut engine, &proven);
    assert_eq!(
        scene_binding(&engine, "win-sticky").disposition,
        AttemptOutcome::Applied
    );
    // Focused displayed detached fullscreen suspends by surface
    // output (seq3).
    let suspended = accepted(&mut engine, &report(3, true, "win-full", true));
    let row = above_row(&suspended, "win-sticky").expect("suspension false");
    assert!(
        !row.value,
        "displayed detached surface suspends by its output"
    );
    assert_eq!(row.authority, ScopeAuthority::Controlled);
    let suspension_rev = scene_binding(&engine, "win-sticky").target.revision;
    // Prove the suspension false (seq4), then stop displaying the
    // surface: the sticky float must resume above (seq5), because
    // an undisplayed detached surface covers no shown display.
    let mut proven = report(4, false, "win-full", true);
    proven.state_attempts = vec![StateAttempt {
        window: WindowId("win-sticky".to_owned()),
        property: StateProperty::Above,
        target: false,
        revision: suspension_rev,
        disposition: FrameSetter::Accepted,
        pre: Some(true),
        post: Some(false),
        attempt_ms: 7,
    }];
    accepted(&mut engine, &proven);
    let resumed = accepted(&mut engine, &report(5, false, "win-full", false));
    let row =
        above_row(&resumed, "win-sticky").expect("undisplayed detached surface must not suspend");
    assert!(row.value);
    assert_eq!(row.authority, ScopeAuthority::Controlled);
}

fn float_above(window: &str, output: &str, x: i32, above: bool) -> WindowFact {
    let mut fact = float_fact(window, output, x, 100);
    fact.above = Some(above);
    fact
}

fn full_fact(output: &str, x: i32, fullscreen: bool) -> WindowFact {
    let mut fact = fact("win-full", output, x);
    fact.fullscreen = Some(fullscreen);
    fact
}

fn two_screen_report(
    seq: u64,
    facts: Vec<WindowFact>,
    focused: &str,
) -> crate::world_report::WorldReportV4 {
    report_full(
        seq,
        seq,
        vec![screen("out-a", 0), screen("out-b", 800)],
        facts,
        vec![],
        focused,
        None,
        None,
    )
}

fn stamp_above(
    report: &mut crate::world_report::WorldReportV4,
    window: &str,
    rev: u64,
    target: bool,
) {
    report.state_attempts = vec![StateAttempt {
        window: WindowId(window.to_owned()),
        property: StateProperty::Above,
        target,
        revision: rev,
        disposition: FrameSetter::Accepted,
        pre: Some(!target),
        post: Some(target),
        attempt_ms: 7,
    }];
}

/// Real two-output bootstrap: both floats acquire above on seq1 and
/// are proven on seq2/seq3; `full_template` is the fullscreen
/// window's plain fact on its home output. Returns the shown
/// workspaces and the acquisition revision. Used by the unplug /
/// crossing / unknown-output / held / move tests below so every
/// scene is established by real reports, never seeded state.
fn two_output_proven(
    engine: &mut WorldEngine,
    full_template: &WindowFact,
) -> (String, String, u64) {
    let first = accepted(
        engine,
        &two_screen_report(
            1,
            vec![
                full_template.clone(),
                float_above("win-a", "out-a", 100, false),
                float_above("win-b", "out-b", 900, false),
            ],
            "win-a",
        ),
    );
    let rev = first.state_revision;
    for (seq, window) in [(2u64, "win-a"), (3u64, "win-b")] {
        let mut report = two_screen_report(
            seq,
            vec![
                full_template.clone(),
                float_above("win-a", "out-a", 100, true),
                float_above("win-b", "out-b", 900, window == "win-b"),
            ],
            window,
        );
        stamp_above(&mut report, window, rev, true);
        accepted(engine, &report);
    }
    for window in ["win-a", "win-b"] {
        let binding = scene_binding(engine, window);
        assert_eq!(binding.disposition, AttemptOutcome::Applied, "{window}");
        assert!(binding.target.value, "{window}");
    }
    (
        engine.world.workspace.views["out-a"].clone(),
        engine.world.workspace.views["out-b"].clone(),
        rev,
    )
}

#[test]
fn unplug_displacing_float_onto_fullscreen_display_suspends_same_report() {
    let mut engine = engine_above();
    two_output_proven(&mut engine, &fact("win-full", "out-a", 300));
    // Focused fullscreen on out-a suspends win-a; prove it (seq4/5).
    let suspended = accepted(
        &mut engine,
        &two_screen_report(
            4,
            vec![
                full_fact("out-a", 300, true),
                float_above("win-a", "out-a", 100, true),
                float_above("win-b", "out-b", 900, true),
            ],
            "win-full",
        ),
    );
    assert!(above_row(&suspended, "win-a").is_some_and(|row| !row.value));
    let a_suspension_rev = scene_binding(&engine, "win-a").target.revision;
    let mut proven = two_screen_report(
        5,
        vec![
            full_fact("out-a", 300, true),
            float_above("win-a", "out-a", 100, false),
            float_above("win-b", "out-b", 900, true),
        ],
        "win-full",
    );
    stamp_above(&mut proven, "win-a", a_suspension_rev, false);
    accepted(&mut engine, &proven);
    let b_rev = scene_binding(&engine, "win-b").target.revision;
    // Real unplug of out-b (seq6): win-b is displaced onto out-a,
    // still physically visible and above=true, under the focused
    // fullscreen game. It must suspend on this same report.
    let reply = accepted(
        &mut engine,
        &report_full(
            6,
            6,
            vec![screen("out-a", 0)],
            vec![
                full_fact("out-a", 300, true),
                float_above("win-a", "out-a", 100, false),
                float_above("win-b", "out-a", 200, true),
            ],
            vec![],
            "win-full",
            None,
            None,
        ),
    );
    assert_eq!(
        engine
            .world
            .staged
            .homing
            .get(&WindowId("win-b".to_owned()))
            .map(|home| home.output.0.as_str()),
        Some("out-a"),
        "unplug displaced win-b onto out-a"
    );
    let row = above_row(&reply, "win-b").expect("same-report suspension false");
    assert!(!row.value, "displaced float must not stay above the game");
    assert_eq!(row.authority, ScopeAuthority::Controlled);
    assert_eq!(row.command_seq, None);
    assert!(scene_binding(&engine, "win-b").target.revision > b_rev);
}

#[test]
fn unplug_displacing_fullscreen_onto_float_display_suspends_same_report() {
    let mut engine = engine_above();
    two_output_proven(&mut engine, &fact("win-full", "out-b", 900));
    // Focused fullscreen on out-b suspends win-b; prove it (seq4/5).
    let suspended = accepted(
        &mut engine,
        &two_screen_report(
            4,
            vec![
                full_fact("out-b", 900, true),
                float_above("win-a", "out-a", 100, true),
                float_above("win-b", "out-b", 900, true),
            ],
            "win-full",
        ),
    );
    assert!(above_row(&suspended, "win-b").is_some_and(|row| !row.value));
    let b_suspension_rev = scene_binding(&engine, "win-b").target.revision;
    let mut proven = two_screen_report(
        5,
        vec![
            full_fact("out-b", 900, true),
            float_above("win-a", "out-a", 100, true),
            float_above("win-b", "out-b", 900, false),
        ],
        "win-full",
    );
    stamp_above(&mut proven, "win-b", b_suspension_rev, false);
    accepted(&mut engine, &proven);
    let a_rev = scene_binding(&engine, "win-a").target.revision;
    // Real unplug of out-b (seq6): the fullscreen game is displaced
    // onto out-a, still focused fullscreen, over win-a's shown
    // workspace. win-a must suspend on this same report even
    // though the game's logical home is the displaced workspace.
    let reply = accepted(
        &mut engine,
        &report_full(
            6,
            6,
            vec![screen("out-a", 0)],
            vec![
                full_fact("out-a", 300, true),
                float_above("win-a", "out-a", 100, true),
                float_above("win-b", "out-a", 200, false),
            ],
            vec![],
            "win-full",
            None,
            None,
        ),
    );
    let row = above_row(&reply, "win-a").expect("same-report suspension false");
    assert!(
        !row.value,
        "float on the displaced game's display must suspend"
    );
    assert_eq!(row.authority, ScopeAuthority::Controlled);
    assert!(scene_binding(&engine, "win-a").target.revision > a_rev);
}

#[test]
fn logical_crossing_float_physically_on_fullscreen_display_suspends() {
    // Host-owned fixture: a logical-crossing receipt is a native
    // membership fact, which only host-owned rows may carry
    // (`native-without-capability` refuses it otherwise). Every
    // report below is a real producer-shaped report: native
    // occupancy rows plus per-window native workspace receipts.
    use crate::directional::OutputId;
    use crate::world_report::{NativeObservation, NativeOccupancy, NativeWorkspaceFact};
    let mut caps = caps_above();
    caps.host_owned = true;
    caps.native_selector_scope = crate::connection::NativeSelectorScope::PerOutput;
    let mut engine =
        WorldEngine::new_test_bound_with_initial_settings("gen-1", "adapter-1", caps, vec![])
            .expect("generation");
    let native_rows = || {
        let row = |output: &str, ids: [&str; 2]| NativeObservation {
            output: OutputId(output.to_owned()),
            native_order: ids.iter().map(|id| (*id).to_owned()).collect(),
            current_native: Some(ids[0].to_owned()),
            occupancy: ids
                .iter()
                .map(|id| NativeOccupancy {
                    native: (*id).to_owned(),
                    count: None,
                })
                .collect(),
            current_known: true,
            detached_current: None,
        };
        vec![
            row("out-a", ["na-1", "na-2"]),
            row("out-b", ["nb-1", "nb-2"]),
        ]
    };
    let win = |window: &str, output: &str, x: i32, native: &str, above: bool| {
        let mut fact = float_fact(window, output, x, 100);
        fact.native_workspace = NativeWorkspaceFact::Value(native.to_owned());
        fact.above = Some(above);
        fact
    };
    let game = |fullscreen: bool| {
        let mut fact = fact("win-full", "out-a", 300);
        fact.native_workspace = NativeWorkspaceFact::Value("na-1".to_owned());
        fact.fullscreen = Some(fullscreen);
        fact
    };
    let report =
        |seq: u64, facts: Vec<WindowFact>, focused: &str, native: Vec<NativeObservation>| {
            let mut report = two_screen_report(seq, facts, focused);
            report.native = native;
            report
        };
    // Bootstrap + prove both floats (seq1-3).
    let first = accepted(
        &mut engine,
        &report(
            1,
            vec![
                game(false),
                win("win-a", "out-a", 100, "na-1", false),
                win("win-b", "out-b", 900, "nb-1", false),
            ],
            "win-a",
            native_rows(),
        ),
    );
    let rev = first.state_revision;
    let ws_b = engine.world.workspace.views["out-b"].clone();
    for (seq, window) in [(2u64, "win-a"), (3u64, "win-b")] {
        let mut report = report(
            seq,
            vec![
                game(false),
                win("win-a", "out-a", 100, "na-1", true),
                win("win-b", "out-b", 900, "nb-1", window == "win-b"),
            ],
            window,
            native_rows(),
        );
        stamp_above(&mut report, window, rev, true);
        accepted(&mut engine, &report);
    }
    // Focused fullscreen on out-a suspends win-a (seq4).
    let suspended = accepted(
        &mut engine,
        &report(
            4,
            vec![
                game(true),
                win("win-a", "out-a", 100, "na-1", true),
                win("win-b", "out-b", 900, "nb-1", true),
            ],
            "win-full",
            native_rows(),
        ),
    );
    assert!(
        above_row(&suspended, "win-a").is_some_and(|row| !row.value),
        "win-a suspends under the focused fullscreen game"
    );
    // Logical crossing (seq5): win-b's frame is physically on
    // out-a, visible, while its membership receipt names its
    // out-b desktop, so its logical home stays on out-b.
    let reply = accepted(
        &mut engine,
        &report(
            5,
            vec![
                game(true),
                win("win-a", "out-a", 100, "na-1", true),
                win("win-b", "out-a", 200, "nb-1", true),
            ],
            "win-full",
            native_rows(),
        ),
    );
    // The desire row carries the logical home (out-b, ws_b) while
    // the frame physically sits on out-a; staged homing is empty
    // for a crossing, so the row is the observable home here.
    let crossed_row = reply
        .windows
        .iter()
        .find(|row| row.lifetime.0 == "win-b")
        .expect("crossing desire row");
    assert_eq!(
        (
            crossed_row.output.0.as_str(),
            crossed_row.workspace.as_str()
        ),
        ("out-b", ws_b.as_str()),
        "crossing float keeps its logical home on out-b"
    );
    let row = above_row(&reply, "win-b").expect("crossing suspension false");
    assert!(!row.value, "physically crossed float must not stay above");
    assert_eq!(row.authority, ScopeAuthority::Controlled);
}

#[test]
fn homed_fullscreen_unknown_fact_output_blocks_its_display_only() {
    let mut engine = engine_above();
    two_output_proven(&mut engine, &fact("win-full", "out-a", 300));
    // Suspend and prove win-a (seq4/5).
    accepted(
        &mut engine,
        &two_screen_report(
            4,
            vec![
                full_fact("out-a", 300, true),
                float_above("win-a", "out-a", 100, true),
                float_above("win-b", "out-b", 900, true),
            ],
            "win-full",
        ),
    );
    let suspension_rev = scene_binding(&engine, "win-a").target.revision;
    let mut proven = two_screen_report(
        5,
        vec![
            full_fact("out-a", 300, true),
            float_above("win-a", "out-a", 100, false),
            float_above("win-b", "out-b", 900, true),
        ],
        "win-full",
    );
    stamp_above(&mut proven, "win-a", suspension_rev, false);
    accepted(&mut engine, &proven);
    // Homed fullscreen with unread fact output (seq6): the homing
    // output resolves the suspension display, so win-a stays
    // suspended while a new float on the other display acquires.
    let mut unknown = full_fact("out-a", 300, true);
    unknown.output = None;
    let reply = accepted(
        &mut engine,
        &two_screen_report(
            6,
            vec![
                unknown,
                float_above("win-a", "out-a", 100, false),
                float_above("win-b", "out-b", 900, true),
                float_above("win-c", "out-b", 1000, false),
            ],
            "win-full",
        ),
    );
    assert!(
        above_row(&reply, "win-a")
            .is_none_or(|row| row.value || row.authority != ScopeAuthority::Controlled),
        "win-a must not reacquire while its fullscreen display is unresolved-but-homed"
    );
    assert!(!scene_binding(&engine, "win-a").target.value);
    let c_row = above_row(&reply, "win-c").expect("other-display float acquires");
    assert!(c_row.value);
    assert_eq!(c_row.authority, ScopeAuthority::Controlled);
}

#[test]
fn unhomed_fullscreen_unknown_output_blocks_acquire_without_false_writes() {
    let mut engine = engine_above();
    let mut template = fact("win-full", "out-a", 300);
    template.privileged = Some(true);
    two_output_proven(&mut engine, &template);
    let a_rev = scene_binding(&engine, "win-a").target.revision;
    let b_rev = scene_binding(&engine, "win-b").target.revision;
    // Unhomed (excluded) focused fullscreen with unknown output
    // (seq4): fail closed for acquisition everywhere, but issue no
    // targeted false writes on any display.
    let mut unknown = full_fact("out-a", 300, true);
    unknown.privileged = Some(true);
    unknown.output = None;
    let reply = accepted(
        &mut engine,
        &two_screen_report(
            4,
            vec![
                unknown.clone(),
                float_above("win-a", "out-a", 100, true),
                float_above("win-b", "out-b", 900, true),
                float_above("win-c", "out-a", 200, false),
            ],
            "win-full",
        ),
    );
    assert!(
        !engine
            .world
            .staged
            .homing
            .contains_key(&WindowId("win-full".to_owned())),
        "excluded fullscreen game stays unhomed"
    );
    assert_eq!(
        scene_binding(&engine, "win-a").target.revision,
        a_rev,
        "no false write minted for win-a on an unknown display"
    );
    assert!(scene_binding(&engine, "win-a").target.value);
    assert_eq!(scene_binding(&engine, "win-b").target.revision, b_rev);
    assert!(
        above_row(&reply, "win-c")
            .is_none_or(|row| row.value || row.authority != ScopeAuthority::Controlled),
        "unresolved fullscreen output blocks new acquisition fail-closed"
    );
    assert!(
        !engine
            .world
            .settlement
            .retained_states
            .contains_key(&(WindowId("win-c".to_owned()), StateProperty::Above)),
        "win-c acquired no binding while the fullscreen output is unknown"
    );
    // Once the output resolves (seq5), win-a suspends normally.
    let mut resolved = unknown;
    resolved.output = Some(crate::directional::OutputId("out-a".to_owned()));
    let reply = accepted(
        &mut engine,
        &two_screen_report(
            5,
            vec![
                resolved,
                float_above("win-a", "out-a", 100, true),
                float_above("win-b", "out-b", 900, true),
                float_above("win-c", "out-a", 200, false),
            ],
            "win-full",
        ),
    );
    let row = above_row(&reply, "win-a").expect("suspension false once resolved");
    assert!(!row.value);
    assert_eq!(row.authority, ScopeAuthority::Controlled);
}

#[test]
fn held_focused_fullscreen_report_does_not_reacquire_then_close_restores() {
    let mut engine = engine_above();
    two_output_proven(&mut engine, &fact("win-full", "out-a", 300));
    accepted(
        &mut engine,
        &two_screen_report(
            4,
            vec![
                full_fact("out-a", 300, true),
                float_above("win-a", "out-a", 100, true),
                float_above("win-b", "out-b", 900, true),
            ],
            "win-full",
        ),
    );
    let suspension_rev = scene_binding(&engine, "win-a").target.revision;
    let mut proven = two_screen_report(
        5,
        vec![
            full_fact("out-a", 300, true),
            float_above("win-a", "out-a", 100, false),
            float_above("win-b", "out-b", 900, true),
        ],
        "win-full",
    );
    stamp_above(&mut proven, "win-a", suspension_rev, false);
    accepted(&mut engine, &proven);
    // One held report (seq6): the focused fullscreen window rides
    // a held row with no fact. win-a must not flap back to above.
    let mut held_report = two_screen_report(
        6,
        vec![
            float_above("win-a", "out-a", 100, false),
            float_above("win-b", "out-b", 900, true),
        ],
        "win-full",
    );
    held_report.held_windows = vec![crate::world_report::HeldWindowRow {
        window: WindowId("win-full".to_owned()),
        ordinal: 0,
        output: Some(crate::directional::OutputId("out-a".to_owned())),
        has_native_workspace: false,
        diagnostic: None,
        kind: crate::world_report::RowDiagnosticKind::InvalidFact,
    }];
    let reply = accepted(&mut engine, &held_report);
    assert!(
        above_row(&reply, "win-a")
            .is_none_or(|row| row.value || row.authority != ScopeAuthority::Controlled),
        "held focused fullscreen must not flap win-a back above for one report"
    );
    assert!(!scene_binding(&engine, "win-a").target.value);
    // Close of the game (seq7) restores above on the same report.
    let mut closed_report = two_screen_report(
        7,
        vec![
            float_above("win-a", "out-a", 100, false),
            float_above("win-b", "out-b", 900, true),
        ],
        "win-a",
    );
    closed_report.closed.push(WindowId("win-full".to_owned()));
    let reply = accepted(&mut engine, &closed_report);
    let row = above_row(&reply, "win-a").expect("close restores above");
    assert!(row.value);
    assert_eq!(row.authority, ScopeAuthority::Controlled);
}

#[test]
fn fullscreen_display_move_restores_origin_and_suspends_destination() {
    let mut engine = engine_above();
    two_output_proven(&mut engine, &fact("win-full", "out-a", 300));
    accepted(
        &mut engine,
        &two_screen_report(
            4,
            vec![
                full_fact("out-a", 300, true),
                float_above("win-a", "out-a", 100, true),
                float_above("win-b", "out-b", 900, true),
            ],
            "win-full",
        ),
    );
    let suspension_rev = scene_binding(&engine, "win-a").target.revision;
    let mut proven = two_screen_report(
        5,
        vec![
            full_fact("out-a", 300, true),
            float_above("win-a", "out-a", 100, false),
            float_above("win-b", "out-b", 900, true),
        ],
        "win-full",
    );
    stamp_above(&mut proven, "win-a", suspension_rev, false);
    accepted(&mut engine, &proven);
    // The game moves display (seq6): origin float reacquires and
    // destination float suspends on the same report.
    let reply = accepted(
        &mut engine,
        &two_screen_report(
            6,
            vec![
                full_fact("out-b", 900, true),
                float_above("win-a", "out-a", 100, false),
                float_above("win-b", "out-b", 900, true),
            ],
            "win-full",
        ),
    );
    let a_row = above_row(&reply, "win-a").expect("origin reacquires true");
    assert!(a_row.value);
    assert_eq!(a_row.authority, ScopeAuthority::Controlled);
    let b_row = above_row(&reply, "win-b").expect("destination suspends false");
    assert!(!b_row.value);
    assert_eq!(b_row.authority, ScopeAuthority::Controlled);
}

#[test]
fn unattempted_suspension_false_retained_withheld_then_receipt_resumes() {
    // A suspension false minted but not yet receipted must be
    // retained (its correlation may still settle) once the cause
    // ends, with Controlled withheld; the adapter may already have
    // executed it. Only an actual later receipt resumes above.
    let mut engine = engine_above();
    two_output_proven(&mut engine, &fact("win-full", "out-a", 300));
    accepted(
        &mut engine,
        &two_screen_report(
            4,
            vec![
                full_fact("out-a", 300, true),
                float_above("win-a", "out-a", 100, true),
                float_above("win-b", "out-b", 900, true),
            ],
            "win-full",
        ),
    );
    let suspension_rev = scene_binding(&engine, "win-a").target.revision;
    let binding = scene_binding(&engine, "win-a");
    assert!(!binding.target.value && !binding.spent);
    assert_eq!(binding.disposition, AttemptOutcome::Unattempted);
    // Fullscreen ends before the false ever executes (seq5); the
    // fact still reads above=true.
    let reply = accepted(
        &mut engine,
        &two_screen_report(
            5,
            vec![
                full_fact("out-a", 300, false),
                float_above("win-a", "out-a", 100, true),
                float_above("win-b", "out-b", 900, true),
            ],
            "win-a",
        ),
    );
    assert!(
        above_row(&reply, "win-a")
            .is_none_or(|row| row.value || row.authority != ScopeAuthority::Controlled),
        "possibly-executed false must not publish Controlled once over"
    );
    let retained = scene_binding(&engine, "win-a");
    assert!(!retained.target.value, "false correlation retained");
    assert!(!retained.spent, "no receipt synthesized");
    assert_eq!(retained.disposition, AttemptOutcome::Unattempted);
    assert_eq!(retained.target.revision, suspension_rev);
    // Genuine external clear with no false receipt while the
    // false is unspent (seq6): raw above reads false externally.
    // Core must not undo it with a Controlled true reacquire and
    // must not claim execution proof; correlation stays retained.
    let reply = accepted(
        &mut engine,
        &two_screen_report(
            6,
            vec![
                full_fact("out-a", 300, false),
                float_above("win-a", "out-a", 100, false),
                float_above("win-b", "out-b", 900, true),
            ],
            "win-a",
        ),
    );
    assert!(
        above_row(&reply, "win-a")
            .is_none_or(|row| row.value || row.authority != ScopeAuthority::Controlled),
        "external clear while false unspent is not undone by Controlled true"
    );
    let retained = scene_binding(&engine, "win-a");
    assert!(!retained.target.value && !retained.spent);
    assert_eq!(retained.target.revision, suspension_rev);
    // Still no receipt (seq7): correlation is still retained and
    // Controlled still withheld; native above stays true.
    let reply = accepted(
        &mut engine,
        &two_screen_report(
            7,
            vec![
                full_fact("out-a", 300, false),
                float_above("win-a", "out-a", 100, true),
                float_above("win-b", "out-b", 900, true),
            ],
            "win-a",
        ),
    );
    assert!(
        above_row(&reply, "win-a")
            .is_none_or(|row| row.value || row.authority != ScopeAuthority::Controlled),
        "receiptless false stays withheld, not latched as external clear"
    );
    let retained = scene_binding(&engine, "win-a");
    assert!(!retained.target.value && !retained.spent);
    assert_eq!(retained.disposition, AttemptOutcome::Unattempted);
    assert_eq!(retained.target.revision, suspension_rev);
    // The adapter had executed the false: its actual receipt
    // arrives with fact false (seq8) and resumes above same report.
    let mut receipt = two_screen_report(
        8,
        vec![
            full_fact("out-a", 300, false),
            float_above("win-a", "out-a", 100, false),
            float_above("win-b", "out-b", 900, true),
        ],
        "win-a",
    );
    stamp_above(&mut receipt, "win-a", suspension_rev, false);
    let reply = accepted(&mut engine, &receipt);
    let row = above_row(&reply, "win-a").expect("receipt resumes above");
    assert!(row.value, "actual false receipt reacquires above");
    assert_eq!(row.authority, ScopeAuthority::Controlled);
    let resumed = scene_binding(&engine, "win-a");
    assert!(resumed.target.value && !resumed.above_meta().expect("above meta").latched);
    assert!(resumed.target.revision > suspension_rev);
}

#[test]
fn unattempted_suspension_false_stays_controlled_when_next_foreground_unreadable() {
    let mut engine = engine_above();
    two_output_proven(&mut engine, &fact("win-full", "out-a", 300));
    accepted(
        &mut engine,
        &two_screen_report(
            4,
            vec![
                full_fact("out-a", 300, true),
                float_above("win-a", "out-a", 100, true),
                float_above("win-b", "out-b", 900, true),
            ],
            "win-full",
        ),
    );
    let suspension_rev = scene_binding(&engine, "win-a").target.revision;
    let binding = scene_binding(&engine, "win-a");
    assert!(!binding.target.value && !binding.spent);
    assert_eq!(binding.disposition, AttemptOutcome::Unattempted);
    // Next report: empty focused_global with unreadable foreground
    // (report_full default for "" focus). Suspension is not proven
    // over, so the retained false remains Controlled (and no true
    // is permitted anywhere).
    let reply = accepted(
        &mut engine,
        &two_screen_report(
            5,
            vec![
                full_fact("out-a", 300, false),
                float_above("win-a", "out-a", 100, true),
                float_above("win-b", "out-b", 900, true),
            ],
            "",
        ),
    );
    let row = above_row(&reply, "win-a").expect("false remains published");
    assert!(!row.value);
    assert_eq!(
        row.authority,
        ScopeAuthority::Controlled,
        "unreadable foreground cannot prove suspension over"
    );
    let retained = scene_binding(&engine, "win-a");
    assert!(!retained.target.value && !retained.spent);
    assert_eq!(retained.target.revision, suspension_rev);
    // Contrast: empty focus with a KNOWN foreground proves suspension
    // over, so the same retained false is withheld from Controlled.
    let mut known_empty = two_screen_report(
        6,
        vec![
            full_fact("out-a", 300, false),
            float_above("win-a", "out-a", 100, true),
            float_above("win-b", "out-b", 900, true),
        ],
        "",
    );
    known_empty.foreground_known = true;
    let reply = accepted(&mut engine, &known_empty);
    assert!(
        above_row(&reply, "win-a")
            .is_none_or(|row| row.value || row.authority != ScopeAuthority::Controlled),
        "known empty foreground proves suspension over: false withheld"
    );
    let retained = scene_binding(&engine, "win-a");
    assert!(!retained.target.value && !retained.spent);
    assert_eq!(retained.target.revision, suspension_rev);
}

#[test]
fn user_clear_under_unspent_suspension_false_not_undone_on_fullscreen_return() {
    // Finding 1, fullscreen-return route: owned true is suspended
    // (unspent false at rev N); the host never runs rev N because
    // fullscreen ends first; the user then deliberately clears
    // above. When fullscreen returns, core must not republish the
    // stale false Controlled, so no receipt can settle it Applied
    // and undo the user's clear on the next exit.
    let mut engine = engine_above();
    two_output_proven(&mut engine, &fact("win-full", "out-a", 300));
    accepted(
        &mut engine,
        &two_screen_report(
            4,
            vec![
                full_fact("out-a", 300, true),
                float_above("win-a", "out-a", 100, true),
                float_above("win-b", "out-b", 900, true),
            ],
            "win-full",
        ),
    );
    let suspension_rev = scene_binding(&engine, "win-a").target.revision;
    let binding = scene_binding(&engine, "win-a");
    assert!(!binding.target.value && !binding.spent);
    // Fullscreen ends before the adapter executes rev N (seq5):
    // fact still reads above=true, Controlled withheld.
    accepted(
        &mut engine,
        &two_screen_report(
            5,
            vec![
                full_fact("out-a", 300, false),
                float_above("win-a", "out-a", 100, true),
                float_above("win-b", "out-b", 900, true),
            ],
            "win-a",
        ),
    );
    // Deliberate user above-clear while the false is unspent (seq6).
    accepted(
        &mut engine,
        &two_screen_report(
            6,
            vec![
                full_fact("out-a", 300, false),
                float_above("win-a", "out-a", 100, false),
                float_above("win-b", "out-b", 900, true),
            ],
            "win-a",
        ),
    );
    // Fullscreen returns on win-a's display (seq7): the retained
    // false already reads false natively, so nothing may publish
    // Controlled Above=false for win-a.
    let reply = accepted(
        &mut engine,
        &two_screen_report(
            7,
            vec![
                full_fact("out-a", 300, true),
                float_above("win-a", "out-a", 100, false),
                float_above("win-b", "out-b", 900, true),
            ],
            "win-full",
        ),
    );
    assert!(
        above_row(&reply, "win-a")
            .is_none_or(|row| row.value || row.authority != ScopeAuthority::Controlled),
        "already-false stale suspension must not publish Controlled false"
    );
    let retained = scene_binding(&engine, "win-a");
    assert!(!retained.target.value && !retained.spent);
    assert_eq!(retained.target.revision, suspension_rev);
    // Fullscreen exits (seq8): the host was never given a Controlled
    // false to execute, so no receipt settles the stale binding and
    // no true may be minted: the user's clear stands.
    let reply = accepted(
        &mut engine,
        &two_screen_report(
            8,
            vec![
                full_fact("out-a", 300, false),
                float_above("win-a", "out-a", 100, false),
                float_above("win-b", "out-b", 900, true),
            ],
            "win-a",
        ),
    );
    assert!(
        above_row(&reply, "win-a").is_none_or(|row| !row.value),
        "deliberate user clear must not be undone on fullscreen exit"
    );
    let retained = scene_binding(&engine, "win-a");
    assert!(!retained.target.value, "no true reacquire binding minted");
}

#[test]
fn user_clear_under_unspent_suspension_false_not_undone_on_tile_then_refloat() {
    // Finding 1, tile-then-refloat route: same stale unspent false
    // and deliberate user clear, but the window tiles and refloats
    // instead of fullscreen returning. Neither step may publish a
    // Controlled false that settles Applied and resurrects above.
    let mut engine = engine_above();
    two_output_proven(&mut engine, &fact("win-full", "out-a", 300));
    accepted(
        &mut engine,
        &two_screen_report(
            4,
            vec![
                full_fact("out-a", 300, true),
                float_above("win-a", "out-a", 100, true),
                float_above("win-b", "out-b", 900, true),
            ],
            "win-full",
        ),
    );
    let suspension_rev = scene_binding(&engine, "win-a").target.revision;
    // Fullscreen ends before rev N executes (seq5).
    accepted(
        &mut engine,
        &two_screen_report(
            5,
            vec![
                full_fact("out-a", 300, false),
                float_above("win-a", "out-a", 100, true),
                float_above("win-b", "out-b", 900, true),
            ],
            "win-a",
        ),
    );
    // Deliberate user above-clear (seq6).
    accepted(
        &mut engine,
        &two_screen_report(
            6,
            vec![
                full_fact("out-a", 300, false),
                float_above("win-a", "out-a", 100, false),
                float_above("win-b", "out-b", 900, true),
            ],
            "win-a",
        ),
    );
    // User tiles win-a (seq7): fact already reads above=false, so
    // no Controlled Above=false may publish for it.
    let mut tiled = fact("win-a", "out-a", 0);
    tiled.above = Some(false);
    let reply = accepted(
        &mut engine,
        &two_screen_report(
            7,
            vec![
                full_fact("out-a", 300, false),
                tiled,
                float_above("win-b", "out-b", 900, true),
            ],
            "win-a",
        ),
    );
    assert!(
        above_row(&reply, "win-a")
            .is_none_or(|row| row.value || row.authority != ScopeAuthority::Controlled),
        "already-false tile step must not publish Controlled false"
    );
    // Refloat (seq8): no Controlled false was published at the tile
    // step, so no receipt settles the stale binding Applied and no
    // subsequent true may appear.
    let reply = accepted(
        &mut engine,
        &two_screen_report(
            8,
            vec![
                full_fact("out-a", 300, false),
                float_above("win-a", "out-a", 100, false),
                float_above("win-b", "out-b", 900, true),
            ],
            "win-a",
        ),
    );
    assert!(
        above_row(&reply, "win-a").is_none_or(|row| !row.value),
        "deliberate user clear must not be undone on refloat"
    );
    let retained = scene_binding(&engine, "win-a");
    assert!(!retained.target.value, "no true reacquire binding minted");
    assert_eq!(retained.target.revision, suspension_rev);
}

#[test]
fn focused_fact_fullscreen_none_blocks_acquire() {
    // Finding 2: a focused staged fact whose fullscreen fact is
    // unreadable (None) is Unknown fail-closed, exactly like an
    // unreadable foreground; only Some(false) proves no fullscreen
    // and permits acquisition. The new float sits on out-b, whose
    // scope stays readable, so only the suspension verdict can
    // gate its acquire.
    let mut engine = engine_above();
    two_output_proven(&mut engine, &fact("win-full", "out-a", 300));
    // The focused game's fullscreen fact is unreadable (seq4): a
    // brand-new float on the other display must not acquire above.
    let mut unreadable = full_fact("out-a", 300, true);
    unreadable.fullscreen = None;
    let reply = accepted(
        &mut engine,
        &two_screen_report(
            4,
            vec![
                unreadable,
                float_above("win-a", "out-a", 100, true),
                float_above("win-b", "out-b", 900, true),
                float_above("win-c", "out-b", 1000, false),
            ],
            "win-full",
        ),
    );
    assert!(
        above_row(&reply, "win-c").is_none_or(|row| !row.value),
        "fullscreen None on the focused fact must not acquire above"
    );
    assert!(
        !engine
            .world
            .settlement
            .retained_states
            .contains_key(&(WindowId("win-c".to_owned()), StateProperty::Above)),
        "no true binding minted under Unknown"
    );
    // Some(false) proves no fullscreen game is focused (seq5): the
    // same float acquires above normally, Controlled true.
    let reply = accepted(
        &mut engine,
        &two_screen_report(
            5,
            vec![
                full_fact("out-a", 300, false),
                float_above("win-a", "out-a", 100, true),
                float_above("win-b", "out-b", 900, true),
                float_above("win-c", "out-b", 1000, false),
            ],
            "win-c",
        ),
    );
    let row = above_row(&reply, "win-c").expect("proven non-fullscreen acquires");
    assert!(row.value, "Some(false) permits the acquire true");
    assert_eq!(row.authority, ScopeAuthority::Controlled);
}

#[test]
fn proven_true_under_unknown_foreground_is_not_released_or_latched() {
    let mut engine = engine_above();
    two_output_proven(&mut engine, &fact("win-full", "out-a", 300));
    let rev_a = scene_binding(&engine, "win-a").target.revision;
    assert!(scene_binding(&engine, "win-a").target.value);
    // Unreadable empty foreground (seq4): owned true is preserved -
    // no false mint, no relinquish/latch, no Controlled write.
    let reply = accepted(
        &mut engine,
        &two_screen_report(
            4,
            vec![
                full_fact("out-a", 300, false),
                float_above("win-a", "out-a", 100, true),
                float_above("win-b", "out-b", 900, true),
            ],
            "",
        ),
    );
    let binding = scene_binding(&engine, "win-a");
    assert!(binding.target.value, "owned true retained under Unknown");
    assert_eq!(binding.target.revision, rev_a, "no false mint");
    assert_eq!(binding.disposition, AttemptOutcome::Applied);
    assert!(!binding.above_meta().expect("above meta").latched);
    assert!(
        above_row(&reply, "win-a").is_none_or(|row| row.authority != ScopeAuthority::Controlled),
        "no Controlled native write under Unknown"
    );
}

#[test]
fn new_float_under_unknown_autoacquires_on_first_known_report() {
    let mut engine = engine_above();
    // Unreadable empty foreground (seq1): new float acquires nothing.
    let reply = accepted(
        &mut engine,
        &report_full(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![float_fact("win-a", "out-a", 100, 100)],
            vec![],
            "",
            None,
            None,
        ),
    );
    assert!(
        !engine
            .world
            .settlement
            .retained_states
            .contains_key(&(WindowId("win-a".to_owned()), StateProperty::Above)),
        "no acquire under Unknown foreground"
    );
    assert!(
        above_row(&reply, "win-a")
            .is_none_or(|row| !row.value || row.authority != ScopeAuthority::Controlled),
        "no Controlled true under Unknown"
    );
    // First known non-fullscreen report (seq2): auto-acquires.
    let mut fact_a = float_fact("win-a", "out-a", 100, 100);
    fact_a.fullscreen = Some(false);
    let reply = accepted(
        &mut engine,
        &report_full(
            2,
            2,
            vec![screen("out-a", 0)],
            vec![fact_a],
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    let row = above_row(&reply, "win-a").expect("acquires once known");
    assert!(row.value);
    assert_eq!(row.authority, ScopeAuthority::Controlled);
    let binding = scene_binding(&engine, "win-a");
    assert!(binding.target.value && !binding.spent);
}

#[test]
fn unknown_known_foreground_alternations_do_not_flap_proven_true() {
    let mut engine = engine_above();
    two_output_proven(&mut engine, &fact("win-full", "out-a", 300));
    let rev_a = scene_binding(&engine, "win-a").target.revision;
    // Alternate unreadable-empty and known-nonfullscreen reports
    // (seq4..=7): the proven true binding must never flap - no
    // suspension false mint, no reacquire, no relinquish.
    for (seq, focused) in [(4u64, ""), (5, "win-a"), (6, ""), (7, "win-a")] {
        let reply = accepted(
            &mut engine,
            &two_screen_report(
                seq,
                vec![
                    full_fact("out-a", 300, false),
                    float_above("win-a", "out-a", 100, true),
                    float_above("win-b", "out-b", 900, true),
                ],
                focused,
            ),
        );
        let binding = scene_binding(&engine, "win-a");
        assert!(binding.target.value, "seq{seq}: true retained");
        assert_eq!(binding.target.revision, rev_a, "seq{seq}: no mint");
        assert_eq!(binding.disposition, AttemptOutcome::Applied);
        assert!(!binding.above_meta().expect("above meta").latched);
        assert!(
            above_row(&reply, "win-a")
                .is_none_or(|row| row.authority != ScopeAuthority::Controlled),
            "seq{seq}: no Controlled write while alternating"
        );
    }
}

/// Bootstrap both floats, put win-b's workspace into floating mode
/// with a real command (the admission-reveal shape - a normal
/// float send completes immediately with no retained flight),
/// prove both acquisitions, and issue a real cross-output Send of
/// win-b out-b -> out-a. Consumes seq1..=5 with `game` (plain,
/// non-fullscreen) as the future fullscreen window's fact;
/// returns both shown workspaces and the transfer operation id.
fn floating_b_in_flight(engine: &mut WorldEngine, game: &WindowFact) -> (String, String, String) {
    use crate::directional::{OutputId, WorkspaceId};
    use crate::world_report::{TransferKind, WorldCommand};
    let first = accepted(
        engine,
        &two_screen_report(
            1,
            vec![
                game.clone(),
                float_above("win-a", "out-a", 100, false),
                float_above("win-b", "out-b", 900, false),
            ],
            "win-a",
        ),
    );
    let rev = first.state_revision;
    let ws_a = engine.world.workspace.views["out-a"].clone();
    let ws_b = engine.world.workspace.views["out-b"].clone();
    accepted(
        engine,
        &report_full(
            2,
            2,
            vec![screen("out-a", 0), screen("out-b", 800)],
            vec![
                game.clone(),
                float_above("win-a", "out-a", 100, false),
                float_above("win-b", "out-b", 900, false),
            ],
            vec![],
            "win-a",
            Some(2),
            Some(WorldCommand::SetWorkspaceTiling {
                output: OutputId("out-b".to_owned()),
                workspace: WorkspaceId(ws_b.clone()),
                tiled: false,
            }),
        ),
    );
    for (seq, window) in [(3u64, "win-a"), (4u64, "win-b")] {
        let mut report = two_screen_report(
            seq,
            vec![
                game.clone(),
                float_above("win-a", "out-a", 100, true),
                float_above("win-b", "out-b", 900, window == "win-b"),
            ],
            window,
        );
        stamp_above(&mut report, window, rev, true);
        accepted(engine, &report);
    }
    for window in ["win-a", "win-b"] {
        let binding = scene_binding(engine, window);
        assert_eq!(binding.disposition, AttemptOutcome::Applied, "{window}");
        assert!(binding.target.value, "{window}");
    }
    let sent = accepted(
        engine,
        &report_full(
            5,
            5,
            vec![screen("out-a", 0), screen("out-b", 800)],
            vec![
                game.clone(),
                float_above("win-a", "out-a", 100, true),
                float_above("win-b", "out-b", 900, true),
            ],
            vec![],
            "win-b",
            Some(5),
            Some(WorldCommand::Send {
                window: crate::directional::WindowSubject::Window(WindowId("win-b".to_owned())),
                target_output: OutputId("out-a".to_owned()),
                target_workspace: WorkspaceId(ws_a.clone()),
                follow: false,
            }),
        ),
    );
    let op = sent
        .transfers
        .iter()
        .find(|row| row.kind == TransferKind::Window(WindowId("win-b".to_owned())))
        .expect("cross-output send issues a Window transfer")
        .operation_id
        .clone();
    (ws_a, ws_b, op)
}

#[test]
fn window_move_landing_on_fullscreen_display_releases_same_report() {
    use crate::directional::{OutputId, WorkspaceId};
    use crate::world_report::TransferKind;
    let mut engine = engine_above();
    let (ws_a, ws_b, op) = floating_b_in_flight(&mut engine, &full_fact("out-a", 300, false));
    // In flight (seq6): win-b still observed on out-b while the
    // game takes focused fullscreen on out-a. No above=true may
    // be republished Controlled for win-b; win-a suspends.
    let inflight = accepted(
        &mut engine,
        &two_screen_report(
            6,
            vec![
                full_fact("out-a", 300, true),
                float_above("win-a", "out-a", 100, true),
                float_above("win-b", "out-b", 900, true),
            ],
            "win-full",
        ),
    );
    assert!(
        engine.world.settlement.retained.iter().any(|transfer| {
            transfer.target.kind == TransferKind::Window(WindowId("win-b".to_owned()))
        }),
        "Window move is still in flight at seq6"
    );
    assert!(
        above_row(&inflight, "win-b")
            .is_none_or(|row| !row.value || row.authority != ScopeAuthority::Controlled),
        "no above=true republished Controlled while the move is in flight"
    );
    assert!(
        above_row(&inflight, "win-a").is_some_and(|row| !row.value),
        "win-a suspends under the focused game during the flight"
    );
    // Landing (seq7): member attempt proves arrival on out-a in
    // the same report the game holds focused fullscreen. Owned
    // above must release on this report, with no extra round trip.
    let mut landing = two_screen_report(
        7,
        vec![
            full_fact("out-a", 300, true),
            float_above("win-a", "out-a", 100, true),
            float_above("win-b", "out-a", 200, true),
        ],
        "win-full",
    );
    landing
        .member_attempts
        .push(crate::world_report::MemberAttempt {
            operation_id: op,
            window: WindowId("win-b".to_owned()),
            target_output: OutputId("out-a".to_owned()),
            target_workspace: ws_a.clone(),
            disposition: FrameSetter::Accepted.into(),
            pre: Some(crate::world_report::WorkspaceRef::Logical {
                output: OutputId("out-b".to_owned()),
                workspace: WorkspaceId(ws_b),
            }),
            post: Some(crate::world_report::WorkspaceRef::Logical {
                output: OutputId("out-a".to_owned()),
                workspace: WorkspaceId(ws_a),
            }),
            attempt_ms: 7,
        });
    let reply = accepted(&mut engine, &landing);
    assert!(
        !engine.world.settlement.retained.iter().any(|transfer| {
            transfer.target.kind == TransferKind::Window(WindowId("win-b".to_owned()))
        }),
        "Window move settled by landing on seq7"
    );
    let row = above_row(&reply, "win-b").expect("same-report release false on landing");
    assert!(!row.value, "landed float must release above under the game");
    assert_eq!(row.authority, ScopeAuthority::Controlled);
    assert_eq!(row.command_seq, None);
}

#[test]
fn unknown_fullscreen_output_preserves_unattempted_suspension() {
    // Note 1 guard: an unknown fullscreen output does not prove
    // the suspension cause ended, so an unattempted suspension
    // false is preserved (no restore, no re-mint) until the end
    // is proven by exit.
    let mut engine = engine_above();
    let mut template = fact("win-full", "out-a", 300);
    template.privileged = Some(true);
    two_output_proven(&mut engine, &template);
    let mut game = full_fact("out-a", 300, true);
    game.privileged = Some(true);
    accepted(
        &mut engine,
        &two_screen_report(
            4,
            vec![
                game.clone(),
                float_above("win-a", "out-a", 100, true),
                float_above("win-b", "out-b", 900, true),
            ],
            "win-full",
        ),
    );
    let suspension_rev = scene_binding(&engine, "win-a").target.revision;
    assert!(!scene_binding(&engine, "win-a").target.value);
    // Unknown-output report (seq5): same suspension binding, no
    // restore to true, no fresh revision.
    let mut unknown = game.clone();
    unknown.output = None;
    accepted(
        &mut engine,
        &two_screen_report(
            5,
            vec![
                unknown,
                float_above("win-a", "out-a", 100, true),
                float_above("win-b", "out-b", 900, true),
            ],
            "win-full",
        ),
    );
    let preserved = scene_binding(&engine, "win-a");
    assert!(
        !preserved.target.value,
        "suspension preserved under unknown"
    );
    assert!(!preserved.spent);
    assert_eq!(preserved.target.revision, suspension_rev);
    // Proven exit (seq6): correlation is retained, never restored
    // to a synthesized Applied true; Controlled is withheld.
    let mut exited = game;
    exited.fullscreen = Some(false);
    let reply = accepted(
        &mut engine,
        &two_screen_report(
            6,
            vec![
                exited,
                float_above("win-a", "out-a", 100, true),
                float_above("win-b", "out-b", 900, true),
            ],
            "win-a",
        ),
    );
    assert!(
        above_row(&reply, "win-a")
            .is_none_or(|row| row.value || row.authority != ScopeAuthority::Controlled),
        "proven-over unattempted false must not publish Controlled"
    );
    let retained = scene_binding(&engine, "win-a");
    assert!(!retained.target.value && !retained.spent);
    assert_eq!(retained.disposition, AttemptOutcome::Unattempted);
    assert_eq!(retained.target.revision, suspension_rev);
}

#[test]
fn own_focused_window_raw_nonfullscreen_does_not_block_acquire() {
    // Focused own-process window: no staged fact, raw row proves
    // fullscreen Some(false), so no suspension applies anywhere.
    let mut engine = engine_above();
    let mut own = float_fact("win-own", "out-a", 500, 100);
    own.process_id = Some("test-own-pid".to_owned());
    own.fullscreen = Some(false);
    let reply = accepted(
        &mut engine,
        &report_full(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![own, float_fact("win-a", "out-a", 100, 100)],
            vec![],
            "win-own",
            None,
            None,
        ),
    );
    let row = above_row(&reply, "win-a").expect("acquire under own focus");
    assert!(row.value);
    assert_eq!(row.authority, ScopeAuthority::Controlled);
}

#[test]
fn factless_focused_raw_fullscreen_unknown_or_missing_still_blocks() {
    for raw in [Some(true), None] {
        let mut engine = engine_above();
        let mut own = float_fact("win-own", "out-a", 500, 100);
        own.process_id = Some("test-own-pid".to_owned());
        own.fullscreen = raw;
        let reply = accepted(
            &mut engine,
            &report_full(
                1,
                1,
                vec![screen("out-a", 0)],
                vec![own, float_fact("win-a", "out-a", 100, 100)],
                vec![],
                "win-own",
                None,
                None,
            ),
        );
        assert!(
            above_row(&reply, "win-a")
                .is_none_or(|row| !row.value || row.authority != ScopeAuthority::Controlled),
            "raw fullscreen {raw:?} must still block acquire fail-closed"
        );
    }
    // Missing raw row entirely: still Unknown.
    let mut engine = engine_above();
    let reply = accepted(
        &mut engine,
        &report_full(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![float_fact("win-a", "out-a", 100, 100)],
            vec![],
            "win-own",
            None,
            None,
        ),
    );
    assert!(
        above_row(&reply, "win-a")
            .is_none_or(|row| !row.value || row.authority != ScopeAuthority::Controlled),
        "missing focused raw row must still block fail-closed"
    );
}

#[test]
fn window_move_refused_on_fullscreen_display_releases_same_report() {
    use crate::directional::{OutputId, WorkspaceId};
    use crate::world_report::{MemberDisposition, TransferKind};
    let mut engine = engine_above();
    let (ws_a, ws_b, op) = floating_b_in_flight(&mut engine, &full_fact("out-b", 900, false));
    // In flight (seq6): the game holds focused fullscreen on
    // win-b's source display (out-b) while win-b is physically
    // still there; the suspension false passes the Window fence.
    let inflight = accepted(
        &mut engine,
        &two_screen_report(
            6,
            vec![
                full_fact("out-b", 900, true),
                float_above("win-a", "out-a", 100, true),
                float_above("win-b", "out-b", 900, true),
            ],
            "win-full",
        ),
    );
    assert!(
        engine.world.settlement.retained.iter().any(|transfer| {
            transfer.target.kind == TransferKind::Window(WindowId("win-b".to_owned()))
        }),
        "Window move is still in flight at seq6"
    );
    assert!(
        above_row(&inflight, "win-b")
            .is_some_and(|row| { !row.value && row.authority == ScopeAuthority::Controlled }),
        "fullscreen-suspension false publishes during the live Window flight"
    );
    let b_rev = scene_binding(&engine, "win-b").target.revision;
    // Refusal (seq7): a called-but-refused member attempt with
    // unchanged readable pre/post on the source settles the move
    // as refused this report; the seq6 suspension false stands.
    let mut refused = two_screen_report(
        7,
        vec![
            full_fact("out-b", 900, true),
            float_above("win-a", "out-a", 100, true),
            float_above("win-b", "out-b", 900, true),
        ],
        "win-full",
    );
    refused
        .member_attempts
        .push(crate::world_report::MemberAttempt {
            operation_id: op,
            window: WindowId("win-b".to_owned()),
            target_output: OutputId("out-a".to_owned()),
            target_workspace: ws_a.clone(),
            disposition: MemberDisposition::Called(FrameSetter::Refused),
            pre: Some(crate::world_report::WorkspaceRef::Logical {
                output: OutputId("out-b".to_owned()),
                workspace: WorkspaceId(ws_b.clone()),
            }),
            post: Some(crate::world_report::WorkspaceRef::Logical {
                output: OutputId("out-b".to_owned()),
                workspace: WorkspaceId(ws_b),
            }),
            attempt_ms: 7,
        });
    let reply = accepted(&mut engine, &refused);
    assert!(
        !engine.world.settlement.retained.iter().any(|transfer| {
            transfer.target.kind == TransferKind::Window(WindowId("win-b".to_owned()))
        }),
        "Window move settled by refusal on seq7"
    );
    let row = above_row(&reply, "win-b").expect("same-report release false");
    assert!(!row.value, "refused float on the game display must release");
    assert_eq!(row.authority, ScopeAuthority::Controlled);
    assert!(!scene_binding(&engine, "win-b").target.value);
    assert_eq!(
        scene_binding(&engine, "win-b").target.revision,
        b_rev,
        "suspension minted during the live flight at seq6, not reminted"
    );
}

#[test]
fn held_window_move_on_fullscreen_display_suspends_and_stays_suspended() {
    use crate::directional::{OutputId, WorkspaceId};
    use crate::world_report::{MemberDisposition, TransferKind};
    let mut engine = engine_above();
    let (ws_a, ws_b, op) = floating_b_in_flight(&mut engine, &full_fact("out-b", 900, false));
    // Live flight (seq6): game focused fullscreen on win-b's
    // physical display out-b; suspension false mints through fence.
    let live = accepted(
        &mut engine,
        &two_screen_report(
            6,
            vec![
                full_fact("out-b", 900, true),
                float_above("win-a", "out-a", 100, true),
                float_above("win-b", "out-b", 900, true),
            ],
            "win-full",
        ),
    );
    let row = above_row(&live, "win-b").expect("live suspension false");
    assert!(!row.value);
    assert_eq!(row.authority, ScopeAuthority::Controlled);
    let suspension_rev = scene_binding(&engine, "win-b").target.revision;
    assert!(!scene_binding(&engine, "win-b").target.value);
    // Ambiguous Threw with post back on source (seq7) latches the
    // transfer held indefinitely; suspension must remain in force.
    let mut threw = two_screen_report(
        7,
        vec![
            full_fact("out-b", 900, true),
            float_above("win-a", "out-a", 100, true),
            float_above("win-b", "out-b", 900, true),
        ],
        "win-full",
    );
    threw
        .member_attempts
        .push(crate::world_report::MemberAttempt {
            operation_id: op,
            window: WindowId("win-b".to_owned()),
            target_output: OutputId("out-a".to_owned()),
            target_workspace: ws_a.clone(),
            disposition: MemberDisposition::Called(FrameSetter::Threw),
            pre: Some(crate::world_report::WorkspaceRef::Logical {
                output: OutputId("out-b".to_owned()),
                workspace: WorkspaceId(ws_b.clone()),
            }),
            post: Some(crate::world_report::WorkspaceRef::Logical {
                output: OutputId("out-b".to_owned()),
                workspace: WorkspaceId(ws_b),
            }),
            attempt_ms: 7,
        });
    let _ = accepted(&mut engine, &threw);
    assert!(
        engine.world.settlement.retained.iter().any(|transfer| {
            transfer.target.kind == TransferKind::Window(WindowId("win-b".to_owned()))
                && transfer.target.held
        }),
        "ambiguous Window transfer latched held"
    );
    // Indefinitely held (seq8): still suspended false, never true
    // Controlled above the game.
    let reply = accepted(
        &mut engine,
        &two_screen_report(
            8,
            vec![
                full_fact("out-b", 900, true),
                float_above("win-a", "out-a", 100, true),
                float_above("win-b", "out-b", 900, true),
            ],
            "win-full",
        ),
    );
    assert!(!scene_binding(&engine, "win-b").target.value);
    assert_eq!(
        scene_binding(&engine, "win-b").target.revision,
        suspension_rev
    );
    let row = above_row(&reply, "win-b").expect("suspension false stays published");
    assert!(
        !row.value,
        "held move must not pin above=true over the game"
    );
    assert_eq!(
        row.authority,
        ScopeAuthority::Controlled,
        "latched-held suspension false publishes Controlled while the move is held"
    );
}

#[test]
fn reacquire_true_withheld_during_window_move_when_raw_false_and_unsuspended() {
    use crate::world_report::TransferKind;
    let mut engine = engine_above();
    // Real cross-output Send starts the Window flight (seq1..=5).
    floating_b_in_flight(&mut engine, &full_fact("out-b", 900, false));
    assert!(
        engine.world.settlement.retained.iter().any(|transfer| {
            transfer.target.kind == TransferKind::Window(WindowId("win-b".to_owned()))
        }),
        "Window move in flight after Send"
    );
    // Focused fullscreen on win-b's display (seq6) mints suspension
    // false through the fence while floating.
    accepted(
        &mut engine,
        &two_screen_report(
            6,
            vec![
                full_fact("out-b", 900, true),
                float_above("win-a", "out-a", 100, true),
                float_above("win-b", "out-b", 900, true),
            ],
            "win-full",
        ),
    );
    let suspension_rev = scene_binding(&engine, "win-b").target.revision;
    assert!(!scene_binding(&engine, "win-b").target.value);
    // Settle the suspension false with its actual receipt (seq7):
    // fact above=false, still under the focused game, move in flight.
    let mut settled = two_screen_report(
        7,
        vec![
            full_fact("out-b", 900, true),
            float_above("win-a", "out-a", 100, true),
            float_above("win-b", "out-b", 900, false),
        ],
        "win-full",
    );
    stamp_above(&mut settled, "win-b", suspension_rev, false);
    accepted(&mut engine, &settled);
    let settled_binding = scene_binding(&engine, "win-b");
    assert!(!settled_binding.target.value);
    assert_eq!(settled_binding.disposition, AttemptOutcome::Applied);
    assert!(settled_binding.spent);
    // Suspension ends during the continuing move (seq8): win-b is a
    // non-suspended float with raw above=false/below=false, so only
    // the TransferKind::Window true fence can withhold reacquisition.
    // No fresh true binding and no Controlled true row may appear.
    let reply = accepted(
        &mut engine,
        &two_screen_report(
            8,
            vec![
                full_fact("out-b", 900, false),
                float_above("win-a", "out-a", 100, true),
                float_above("win-b", "out-b", 900, false),
            ],
            "win-b",
        ),
    );
    assert!(
        engine.world.settlement.retained.iter().any(|transfer| {
            transfer.target.kind == TransferKind::Window(WindowId("win-b".to_owned()))
        }),
        "Window move still in flight at seq8"
    );
    let binding = scene_binding(&engine, "win-b");
    assert!(
        !binding.target.value,
        "true reacquire must be fenced during the Window move"
    );
    assert_eq!(binding.target.revision, suspension_rev);
    assert!(
        above_row(&reply, "win-b").is_none_or(|row| !row.value),
        "no Controlled true reacquire may publish during the move"
    );
}

#[test]
fn tile_release_false_not_published_controlled_during_window_move_under_game() {
    use crate::directional::{OutputId, WorkspaceId};
    use crate::world_report::{TransferKind, WorldCommand};
    let mut engine = engine_above();
    // Real cross-output Send of floating win-b starts a Window flight
    // (seq1..=5, as in floating_b_in_flight): binding true Applied.
    let (_ws_a, ws_b, _op) = floating_b_in_flight(&mut engine, &full_fact("out-b", 900, false));
    assert!(
        engine.world.settlement.retained.iter().any(|transfer| {
            transfer.target.kind == TransferKind::Window(WindowId("win-b".to_owned()))
        }),
        "Window move in flight after Send"
    );
    // Focused fullscreen on win-b's physical display (seq6) mints
    // the suspension false through the fence while still floating.
    let live = accepted(
        &mut engine,
        &two_screen_report(
            6,
            vec![
                full_fact("out-b", 900, true),
                float_above("win-a", "out-a", 100, true),
                float_above("win-b", "out-b", 900, true),
            ],
            "win-full",
        ),
    );
    let row = above_row(&live, "win-b").expect("suspension false minted");
    assert!(!row.value);
    assert_eq!(row.authority, ScopeAuthority::Controlled);
    let false_rev = scene_binding(&engine, "win-b").target.revision;
    assert!(!scene_binding(&engine, "win-b").target.value);
    // Win-b tiles during the same flight (seq7): exit workspace-
    // floating mode on out-b with a real command plus an ordinary
    // tiled fact; native above still true, same unspent false
    // binding, game still focused fullscreen on out-b, transfer
    // still in flight. Now non-floating, decoration must not pass
    // the Window fence as a suspension release (Hold, never
    // Controlled).
    let mut tiled_b = fact("win-b", "out-b", 900);
    tiled_b.above = Some(true);
    let reply = accepted(
        &mut engine,
        &report_full(
            7,
            7,
            vec![screen("out-a", 0), screen("out-b", 800)],
            vec![
                full_fact("out-b", 900, true),
                float_above("win-a", "out-a", 100, true),
                tiled_b,
            ],
            vec![],
            "win-full",
            Some(7),
            Some(WorldCommand::SetWorkspaceTiling {
                output: OutputId("out-b".to_owned()),
                workspace: WorkspaceId(ws_b),
                tiled: true,
            }),
        ),
    );
    assert!(
        engine.world.settlement.retained.iter().any(|transfer| {
            transfer.target.kind == TransferKind::Window(WindowId("win-b".to_owned()))
        }),
        "Window move still in flight at seq7"
    );
    let row = above_row(&reply, "win-b").expect("false row retained");
    assert!(!row.value);
    assert_ne!(
        row.authority,
        ScopeAuthority::Controlled,
        "non-floating false must not pass the Window fence as a suspension release"
    );
    assert_eq!(scene_binding(&engine, "win-b").target.revision, false_rev);
}

#[test]
fn float_physically_on_other_display_unchanged_by_fullscreen_home_display() {
    let mut engine = engine_above();
    two_output_proven(&mut engine, &fact("win-full", "out-a", 300));
    // win-a's frame sits on out-b (seq4), then the game takes
    // focused fullscreen on out-a (seq5). The observed physical
    // output is preferred over any retained/staged home: win-a
    // is unchanged on the other display (no suspension false).
    accepted(
        &mut engine,
        &two_screen_report(
            4,
            vec![
                full_fact("out-a", 300, false),
                float_above("win-a", "out-b", 1000, true),
                float_above("win-b", "out-b", 900, true),
            ],
            "win-a",
        ),
    );
    let a_rev = scene_binding(&engine, "win-a").target.revision;
    let reply = accepted(
        &mut engine,
        &two_screen_report(
            5,
            vec![
                full_fact("out-a", 300, true),
                float_above("win-a", "out-b", 1000, true),
                float_above("win-b", "out-b", 900, true),
            ],
            "win-full",
        ),
    );
    assert_eq!(
        scene_binding(&engine, "win-a").target.revision,
        a_rev,
        "physically-other-display float mints no suspension false"
    );
    assert!(
        above_row(&reply, "win-a")
            .is_none_or(|row| row.value || row.authority != ScopeAuthority::Controlled),
        "win-a unchanged while physically on out-b"
    );
    // Back on the fullscreen display (seq6) it suspends normally.
    let reply = accepted(
        &mut engine,
        &two_screen_report(
            6,
            vec![
                full_fact("out-a", 300, true),
                float_above("win-a", "out-a", 100, true),
                float_above("win-b", "out-b", 900, true),
            ],
            "win-full",
        ),
    );
    let row = above_row(&reply, "win-a").expect("suspension false back on out-a");
    assert!(!row.value);
    assert_eq!(row.authority, ScopeAuthority::Controlled);
}

#[test]
fn float_on_noncurrent_native_desktop_unchanged_despite_visible_fact() {
    // Host-owned fixture (real producer rows): win-b is homed on
    // out-a's second desktop, which is not current while the
    // fullscreen game shows on the first, yet its fact reads
    // host_hidden=false on out-a. Proven non-current membership
    // wins over the visible-looking fact: win-b is unchanged.
    use crate::directional::OutputId;
    use crate::world_report::{NativeObservation, NativeOccupancy, NativeWorkspaceFact};
    let mut caps = caps_above();
    caps.host_owned = true;
    caps.native_selector_scope = crate::connection::NativeSelectorScope::PerOutput;
    let mut engine =
        WorldEngine::new_test_bound_with_initial_settings("gen-1", "adapter-1", caps, vec![])
            .expect("generation");
    let native_rows = |current_a: &str| {
        let row = |output: &str, ids: [&str; 2], current: &str| NativeObservation {
            output: OutputId(output.to_owned()),
            native_order: ids.iter().map(|id| (*id).to_owned()).collect(),
            current_native: Some(current.to_owned()),
            occupancy: ids
                .iter()
                .map(|id| NativeOccupancy {
                    native: (*id).to_owned(),
                    count: None,
                })
                .collect(),
            current_known: true,
            detached_current: None,
        };
        vec![
            row("out-a", ["na-1", "na-2"], current_a),
            row("out-b", ["nb-1", "nb-2"], "nb-1"),
        ]
    };
    let win = |window: &str, output: &str, x: i32, native: &str, above: bool| {
        let mut fact = float_fact(window, output, x, 100);
        fact.native_workspace = NativeWorkspaceFact::Value(native.to_owned());
        fact.above = Some(above);
        fact
    };
    let game = |fullscreen: bool| {
        let mut fact = fact("win-full", "out-a", 300);
        fact.native_workspace = NativeWorkspaceFact::Value("na-1".to_owned());
        fact.fullscreen = Some(fullscreen);
        fact
    };
    let report = |seq: u64, facts: Vec<WindowFact>, focused: &str, current_a: &str| {
        let mut report = two_screen_report(seq, facts, focused);
        report.native = native_rows(current_a);
        report
    };
    // Both floats acquire while na-2 is current (seq1), proven
    // seq2/3 with win-a's fact above=true held truthful.
    let first = accepted(
        &mut engine,
        &report(
            1,
            vec![
                game(false),
                win("win-a", "out-a", 100, "na-1", false),
                win("win-b", "out-a", 200, "na-2", false),
            ],
            "win-a",
            "na-2",
        ),
    );
    let rev = first.state_revision;
    for (seq, window) in [(2u64, "win-a"), (3u64, "win-b")] {
        let mut report = report(
            seq,
            vec![
                game(false),
                win("win-a", "out-a", 100, "na-1", true),
                win("win-b", "out-a", 200, "na-2", window == "win-b"),
            ],
            window,
            "na-2",
        );
        stamp_above(&mut report, window, rev, true);
        accepted(&mut engine, &report);
    }
    for window in ["win-a", "win-b"] {
        let binding = scene_binding(&engine, window);
        assert_eq!(binding.disposition, AttemptOutcome::Applied, "{window}");
        assert!(binding.target.value, "{window}");
    }
    let b_rev = scene_binding(&engine, "win-b").target.revision;
    // Current switches to na-1 and the game takes focused
    // fullscreen there (seq4): win-a (current desktop) suspends,
    // win-b (na-2, proven non-current, host_hidden=false) is
    // unchanged - no false mint, no revision change.
    let reply = accepted(
        &mut engine,
        &report(
            4,
            vec![
                game(true),
                win("win-a", "out-a", 100, "na-1", true),
                win("win-b", "out-a", 200, "na-2", true),
            ],
            "win-full",
            "na-1",
        ),
    );
    assert!(
        above_row(&reply, "win-a").is_some_and(|row| !row.value),
        "current-desktop float suspends under the game"
    );
    assert_eq!(
        scene_binding(&engine, "win-b").target.revision,
        b_rev,
        "non-current desktop float mints no suspension false"
    );
    assert!(
        above_row(&reply, "win-b")
            .is_none_or(|row| row.value || row.authority != ScopeAuthority::Controlled),
        "win-b unchanged on its non-current desktop"
    );
}

#[test]
fn external_clear_and_below_latch_until_preowned_reset() {
    let mut engine = engine_above();
    let first = accepted(
        &mut engine,
        &report_full(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![float_fact("win-a", "out-a", 100, 100)],
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    prove_above(&mut engine, 2, "win-a", first.state_revision, false);
    let owned = engine
        .world
        .settlement
        .retained_states
        .get(&(WindowId("win-a".to_owned()), StateProperty::Above))
        .expect("proven owned")
        .clone();
    assert_eq!(owned.disposition, AttemptOutcome::Applied);
    // External clear while still floating: no write, no row, latched.
    let mut cleared = float_fact("win-a", "out-a", 100, 100);
    cleared.above = Some(false);
    let reply = accepted(
        &mut engine,
        &report_full(
            3,
            3,
            vec![screen("out-a", 0)],
            vec![cleared],
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    assert!(above_row(&reply, "win-a").is_none());
    let binding = engine
        .world
        .settlement
        .retained_states
        .get(&(WindowId("win-a".to_owned()), StateProperty::Above))
        .expect("latch tombstone");
    assert!(binding.above_meta().is_some_and(|meta| meta.latched));
    // Latch preserves the exact tuple/proof: no new rev, no fabricated
    // settlement evidence.
    assert_eq!(binding.target, owned.target);
    assert_eq!(binding.pending, owned.pending);
    assert_eq!(binding.spent, owned.spent);
    assert_eq!(binding.disposition, AttemptOutcome::Applied);
    // Still floating with false facts: no reacquire while latched.
    let mut again = float_fact("win-a", "out-a", 100, 100);
    again.above = Some(false);
    let reply = accepted(
        &mut engine,
        &report_full(
            4,
            4,
            vec![screen("out-a", 0)],
            vec![again],
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    assert!(above_row(&reply, "win-a").is_none());
    assert!(
        engine
            .world
            .settlement
            .retained_states
            .get(&(WindowId("win-a".to_owned()), StateProperty::Above))
            .is_some_and(|binding| binding.above_meta().is_some_and(|meta| meta.latched))
    );
    // Native preowned-above resets the latch and stays untouched.
    let mut preowned = float_fact("win-a", "out-a", 100, 100);
    preowned.above = Some(true);
    let reply = accepted(
        &mut engine,
        &report_full(
            5,
            5,
            vec![screen("out-a", 0)],
            vec![preowned],
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    assert!(above_row(&reply, "win-a").is_none());
    assert!(
        !engine
            .world
            .settlement
            .retained_states
            .contains_key(&(WindowId("win-a".to_owned()), StateProperty::Above))
    );
    // External below latches the same way.
    let first = accepted(
        &mut engine,
        &report_full(
            6,
            6,
            vec![screen("out-a", 0)],
            vec![float_fact("win-b", "out-a", 200, 100)],
            vec![],
            "win-b",
            None,
            None,
        ),
    );
    let mut shown = float_fact("win-b", "out-a", 200, 100);
    shown.above = Some(true);
    let mut report = report_full(
        7,
        7,
        vec![screen("out-a", 0)],
        vec![shown],
        vec![],
        "win-b",
        None,
        None,
    );
    report.state_attempts = vec![StateAttempt {
        window: WindowId("win-b".to_owned()),
        property: StateProperty::Above,
        target: true,
        revision: first.state_revision,
        disposition: FrameSetter::Accepted,
        pre: Some(false),
        post: Some(true),
        attempt_ms: 7,
    }];
    accepted(&mut engine, &report);
    let mut belowed = float_fact("win-b", "out-a", 200, 100);
    belowed.above = Some(true);
    belowed.below = Some(true);
    let reply = accepted(
        &mut engine,
        &report_full(
            8,
            8,
            vec![screen("out-a", 0)],
            vec![belowed],
            vec![],
            "win-b",
            None,
            None,
        ),
    );
    assert!(above_row(&reply, "win-b").is_none());
    assert!(
        engine
            .world
            .settlement
            .retained_states
            .get(&(WindowId("win-b".to_owned()), StateProperty::Above))
            .is_some_and(|binding| binding.above_meta().is_some_and(|meta| meta.latched))
    );
}

#[test]
fn external_below_latches_pending_true_without_controlled_write() {
    // B1: pending acquire then external below with no attempt: no
    // stacking write, no row, latch in place preserving the tuple.
    let mut engine = engine_above();
    accepted(
        &mut engine,
        &report_full(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![float_fact("win-a", "out-a", 100, 100)],
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    let owned = engine
        .world
        .settlement
        .retained_states
        .get(&(WindowId("win-a".to_owned()), StateProperty::Above))
        .expect("pending acquire")
        .clone();
    assert!(!owned.spent);
    assert_eq!(owned.disposition, AttemptOutcome::Unattempted);
    let mut belowed = float_fact("win-a", "out-a", 100, 100);
    belowed.above = Some(false);
    belowed.below = Some(true);
    let reply = accepted(
        &mut engine,
        &report_full(
            2,
            2,
            vec![screen("out-a", 0)],
            vec![belowed],
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    assert!(above_row(&reply, "win-a").is_none());
    let binding = engine
        .world
        .settlement
        .retained_states
        .get(&(WindowId("win-a".to_owned()), StateProperty::Above))
        .expect("latched")
        .clone();
    assert!(binding.above_meta().is_some_and(|meta| meta.latched));
    assert_eq!(binding.target, owned.target);
    assert_eq!(binding.pending, owned.pending);
    assert_eq!(binding.spent, owned.spent);
    assert_eq!(binding.disposition, owned.disposition);
    // Below clears with no preowned above: latch persists, still no row
    // and no retry.
    let reply = accepted(
        &mut engine,
        &report_full(
            3,
            3,
            vec![screen("out-a", 0)],
            vec![float_fact("win-a", "out-a", 100, 100)],
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    assert!(above_row(&reply, "win-a").is_none());
    assert!(
        engine
            .world
            .settlement
            .retained_states
            .get(&(WindowId("win-a".to_owned()), StateProperty::Above))
            .is_some_and(|binding| binding.above_meta().is_some_and(|meta| meta.latched))
    );
}

#[test]
fn latched_unsettled_acquire_stays_silent_after_late_attempt() {
    // Adapter-invoked but unreported acquire meets external below: the
    // binding latches while unsettled (unspent, no pending). The late
    // attempt still correlates and spends, yet no publish reauthorizes
    // the identity: no row, never Controlled again. A latch never
    // unlatches in place; only native preowned-above deletes it.
    let mut engine = engine_above();
    let first = accepted(
        &mut engine,
        &report_full(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![float_fact("win-a", "out-a", 100, 100)],
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    let rev = first.state_revision;
    let mut belowed = float_fact("win-a", "out-a", 100, 100);
    belowed.above = Some(false);
    belowed.below = Some(true);
    let reply = accepted(
        &mut engine,
        &report_full(
            2,
            2,
            vec![screen("out-a", 0)],
            vec![belowed],
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    assert!(above_row(&reply, "win-a").is_none());
    let mut shown = float_fact("win-a", "out-a", 100, 100);
    shown.above = Some(false);
    shown.below = Some(true);
    let mut report = report_full(
        3,
        3,
        vec![screen("out-a", 0)],
        vec![shown],
        vec![],
        "win-a",
        None,
        None,
    );
    report.state_attempts = vec![StateAttempt {
        window: WindowId("win-a".to_owned()),
        property: StateProperty::Above,
        target: true,
        revision: rev,
        disposition: FrameSetter::Accepted,
        pre: Some(false),
        post: Some(true),
        attempt_ms: 7,
    }];
    accepted(&mut engine, &report);
    let binding = engine
        .world
        .settlement
        .retained_states
        .get(&(WindowId("win-a".to_owned()), StateProperty::Above))
        .expect("latched binding retained")
        .clone();
    assert!(binding.spent);
    assert!(binding.above_meta().is_some_and(|meta| meta.latched));
    let reply = accepted(
        &mut engine,
        &report_full(
            4,
            4,
            vec![screen("out-a", 0)],
            vec![float_fact("win-a", "out-a", 100, 100)],
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    assert!(above_row(&reply, "win-a").is_none());
    assert!(
        engine
            .world
            .settlement
            .retained_states
            .get(&(WindowId("win-a".to_owned()), StateProperty::Above))
            .is_some_and(|binding| binding.above_meta().is_some_and(|meta| meta.latched))
    );
}

#[test]
fn external_below_latches_pending_release_without_controlled_write() {
    // B2: proven acquire, tile mints release false, then external below
    // with no attempt: no second write, no row, latch preserves tuple;
    // below clearing alone never retries.
    let mut engine = engine_above();
    let first = accepted(
        &mut engine,
        &report_full(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![float_fact("win-a", "out-a", 100, 100)],
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    prove_above(&mut engine, 2, "win-a", first.state_revision, false);
    let mut tiled = fact("win-a", "out-a", 0);
    tiled.above = Some(true);
    tiled.below = Some(false);
    accepted(
        &mut engine,
        &report_full(
            3,
            3,
            vec![screen("out-a", 0)],
            vec![tiled],
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    let owned = engine
        .world
        .settlement
        .retained_states
        .get(&(WindowId("win-a".to_owned()), StateProperty::Above))
        .expect("pending release")
        .clone();
    assert!(!owned.target.value);
    assert!(!owned.spent);
    let mut belowed = fact("win-a", "out-a", 0);
    belowed.above = Some(true);
    belowed.below = Some(true);
    let reply = accepted(
        &mut engine,
        &report_full(
            4,
            4,
            vec![screen("out-a", 0)],
            vec![belowed],
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    assert!(above_row(&reply, "win-a").is_none());
    let binding = engine
        .world
        .settlement
        .retained_states
        .get(&(WindowId("win-a".to_owned()), StateProperty::Above))
        .expect("latched")
        .clone();
    assert!(binding.above_meta().is_some_and(|meta| meta.latched));
    assert_eq!(binding.target, owned.target);
    assert_eq!(binding.pending, owned.pending);
    assert_eq!(binding.spent, owned.spent);
    assert_eq!(binding.disposition, owned.disposition);
    // Below clears with still no preowned above: latch persists, no
    // row, no retry.
    let mut cleared = fact("win-a", "out-a", 0);
    cleared.above = Some(false);
    cleared.below = Some(false);
    let reply = accepted(
        &mut engine,
        &report_full(
            5,
            5,
            vec![screen("out-a", 0)],
            vec![cleared],
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    assert!(above_row(&reply, "win-a").is_none());
    assert!(
        engine
            .world
            .settlement
            .retained_states
            .get(&(WindowId("win-a".to_owned()), StateProperty::Above))
            .is_some_and(|binding| binding.above_meta().is_some_and(|meta| meta.latched))
    );
}

#[test]
fn pending_true_with_raw_above_true_publishes_no_controlled_write() {
    // Pending acquire then native above reads true before any
    // correlated attempt: preexisting above stays untouched, raw true
    // alone never authorizes a Controlled true.
    let mut engine = engine_above();
    let first = accepted(
        &mut engine,
        &report_full(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![float_fact("win-a", "out-a", 100, 100)],
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    let rev = first.state_revision;
    let mut preowned = float_fact("win-a", "out-a", 100, 100);
    preowned.above = Some(true);
    preowned.below = Some(false);
    let reply = accepted(
        &mut engine,
        &report_full(
            2,
            2,
            vec![screen("out-a", 0)],
            vec![preowned],
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    assert!(
        above_row(&reply, "win-a").is_none_or(|row| row.authority != ScopeAuthority::Controlled)
    );
    let binding = engine
        .world
        .settlement
        .retained_states
        .get(&(WindowId("win-a".to_owned()), StateProperty::Above))
        .expect("pending binding retained");
    assert_eq!(binding.target.revision, rev);
    assert!(!binding.spent);
    assert!(!binding.above_meta().is_some_and(|meta| meta.latched));
}

#[test]
fn external_clear_with_simultaneous_tile_latches_without_false_write() {
    // Owned float takes external clear in the same report it returns
    // to tile: relinquish with no restoration write, same latch.
    let mut engine = engine_above();
    let first = accepted(
        &mut engine,
        &report_full(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![float_fact("win-a", "out-a", 100, 100)],
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    prove_above(&mut engine, 2, "win-a", first.state_revision, false);
    let owned_rev = engine
        .world
        .settlement
        .retained_states
        .get(&(WindowId("win-a".to_owned()), StateProperty::Above))
        .expect("proven owned")
        .target
        .revision;
    let mut tiled_cleared = fact("win-a", "out-a", 0);
    tiled_cleared.above = Some(false);
    let reply = accepted(
        &mut engine,
        &report_full(
            3,
            3,
            vec![screen("out-a", 0)],
            vec![tiled_cleared],
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    assert!(above_row(&reply, "win-a").is_none());
    let binding = engine
        .world
        .settlement
        .retained_states
        .get(&(WindowId("win-a".to_owned()), StateProperty::Above))
        .expect("latched");
    assert!(binding.above_meta().is_some_and(|meta| meta.latched));
    assert_eq!(binding.target.revision, owned_rev);
    assert_eq!(binding.disposition, AttemptOutcome::Applied);
}

#[test]
fn sticky_transitions_retain_owner_and_tile_releases() {
    let mut engine = engine_above();
    let first = accepted(
        &mut engine,
        &report_full(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![float_fact("win-a", "out-a", 100, 100)],
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    prove_above(&mut engine, 2, "win-a", first.state_revision, false);
    let owned_rev = engine
        .world
        .settlement
        .retained_states
        .get(&(WindowId("win-a".to_owned()), StateProperty::Above))
        .expect("owned")
        .target
        .revision;
    // Sticky-on while floating retains the same ownership.
    let mut sticky = float_fact("win-a", "out-a", 100, 100);
    sticky.sticky = Some(true);
    sticky.above = Some(true);
    let reply = accepted(
        &mut engine,
        &report_full(
            3,
            3,
            vec![screen("out-a", 0)],
            vec![sticky],
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    assert!(
        above_row(&reply, "win-a").is_none_or(|row| row.authority != ScopeAuthority::Controlled)
    );
    assert_eq!(
        engine
            .world
            .settlement
            .retained_states
            .get(&(WindowId("win-a".to_owned()), StateProperty::Above))
            .expect("retained across sticky")
            .target
            .revision,
        owned_rev
    );
    // Sticky-off back to tile releases false (native still holds true).
    let mut tiled = fact("win-a", "out-a", 0);
    tiled.above = Some(true);
    let reply = accepted(
        &mut engine,
        &report_full(
            4,
            4,
            vec![screen("out-a", 0)],
            vec![tiled],
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    let row = above_row(&reply, "win-a").expect("tile release");
    assert!(!row.value);
    assert_eq!(row.authority, ScopeAuthority::Controlled);
}

#[test]
fn capacity_floats_acquire_above_with_diagnostic_origin_ignored() {
    use crate::directional::OutputId;
    use crate::geometry::Rect;
    use crate::world_report::{FloatOrigin, ScreenReport};
    // Production capacity route: tiny 10x10 with zero outer gap
    // exhausts plain tile facts into capacity floats (no transient
    // mark, no command). `float_origin` rides diagnostic-only and
    // grants nothing; union eligibility keys off the assembled
    // floating row.
    let mut engine = WorldEngine::new_test_bound_with_initial_settings(
        "gen-1",
        "adapter-1",
        caps_above(),
        vec![(
            "outer".to_owned(),
            crate::connection::RawSettingValue::Number(0.0),
        )],
    )
    .expect("generation");
    let tiny = ScreenReport {
        output: OutputId("out-a".to_owned()),
        full_rect: Some(Rect {
            x: 0,
            y: 0,
            w: 10,
            h: 10,
        }),
        work_area: Some(Rect {
            x: 0,
            y: 0,
            w: 10,
            h: 10,
        }),
        complete: true,
        scale: 1.0,
        identity: crate::world_report::OutputIdentity::unknown(),
    };
    let windows: Vec<_> = (0..6)
        .map(|i| fact(&format!("win-{i}"), "out-a", 0))
        .collect();
    // Known-empty foreground: no focused window, so no suspension.
    let mut report = report_full(1, 1, vec![tiny], windows, vec![], "", None, None);
    report.foreground_known = true;
    let reply = accepted(&mut engine, &report);
    let floats: Vec<_> = reply.windows.iter().filter(|row| row.floating).collect();
    assert!(
        !floats.is_empty(),
        "tiny 10x10 exhausts into capacity floats: {:?}",
        reply.windows
    );
    for row in &floats {
        assert_eq!(
            row.float_origin,
            Some(FloatOrigin::Capacity),
            "{} carries the diagnostic origin",
            row.lifetime.0
        );
        let above = above_row(&reply, &row.lifetime.0)
            .expect("capacity float acquires above like any float");
        assert!(above.value, "{}", row.lifetime.0);
        assert_eq!(above.authority, ScopeAuthority::Controlled);
        assert_eq!(above.command_seq, None);
    }
    // Tiled survivors are not floats: no acquisition.
    for row in reply.windows.iter().filter(|row| !row.floating) {
        assert!(
            above_row(&reply, &row.lifetime.0).is_none(),
            "tile {} mints nothing",
            row.lifetime.0
        );
        assert_eq!(row.float_origin, None);
    }
}

#[test]
fn workspace_floating_scope_rows_acquire_above() {
    use crate::directional::OutputId;
    use crate::world_report::WorldCommand;
    // Workspace-floating route: toggling the workspace to floating
    // releases the session, so rows publish `floating: true` with
    // empty `float_origin` and untouched authorities. Union
    // eligibility keys off the assembled floating row (or the
    // floating scope home), never `float_origin`.
    let mut engine = engine_above();
    let first = accepted(
        &mut engine,
        &report_full(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![fact("win-a", "out-a", 0)],
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    let ws = first
        .workspaces
        .iter()
        .find(|row| row.output.0 == "out-a")
        .map(|row| row.id.clone())
        .expect("workspace");
    let reply = accepted(
        &mut engine,
        &report_full(
            2,
            2,
            vec![screen("out-a", 0)],
            vec![fact("win-a", "out-a", 0)],
            vec![],
            "win-a",
            Some(11),
            Some(WorldCommand::SetWorkspaceTiling {
                output: OutputId("out-a".to_owned()),
                workspace: crate::directional::WorkspaceId(ws.clone()),
                tiled: false,
            }),
        ),
    );
    let row = reply
        .windows
        .iter()
        .find(|row| row.lifetime.0 == "win-a")
        .expect("floating-scope row");
    assert!(
        row.floating,
        "floating scopes publish float-marked rows with no write authority"
    );
    assert_eq!(row.float_origin, None, "empty diagnostic origin");
    assert!(
        engine
            .world
            .floating_scopes
            .iter()
            .any(|key| key.workspace.0 == ws)
    );
    let above = above_row(&reply, "win-a").expect("workspace-floating acquires above");
    assert!(above.value);
    assert_eq!(above.authority, ScopeAuthority::Controlled);
    assert_eq!(above.command_seq, None);
    // A newcomer observed only on the floating scope acquires on its
    // first report: staged homing on a readable floating scope is the
    // evidence (no session exists to know it first).
    let reply = accepted(
        &mut engine,
        &report_full(
            3,
            3,
            vec![screen("out-a", 0)],
            vec![fact("win-a", "out-a", 0), fact("win-new", "out-a", 0)],
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    let newcomer = above_row(&reply, "win-new").expect("floating-scope newcomer acquires");
    assert!(newcomer.value);
    assert_eq!(newcomer.authority, ScopeAuthority::Controlled);
    assert_eq!(newcomer.command_seq, None);
    let newcomer_row = reply
        .windows
        .iter()
        .find(|row| row.lifetime.0 == "win-new")
        .expect("floating-scope newcomer row");
    assert!(
        newcomer_row.floating,
        "floating-scope newcomer publishes float-marked"
    );
    assert_eq!(newcomer_row.float_origin, None, "empty diagnostic origin");
    assert_eq!(
        newcomer_row.frame_authority,
        ScopeAuthority::Untouched,
        "newcomer frame untouched"
    );
    assert_eq!(
        newcomer_row.membership_authority,
        ScopeAuthority::Untouched,
        "newcomer membership untouched"
    );
}

#[test]
fn workspace_floating_minimized_row_stays_hold_without_above() {
    use crate::directional::OutputId;
    use crate::world_report::{HoldReason, WorldCommand};
    // Second floating-scope arm: minimized occupants publish
    // `floating: true` with empty `float_origin`, minimized frame
    // hold, untouched membership, and no allocation or above target.
    let mut engine = engine_above();
    let first = accepted(
        &mut engine,
        &report_full(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![fact("win-a", "out-a", 0)],
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    let ws = first
        .workspaces
        .iter()
        .find(|row| row.output.0 == "out-a")
        .map(|row| row.id.clone())
        .expect("workspace");
    accepted(
        &mut engine,
        &report_full(
            2,
            2,
            vec![screen("out-a", 0)],
            vec![fact("win-a", "out-a", 0)],
            vec![],
            "win-a",
            Some(11),
            Some(WorldCommand::SetWorkspaceTiling {
                output: OutputId("out-a".to_owned()),
                workspace: crate::directional::WorkspaceId(ws.clone()),
                tiled: false,
            }),
        ),
    );
    let mut minimized = fact("win-min", "out-a", 0);
    minimized.minimized = Some(true);
    let reply = accepted(
        &mut engine,
        &report_full(
            3,
            3,
            vec![screen("out-a", 0)],
            vec![fact("win-a", "out-a", 0), minimized],
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    let row = reply
        .windows
        .iter()
        .find(|row| row.lifetime.0 == "win-min")
        .expect("floating-scope minimized row");
    assert!(row.floating, "minimized occupant still float-marked");
    assert_eq!(row.float_origin, None, "empty diagnostic origin");
    assert_eq!(row.allocation, None, "no allocation on floats");
    assert_eq!(row.effective_frame, None, "no frame on floats");
    assert_eq!(
        row.frame_authority,
        ScopeAuthority::Hold(HoldReason::Minimized),
        "minimized hold unchanged"
    );
    assert_eq!(
        row.membership_authority,
        ScopeAuthority::Untouched,
        "membership stays untouched"
    );
    assert!(
        above_row(&reply, "win-min").is_none_or(|row| row.authority != ScopeAuthority::Controlled),
        "minimized never acquires controlled above"
    );
}

#[test]
fn near_bound_single_vacancy_mints_at_most_one_acquire() {
    use crate::world_report::{AttemptOutcome, StateProperty};
    use crate::world_state::MAX_RETAINED_STATE_BINDINGS;
    // One vacancy plus two newly eligible floats: the used-counter
    // gate mints at most one acquire and never exceeds the bound.
    // Dummy fillers carry no above_meta (manual settlement-era shape),
    // so they count toward the bound while staying inert; finish
    // prunes them, so the published mint count is the assertion.
    let mut engine = engine_above();
    accepted(
        &mut engine,
        &report_full(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![float_fact("win-a", "out-a", 100, 100)],
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    assert!(
        engine
            .world
            .settlement
            .retained_states
            .contains_key(&(WindowId("win-a".to_owned()), StateProperty::Above))
    );
    let need = MAX_RETAINED_STATE_BINDINGS - engine.world.settlement.retained_states.len() - 1;
    for i in 0..need {
        engine.world.settlement.retained_states.insert(
            (WindowId(format!("win-fill-{i:05}")), StateProperty::Above),
            crate::world_state::RetainedStateBinding {
                target: crate::world_state::RetainedStateTarget {
                    window: WindowId(format!("win-fill-{i:05}")),
                    property: StateProperty::Above,
                    value: true,
                    revision: 1,
                },
                pending: None,
                spent: false,
                disposition: AttemptOutcome::Unattempted,
                issued_obs: 0,
                meta: crate::world_state::StateBindingMeta::Unattributed,
            },
        );
    }
    assert_eq!(
        engine.world.settlement.retained_states.len(),
        MAX_RETAINED_STATE_BINDINGS - 1,
        "exactly one vacancy"
    );
    let reply = accepted(
        &mut engine,
        &report_full(
            2,
            2,
            vec![screen("out-a", 0)],
            vec![
                float_fact("win-a", "out-a", 100, 100),
                float_fact("win-b", "out-a", 200, 100),
                float_fact("win-c", "out-a", 300, 100),
            ],
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    assert!(
        engine.world.settlement.retained_states.len() <= MAX_RETAINED_STATE_BINDINGS,
        "never exceeds the bound"
    );
    let minted = ["win-b", "win-c"]
        .iter()
        .filter(|window| {
            above_row(&reply, window)
                .is_some_and(|row| row.value && row.authority == ScopeAuthority::Controlled)
        })
        .count();
    assert!(
        minted <= 1,
        "one vacancy mints at most one acquire, minted {minted}"
    );
    let bound_new = ["win-b", "win-c"]
        .iter()
        .filter(|window| {
            engine
                .world
                .settlement
                .retained_states
                .contains_key(&(WindowId(window.to_string()), StateProperty::Above))
        })
        .count();
    assert!(
        bound_new <= 1,
        "at most one new binding past the vacancy, found {bound_new}"
    );
}

#[test]
fn exact_cap_owned_release_replaces_without_growth() {
    use crate::world_report::{AttemptOutcome, StateProperty};
    use crate::world_state::MAX_RETAINED_STATE_BINDINGS;
    // Exact-cap owned release: a proven true that returns to tile
    // replaces its own key with false (no growth), so the full table
    // never blocks the owned transition.
    let mut engine = engine_above();
    let first = accepted(
        &mut engine,
        &report_full(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![float_fact("win-a", "out-a", 100, 100)],
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    prove_above(&mut engine, 2, "win-a", first.state_revision, false);
    let fill = MAX_RETAINED_STATE_BINDINGS - engine.world.settlement.retained_states.len();
    for i in 0..fill {
        engine.world.settlement.retained_states.insert(
            (WindowId(format!("win-fill-{i:05}")), StateProperty::Above),
            crate::world_state::RetainedStateBinding {
                target: crate::world_state::RetainedStateTarget {
                    window: WindowId(format!("win-fill-{i:05}")),
                    property: StateProperty::Above,
                    value: true,
                    revision: 1,
                },
                pending: None,
                spent: false,
                disposition: AttemptOutcome::Unattempted,
                issued_obs: 0,
                meta: crate::world_state::StateBindingMeta::Unattributed,
            },
        );
    }
    assert_eq!(
        engine.world.settlement.retained_states.len(),
        MAX_RETAINED_STATE_BINDINGS,
        "exact bound with the owned key present"
    );
    // Tile the window while native still holds the proven true.
    let mut tiled = fact("win-a", "out-a", 0);
    tiled.above = Some(true);
    let reply = accepted(
        &mut engine,
        &report_full(
            3,
            3,
            vec![screen("out-a", 0)],
            vec![tiled],
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    let row = above_row(&reply, "win-a").expect("owned release replaces at cap");
    assert!(!row.value);
    assert_eq!(row.authority, ScopeAuthority::Controlled);
    assert_eq!(row.command_seq, None);
    assert!(
        engine.world.settlement.retained_states.len() <= MAX_RETAINED_STATE_BINDINGS,
        "replacement never grows past the bound"
    );
    assert!(
        engine
            .world
            .settlement
            .retained_states
            .get(&(WindowId("win-a".to_owned()), StateProperty::Above))
            .is_some_and(|binding| !binding.target.value),
        "owned key now carries false"
    );
}
