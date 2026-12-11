//! Internal state-attempt settlement.

use crate::directional::{OutputId, WindowId, WorkspaceId};
use crate::session::DomainKey;
use crate::world_attempts::PropertyAttempt;
use crate::world_engine::WorldEngine;
use crate::world_report::{
    AttemptOutcome, FrameSetter, RowDiagnosticKind, RowDiagnosticLane, StateAttempt, StateProperty,
    WorldReportV4,
};
use crate::world_state::{
    BornClearMeta, ClearProvenance, NativeStickyMeta, RetainedStateBinding, RetainedStateTarget,
    StateBindingMeta,
};
use crate::world_v4_support_tests::{accepted, fact, report_full, screen};

fn caps_all() -> crate::connection::HostCapabilities {
    crate::connection::HostCapabilities {
        fullscreen: true,
        maximize: true,
        native_sticky: true,
        above: true,
        ..Default::default()
    }
}

fn caps_none() -> crate::connection::HostCapabilities {
    crate::connection::HostCapabilities::default()
}

fn engine_with(caps: crate::connection::HostCapabilities) -> WorldEngine {
    WorldEngine::new_test_bound_with_capabilities("gen-1", "adapter-1", caps).expect("generation")
}

#[allow(clippy::too_many_arguments)]
fn attempt(
    window: &str,
    property: StateProperty,
    target: bool,
    revision: u64,
    setter: FrameSetter,
    pre: Option<bool>,
    post: Option<bool>,
    ms: u64,
) -> StateAttempt {
    StateAttempt {
        window: WindowId(window.to_owned()),
        property,
        target,
        revision,
        disposition: setter,
        pre,
        post,
        attempt_ms: ms,
    }
}

fn insert(engine: &mut WorldEngine, window: &str, property: StateProperty, value: bool, rev: u64) {
    engine.world.settlement.retained_states.insert(
        (WindowId(window.to_owned()), property),
        RetainedStateBinding {
            target: RetainedStateTarget {
                window: WindowId(window.to_owned()),
                property,
                value,
                revision: rev,
            },
            pending: None,
            spent: false,
            disposition: AttemptOutcome::Unattempted,
            issued_obs: 0,
            meta: StateBindingMeta::Unattributed,
        },
    );
}

fn binding(
    engine: &WorldEngine,
    window: &str,
    property: StateProperty,
) -> Option<RetainedStateBinding> {
    engine
        .world
        .settlement
        .retained_states
        .get(&(WindowId(window.to_owned()), property))
        .cloned()
}

fn with_attempts(mut report: WorldReportV4, attempts: Vec<StateAttempt>) -> WorldReportV4 {
    report.state_attempts = attempts;
    report
}

fn canonical(raw: &StateAttempt) -> PropertyAttempt {
    PropertyAttempt::from_state_attempt(raw)
}

fn base_fact_above(
    window: &str,
    output: &str,
    above: Option<bool>,
) -> crate::world_report::WindowFact {
    let mut fact = fact(window, output, 0);
    fact.above = above;
    fact
}

fn property_fact(
    window: &str,
    output: &str,
    property: StateProperty,
    value: Option<bool>,
) -> crate::world_report::WindowFact {
    let mut row = fact(window, output, 0);
    match property {
        StateProperty::Fullscreen => row.fullscreen = value,
        StateProperty::Maximized => row.maximized = value,
        StateProperty::Sticky => row.sticky = value,
        StateProperty::Above => row.above = value,
    }
    row
}

fn test_home(output: &str, workspace: &str) -> DomainKey {
    DomainKey {
        output: OutputId(output.to_owned()),
        workspace: WorkspaceId(workspace.to_owned()),
    }
}

#[allow(clippy::too_many_arguments)]
fn insert_sticky(
    engine: &mut WorldEngine,
    window: &str,
    value: bool,
    rev: u64,
    home: DomainKey,
    spent: bool,
    disposition: AttemptOutcome,
    followup_done: bool,
) {
    let meta = NativeStickyMeta {
        command_seq: None,
        prior_saved: None,
        prior_restored_sticky: None,
        prior_restored_floats: false,
        prior_live_rule_only_sticky: false,
        prior_float: false,
        home: home.clone(),
        dest: home,
        requested: value,
        requested_save: Some(crate::intent_data::IntentData::new(Some(true), None)),
        is_toggle_float_clear: false,
        followup_done,
    };
    engine.world.settlement.retained_states.insert(
        (WindowId(window.to_owned()), StateProperty::Sticky),
        RetainedStateBinding {
            target: RetainedStateTarget {
                window: WindowId(window.to_owned()),
                property: StateProperty::Sticky,
                value,
                revision: rev,
            },
            pending: None,
            spent,
            disposition,
            issued_obs: 0,
            meta: StateBindingMeta::Sticky(meta),
        },
    );
}

fn insert_born_clear(engine: &mut WorldEngine, window: &str, rev: u64, home: DomainKey) {
    engine.world.settlement.retained_states.insert(
        (WindowId(window.to_owned()), StateProperty::Maximized),
        RetainedStateBinding {
            target: RetainedStateTarget {
                window: WindowId(window.to_owned()),
                property: StateProperty::Maximized,
                value: false,
                revision: rev,
            },
            pending: None,
            spent: false,
            disposition: AttemptOutcome::Unattempted,
            issued_obs: 0,
            meta: StateBindingMeta::Clear(ClearProvenance::Born(BornClearMeta {
                operation_id: "op-born-1".to_owned(),
                home,
                ambiguous: false,
            })),
        },
    );
}

#[test]
fn exact_match_success_confirms_sticky() {
    let mut engine = engine_with(caps_all());
    let rev = accepted(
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
    )
    .state_revision;
    insert(&mut engine, "win-a", StateProperty::Sticky, true, rev);
    let row = attempt(
        "win-a",
        StateProperty::Sticky,
        true,
        rev,
        FrameSetter::Accepted,
        Some(false),
        Some(true),
        7,
    );
    let mut sticky_fact = fact("win-a", "out-a", 0);
    sticky_fact.sticky = Some(true);
    let (outcome, settlements) = engine.handle_report(
        &with_attempts(
            report_full(
                2,
                2,
                vec![screen("out-a", 0)],
                vec![sticky_fact],
                vec![],
                "win-a",
                None,
                None,
            ),
            vec![row.clone()],
        ),
        &[],
    );
    let reply = match outcome {
        crate::world_engine::WorldOutcome::Accepted(reply) => reply,
        other => panic!("expected accepted report, got {other:?}"),
    };
    let bound = binding(&engine, "win-a", StateProperty::Sticky).expect("binding retained");
    assert!(bound.spent);
    assert_eq!(bound.pending.as_ref(), Some(&canonical(&row)));
    assert_eq!(
        bound
            .pending
            .as_ref()
            .and_then(PropertyAttempt::as_state)
            .map(|evidence| evidence.attempt_ms),
        Some(7)
    );
    assert_eq!(bound.disposition, AttemptOutcome::Applied);
    assert!(reply.diagnostics.is_empty());
    assert!(settlements.is_empty());
    assert!(reply.operation_settled.is_empty());
    // Adoption as a sticky float can acquire the independent above lane.
    // An unattributed attempt must never authorize a sticky target.
    assert!(reply.windows.iter().all(|row| {
        row.state
            .iter()
            .all(|target| target.property != StateProperty::Sticky)
    }));
    assert!(reply.windows.iter().all(|row| row.visibility.is_none()));
}

#[test]
fn all_properties_confirm_on_readable_target() {
    for property in [
        StateProperty::Fullscreen,
        StateProperty::Maximized,
        StateProperty::Sticky,
        StateProperty::Above,
    ] {
        let mut engine = engine_with(caps_all());
        let rev = accepted(
            &mut engine,
            &report_full(
                1,
                1,
                vec![screen("out-a", 0)],
                vec![property_fact("win-a", "out-a", property, Some(false))],
                vec![],
                "win-a",
                None,
                None,
            ),
        )
        .state_revision;
        insert(&mut engine, "win-a", property, true, rev);
        accepted(
            &mut engine,
            &with_attempts(
                report_full(
                    2,
                    2,
                    vec![screen("out-a", 0)],
                    vec![property_fact("win-a", "out-a", property, Some(true))],
                    vec![],
                    "win-a",
                    None,
                    None,
                ),
                vec![attempt(
                    "win-a",
                    property,
                    true,
                    rev,
                    FrameSetter::Accepted,
                    Some(false),
                    Some(true),
                    7,
                )],
            ),
        );
        assert_eq!(
            binding(&engine, "win-a", property)
                .expect("binding")
                .disposition,
            AttemptOutcome::Applied,
            "{property:?}",
        );
    }
}

#[test]
fn refusal_needs_unchanged_preimage_and_current_fact() {
    let mut engine = engine_with(caps_all());
    let rev = accepted(
        &mut engine,
        &report_full(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![base_fact_above("win-a", "out-a", Some(false))],
            vec![],
            "win-a",
            None,
            None,
        ),
    )
    .state_revision;
    insert(&mut engine, "win-a", StateProperty::Above, true, rev);
    let reply = accepted(
        &mut engine,
        &with_attempts(
            report_full(
                2,
                2,
                vec![screen("out-a", 0)],
                vec![base_fact_above("win-a", "out-a", Some(false))],
                vec![],
                "win-a",
                None,
                None,
            ),
            vec![attempt(
                "win-a",
                StateProperty::Above,
                true,
                rev,
                FrameSetter::Refused,
                Some(false),
                Some(false),
                7,
            )],
        ),
    );
    let bound = binding(&engine, "win-a", StateProperty::Above).expect("binding retained");
    assert!(bound.spent);
    assert_eq!(bound.disposition, AttemptOutcome::RefusedProven);
    assert!(reply.diagnostics.is_empty());
}

#[test]
fn possibly_executed_fullscreen_promotes_on_later_observed_target() {
    let mut engine = engine_with(caps_all());
    let rev = accepted(
        &mut engine,
        &report_full(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![property_fact(
                "win-a",
                "out-a",
                StateProperty::Fullscreen,
                Some(false),
            )],
            vec![],
            "win-a",
            None,
            None,
        ),
    )
    .state_revision;
    insert(&mut engine, "win-a", StateProperty::Fullscreen, true, rev);
    // A throwing setter leaves no readable post: the exact attempt is
    // possibly-executed, never confirmation.
    accepted(
        &mut engine,
        &with_attempts(
            report_full(
                2,
                2,
                vec![screen("out-a", 0)],
                vec![property_fact(
                    "win-a",
                    "out-a",
                    StateProperty::Fullscreen,
                    Some(false),
                )],
                vec![],
                "win-a",
                None,
                None,
            ),
            vec![attempt(
                "win-a",
                StateProperty::Fullscreen,
                true,
                rev,
                FrameSetter::Threw,
                Some(false),
                None,
                7,
            )],
        ),
    );
    let unresolved = binding(&engine, "win-a", StateProperty::Fullscreen).expect("binding");
    assert!(unresolved.spent);
    assert_eq!(unresolved.disposition, AttemptOutcome::PossiblyExecuted);
    // A later healthy observation converges to the target value with zero
    // additional writes: observed-target convergence promotes to Applied.
    accepted(
        &mut engine,
        &report_full(
            3,
            3,
            vec![screen("out-a", 0)],
            vec![property_fact(
                "win-a",
                "out-a",
                StateProperty::Fullscreen,
                Some(true),
            )],
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    let converged = binding(&engine, "win-a", StateProperty::Fullscreen).expect("binding");
    assert!(converged.spent);
    assert_eq!(converged.disposition, AttemptOutcome::Applied);
}

#[test]
fn refused_fullscreen_retires_as_inert_on_complete_readable_report() {
    let mut engine = engine_with(caps_all());
    let rev = accepted(
        &mut engine,
        &report_full(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![property_fact(
                "win-a",
                "out-a",
                StateProperty::Fullscreen,
                Some(false),
            )],
            vec![],
            "win-a",
            None,
            None,
        ),
    )
    .state_revision;
    insert(&mut engine, "win-a", StateProperty::Fullscreen, true, rev);
    accepted(
        &mut engine,
        &with_attempts(
            report_full(
                2,
                2,
                vec![screen("out-a", 0)],
                vec![property_fact(
                    "win-a",
                    "out-a",
                    StateProperty::Fullscreen,
                    Some(false),
                )],
                vec![],
                "win-a",
                None,
                None,
            ),
            vec![attempt(
                "win-a",
                StateProperty::Fullscreen,
                true,
                rev,
                FrameSetter::Refused,
                Some(false),
                Some(false),
                7,
            )],
        ),
    );
    assert!(
        binding(&engine, "win-a", StateProperty::Fullscreen).is_none(),
        "proven explicit refusal retires its inert retained row on a readable report"
    );
}

#[test]
fn stale_possibly_executed_retires_on_external_change_away_from_preimage() {
    let mut engine = engine_with(caps_all());
    let rev = accepted(
        &mut engine,
        &report_full(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![property_fact(
                "win-a",
                "out-a",
                StateProperty::Fullscreen,
                Some(true),
            )],
            vec![],
            "win-a",
            None,
            None,
        ),
    )
    .state_revision;
    // Idempotent reauthorization: the retained preimage already equals the
    // target. A later external clear is user input, not our outstanding
    // write, so the stale binding must retire rather than hold forever.
    insert(&mut engine, "win-a", StateProperty::Fullscreen, true, rev);
    accepted(
        &mut engine,
        &with_attempts(
            report_full(
                2,
                2,
                vec![screen("out-a", 0)],
                vec![property_fact(
                    "win-a",
                    "out-a",
                    StateProperty::Fullscreen,
                    Some(false),
                )],
                vec![],
                "win-a",
                None,
                None,
            ),
            vec![attempt(
                "win-a",
                StateProperty::Fullscreen,
                true,
                rev,
                FrameSetter::Accepted,
                Some(true),
                None,
                7,
            )],
        ),
    );
    assert!(
        binding(&engine, "win-a", StateProperty::Fullscreen).is_none(),
        "external change away from the call preimage supersedes the stale row"
    );
}

#[test]
fn possibly_executed_sticky_promotes_and_runs_normal_followup() {
    let mut engine = engine_with(caps_all());
    let rev = accepted(
        &mut engine,
        &report_full(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![property_fact(
                "win-a",
                "out-a",
                StateProperty::Sticky,
                Some(false),
            )],
            vec![],
            "win-a",
            None,
            None,
        ),
    )
    .state_revision;
    insert_sticky(
        &mut engine,
        "win-a",
        true,
        rev,
        test_home("out-a", "ws-1"),
        false,
        AttemptOutcome::Unattempted,
        false,
    );
    accepted(
        &mut engine,
        &with_attempts(
            report_full(
                2,
                2,
                vec![screen("out-a", 0)],
                vec![property_fact(
                    "win-a",
                    "out-a",
                    StateProperty::Sticky,
                    Some(true),
                )],
                vec![],
                "win-a",
                None,
                None,
            ),
            vec![attempt(
                "win-a",
                StateProperty::Sticky,
                true,
                rev,
                FrameSetter::Threw,
                Some(false),
                None,
                7,
            )],
        ),
    );
    let bound = binding(&engine, "win-a", StateProperty::Sticky).expect("binding");
    assert!(bound.spent);
    assert_eq!(bound.disposition, AttemptOutcome::Applied);
    assert!(
        bound.sticky_meta().expect("meta").followup_done,
        "the normal applied followup runs after observed-target promotion"
    );
}

#[test]
fn refused_sticky_retires_only_after_followup_done() {
    let mut engine = engine_with(caps_all());
    let rev = accepted(
        &mut engine,
        &report_full(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![property_fact(
                "win-a",
                "out-a",
                StateProperty::Sticky,
                Some(false),
            )],
            vec![],
            "win-a",
            None,
            None,
        ),
    )
    .state_revision;
    // The unreadable rollback home intentionally defers the normal
    // two-phase rollback, so the refusal proof stays retained.
    insert_sticky(
        &mut engine,
        "win-a",
        true,
        rev,
        test_home("out-z", "ws-z"),
        false,
        AttemptOutcome::Unattempted,
        false,
    );
    accepted(
        &mut engine,
        &with_attempts(
            report_full(
                2,
                2,
                vec![screen("out-a", 0)],
                vec![property_fact(
                    "win-a",
                    "out-a",
                    StateProperty::Sticky,
                    Some(false),
                )],
                vec![],
                "win-a",
                None,
                None,
            ),
            vec![attempt(
                "win-a",
                StateProperty::Sticky,
                true,
                rev,
                FrameSetter::Refused,
                Some(false),
                Some(false),
                7,
            )],
        ),
    );
    let held = binding(&engine, "win-a", StateProperty::Sticky).expect("refusal retained");
    assert_eq!(held.disposition, AttemptOutcome::RefusedProven);
    assert!(
        !held.sticky_meta().expect("meta").followup_done,
        "rollback was deferred, so the refusal is not yet inert"
    );
    if let Some(binding) = engine
        .world
        .settlement
        .retained_states
        .get_mut(&(WindowId("win-a".to_owned()), StateProperty::Sticky))
    {
        binding.sticky_meta_mut().expect("meta").followup_done = true;
    }
    accepted(
        &mut engine,
        &report_full(
            3,
            3,
            vec![screen("out-a", 0)],
            vec![property_fact(
                "win-a",
                "out-a",
                StateProperty::Sticky,
                Some(false),
            )],
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    assert!(
        binding(&engine, "win-a", StateProperty::Sticky).is_none(),
        "a refused sticky row retires only once its two-phase followup completed"
    );
}

#[test]
fn clear_binding_is_never_promoted_by_observed_convergence() {
    let mut caps = caps_all();
    caps.birth_clear = true;
    let mut engine = engine_with(caps);
    let rev = accepted(
        &mut engine,
        &report_full(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![property_fact(
                "win-a",
                "out-a",
                StateProperty::Maximized,
                Some(false),
            )],
            vec![],
            "win-a",
            None,
            None,
        ),
    )
    .state_revision;
    insert_born_clear(&mut engine, "win-a", rev, test_home("out-a", "ws-1"));
    accepted(
        &mut engine,
        &with_attempts(
            report_full(
                2,
                2,
                vec![screen("out-a", 0)],
                vec![property_fact(
                    "win-a",
                    "out-a",
                    StateProperty::Maximized,
                    Some(false),
                )],
                vec![],
                "win-a",
                None,
                None,
            ),
            vec![attempt(
                "win-a",
                StateProperty::Maximized,
                false,
                rev,
                FrameSetter::Threw,
                Some(true),
                None,
                7,
            )],
        ),
    );
    let held = binding(&engine, "win-a", StateProperty::Maximized).expect("clear retained");
    assert!(held.clear_meta().is_some());
    assert_ne!(
        held.disposition,
        AttemptOutcome::Applied,
        "clear continuations keep their own two-phase settlement"
    );
}

#[test]
fn accepted_setter_alone_never_confirms() {
    let mut engine = engine_with(caps_all());
    let rev = accepted(
        &mut engine,
        &report_full(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![base_fact_above("win-a", "out-a", Some(false))],
            vec![],
            "win-a",
            None,
            None,
        ),
    )
    .state_revision;
    insert(&mut engine, "win-a", StateProperty::Above, true, rev);
    accepted(
        &mut engine,
        &with_attempts(
            report_full(
                2,
                2,
                vec![screen("out-a", 0)],
                vec![base_fact_above("win-a", "out-a", Some(false))],
                vec![],
                "win-a",
                None,
                None,
            ),
            vec![attempt(
                "win-a",
                StateProperty::Above,
                true,
                rev,
                FrameSetter::Accepted,
                Some(false),
                Some(true),
                7,
            )],
        ),
    );
    let bound = binding(&engine, "win-a", StateProperty::Above).expect("binding retained");
    assert!(bound.spent);
    assert_eq!(bound.disposition, AttemptOutcome::PossiblyExecuted);
}

#[test]
fn threw_and_null_proof_stay_ambiguous() {
    for (setter, pre, post) in [
        (FrameSetter::Threw, Some(false), Some(true)),
        (FrameSetter::Accepted, Some(false), None),
        (FrameSetter::Accepted, None, None),
    ] {
        let mut engine = engine_with(caps_all());
        let rev = accepted(
            &mut engine,
            &report_full(
                1,
                1,
                vec![screen("out-a", 0)],
                vec![base_fact_above("win-a", "out-a", Some(false))],
                vec![],
                "win-a",
                None,
                None,
            ),
        )
        .state_revision;
        insert(&mut engine, "win-a", StateProperty::Above, true, rev);
        accepted(
            &mut engine,
            &with_attempts(
                report_full(
                    2,
                    2,
                    vec![screen("out-a", 0)],
                    // The host still reads the non-target value: the
                    // attempt alone (throw or missing post) must not
                    // confirm. Observed-target convergence is covered
                    // separately.
                    vec![base_fact_above("win-a", "out-a", Some(false))],
                    vec![],
                    "win-a",
                    None,
                    None,
                ),
                vec![attempt(
                    "win-a",
                    StateProperty::Above,
                    true,
                    rev,
                    setter,
                    pre,
                    post,
                    7,
                )],
            ),
        );
        let bound = binding(&engine, "win-a", StateProperty::Above).expect("binding retained");
        assert!(bound.spent, "{setter:?}");
        assert_eq!(
            bound.disposition,
            AttemptOutcome::PossiblyExecuted,
            "{setter:?} {pre:?} {post:?}",
        );
    }
}

#[test]
fn each_wrong_correlation_field_reads_absent() {
    let mut engine = engine_with(caps_all());
    let rev = accepted(
        &mut engine,
        &report_full(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![base_fact_above("win-a", "out-a", Some(false))],
            vec![],
            "win-a",
            None,
            None,
        ),
    )
    .state_revision;
    insert(&mut engine, "win-a", StateProperty::Above, true, rev);
    let cases = [
        attempt(
            "win-b",
            StateProperty::Above,
            true,
            rev,
            FrameSetter::Accepted,
            Some(false),
            Some(true),
            7,
        ),
        attempt(
            "win-a",
            StateProperty::Fullscreen,
            true,
            rev,
            FrameSetter::Accepted,
            Some(false),
            Some(true),
            7,
        ),
        attempt(
            "win-a",
            StateProperty::Above,
            false,
            rev,
            FrameSetter::Accepted,
            Some(true),
            Some(false),
            7,
        ),
        attempt(
            "win-a",
            StateProperty::Above,
            true,
            u64::MAX,
            FrameSetter::Accepted,
            Some(false),
            Some(true),
            7,
        ),
    ];
    // The future case stays a true future boundary (`u64::MAX`): an
    // in-interval republish stamp such as `rev + 1` still correlates
    // (covered by the real-producer republish tests in
    // `world_fullscreen_tests` and `world_above`).
    for (i, row) in cases.into_iter().enumerate() {
        let seq = 2 + i as u64;
        let reply = accepted(
            &mut engine,
            &with_attempts(
                report_full(
                    seq,
                    seq,
                    vec![screen("out-a", 0)],
                    vec![base_fact_above("win-a", "out-a", Some(true))],
                    vec![],
                    "win-a",
                    None,
                    None,
                ),
                vec![row],
            ),
        );
        assert!(reply.diagnostics.is_empty());
        let bound = binding(&engine, "win-a", StateProperty::Above).expect("binding retained");
        assert!(!bound.spent);
        assert_eq!(bound.disposition, AttemptOutcome::Unattempted);
        assert!(bound.pending.is_none());
    }
}

#[test]
fn attempt_beyond_latest_published_revision_ignored() {
    // A stamp newer than the latest prior published revision reads absent.
    let mut engine = engine_with(caps_all());
    let rev = accepted(
        &mut engine,
        &report_full(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![base_fact_above("win-a", "out-a", Some(false))],
            vec![],
            "win-a",
            None,
            None,
        ),
    )
    .state_revision;
    insert(&mut engine, "win-a", StateProperty::Above, true, rev);
    let future = engine.state_revision() + 1;
    let reply = accepted(
        &mut engine,
        &with_attempts(
            report_full(
                2,
                2,
                vec![screen("out-a", 0)],
                vec![base_fact_above("win-a", "out-a", Some(true))],
                vec![],
                "win-a",
                None,
                None,
            ),
            vec![attempt(
                "win-a",
                StateProperty::Above,
                true,
                future,
                FrameSetter::Accepted,
                Some(false),
                Some(true),
                7,
            )],
        ),
    );
    assert!(reply.diagnostics.is_empty());
    let bound = binding(&engine, "win-a", StateProperty::Above).expect("binding retained");
    assert!(!bound.spent);
    assert_eq!(bound.disposition, AttemptOutcome::Unattempted);
    assert!(bound.pending.is_none());
}

#[test]
fn spent_second_attempt_keeps_first_raw_evidence() {
    // A second in-interval attempt never replaces the first raw evidence:
    // every raw fact plus the timestamp stays exactly the original.
    let mut engine = engine_with(caps_all());
    let rev = accepted(
        &mut engine,
        &report_full(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![base_fact_above("win-a", "out-a", Some(false))],
            vec![],
            "win-a",
            None,
            None,
        ),
    )
    .state_revision;
    insert(&mut engine, "win-a", StateProperty::Sticky, true, rev);
    let first = attempt(
        "win-a",
        StateProperty::Sticky,
        true,
        rev,
        FrameSetter::Accepted,
        Some(false),
        Some(true),
        7,
    );
    let mut proven = fact("win-a", "out-a", 0);
    proven.sticky = Some(true);
    accepted(
        &mut engine,
        &with_attempts(
            report_full(
                2,
                2,
                vec![screen("out-a", 0)],
                vec![proven.clone()],
                vec![],
                "win-a",
                None,
                None,
            ),
            vec![first.clone()],
        ),
    );
    assert_eq!(
        binding(&engine, "win-a", StateProperty::Sticky)
            .expect("binding")
            .disposition,
        AttemptOutcome::Applied,
    );
    let latest = engine.state_revision();
    let second = attempt(
        "win-a",
        StateProperty::Sticky,
        true,
        latest,
        FrameSetter::Threw,
        None,
        None,
        9,
    );
    accepted(
        &mut engine,
        &with_attempts(
            report_full(
                3,
                3,
                vec![screen("out-a", 0)],
                vec![proven],
                vec![],
                "win-a",
                None,
                None,
            ),
            vec![second],
        ),
    );
    let bound = binding(&engine, "win-a", StateProperty::Sticky).expect("binding retained");
    assert!(bound.spent);
    assert_eq!(bound.pending.as_ref(), Some(&canonical(&first)));
    assert_eq!(
        bound
            .pending
            .as_ref()
            .and_then(PropertyAttempt::as_state)
            .map(|evidence| evidence.attempt_ms),
        Some(7)
    );
    assert_eq!(bound.disposition, AttemptOutcome::Applied);
}

#[test]
fn original_revision_accepts_after_later_publications() {
    // The original R stamp still correlates after later publications: the
    // lower bound is the binding revision, not the latest.
    let mut engine = engine_with(caps_all());
    let rev = accepted(
        &mut engine,
        &report_full(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![base_fact_above("win-a", "out-a", Some(false))],
            vec![],
            "win-a",
            None,
            None,
        ),
    )
    .state_revision;
    insert(&mut engine, "win-a", StateProperty::Above, true, rev);
    for seq in 2..=3 {
        accepted(
            &mut engine,
            &report_full(
                seq,
                seq,
                vec![screen("out-a", 0)],
                vec![base_fact_above("win-a", "out-a", Some(false))],
                vec![],
                "win-a",
                None,
                None,
            ),
        );
    }
    assert!(engine.state_revision() > rev + 1);
    let row = attempt(
        "win-a",
        StateProperty::Above,
        true,
        rev,
        FrameSetter::Accepted,
        Some(false),
        Some(true),
        7,
    );
    accepted(
        &mut engine,
        &with_attempts(
            report_full(
                4,
                4,
                vec![screen("out-a", 0)],
                vec![base_fact_above("win-a", "out-a", Some(true))],
                vec![],
                "win-a",
                None,
                None,
            ),
            vec![row.clone()],
        ),
    );
    let bound = binding(&engine, "win-a", StateProperty::Above).expect("binding retained");
    assert!(bound.spent);
    assert_eq!(bound.pending.as_ref(), Some(&canonical(&row)));
    assert_eq!(bound.disposition, AttemptOutcome::Applied);
}

#[test]
fn gap_capture_survives_then_recordfree_recovery_confirms() {
    let mut engine = engine_with(caps_all());
    let rev = accepted(
        &mut engine,
        &report_full(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![base_fact_above("win-a", "out-a", Some(false))],
            vec![],
            "win-a",
            None,
            None,
        ),
    )
    .state_revision;
    insert(&mut engine, "win-a", StateProperty::Above, true, rev);
    let row = attempt(
        "win-a",
        StateProperty::Above,
        true,
        rev,
        FrameSetter::Accepted,
        Some(false),
        Some(true),
        7,
    );
    let mut gapped = with_attempts(
        report_full(
            2,
            2,
            vec![screen("out-a", 0)],
            vec![base_fact_above("win-a", "out-a", None)],
            vec![],
            "win-a",
            None,
            None,
        ),
        vec![row.clone()],
    );
    gapped.inventory_complete = false;
    accepted(&mut engine, &gapped);
    let bound = binding(&engine, "win-a", StateProperty::Above).expect("binding retained");
    assert!(bound.spent);
    assert_eq!(bound.disposition, AttemptOutcome::PossiblyExecuted);
    accepted(
        &mut engine,
        &report_full(
            3,
            3,
            vec![screen("out-a", 0)],
            vec![base_fact_above("win-a", "out-a", Some(true))],
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    let bound = binding(&engine, "win-a", StateProperty::Above).expect("binding retained");
    assert_eq!(bound.pending.as_ref(), Some(&canonical(&row)));
    assert_eq!(bound.disposition, AttemptOutcome::Applied);
}

#[test]
fn gesture_barrier_capture_then_recovery_confirms() {
    let mut engine = engine_with(caps_all());
    let rev = accepted(
        &mut engine,
        &report_full(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![base_fact_above("win-a", "out-a", Some(false))],
            vec![],
            "win-a",
            None,
            None,
        ),
    )
    .state_revision;
    insert(&mut engine, "win-a", StateProperty::Above, true, rev);
    let mut barrier = with_attempts(
        report_full(
            2,
            2,
            vec![screen("out-a", 0)],
            vec![base_fact_above("win-a", "out-a", Some(true))],
            vec![],
            "win-a",
            None,
            None,
        ),
        vec![attempt(
            "win-a",
            StateProperty::Above,
            true,
            rev,
            FrameSetter::Accepted,
            Some(false),
            Some(true),
            7,
        )],
    );
    barrier.gesture_barrier = true;
    accepted(&mut engine, &barrier);
    assert_eq!(
        binding(&engine, "win-a", StateProperty::Above)
            .expect("binding")
            .disposition,
        AttemptOutcome::PossiblyExecuted,
    );
    accepted(
        &mut engine,
        &report_full(
            3,
            3,
            vec![screen("out-a", 0)],
            vec![base_fact_above("win-a", "out-a", Some(true))],
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    assert_eq!(
        binding(&engine, "win-a", StateProperty::Above)
            .expect("binding")
            .disposition,
        AttemptOutcome::Applied,
    );
}

#[test]
fn exact_redelivery_idempotent_conflicting_repeat_keeps_original() {
    let mut engine = engine_with(caps_all());
    let rev = accepted(
        &mut engine,
        &report_full(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![base_fact_above("win-a", "out-a", Some(false))],
            vec![],
            "win-a",
            None,
            None,
        ),
    )
    .state_revision;
    insert(&mut engine, "win-a", StateProperty::Above, true, rev);
    let row = attempt(
        "win-a",
        StateProperty::Above,
        true,
        rev,
        FrameSetter::Accepted,
        Some(false),
        Some(true),
        7,
    );
    accepted(
        &mut engine,
        &with_attempts(
            report_full(
                2,
                2,
                vec![screen("out-a", 0)],
                vec![base_fact_above("win-a", "out-a", Some(true))],
                vec![],
                "win-a",
                None,
                None,
            ),
            vec![row.clone()],
        ),
    );
    accepted(
        &mut engine,
        &with_attempts(
            report_full(
                3,
                3,
                vec![screen("out-a", 0)],
                vec![base_fact_above("win-a", "out-a", Some(true))],
                vec![],
                "win-a",
                None,
                None,
            ),
            vec![row.clone()],
        ),
    );
    let bound = binding(&engine, "win-a", StateProperty::Above).expect("binding");
    assert_eq!(bound.pending.as_ref(), Some(&canonical(&row)));
    assert_eq!(bound.disposition, AttemptOutcome::Applied);
    accepted(
        &mut engine,
        &with_attempts(
            report_full(
                4,
                4,
                vec![screen("out-a", 0)],
                vec![base_fact_above("win-a", "out-a", Some(true))],
                vec![],
                "win-a",
                None,
                None,
            ),
            vec![attempt(
                "win-a",
                StateProperty::Above,
                true,
                rev,
                FrameSetter::Accepted,
                Some(false),
                Some(false),
                9,
            )],
        ),
    );
    let bound = binding(&engine, "win-a", StateProperty::Above).expect("binding");
    assert_eq!(
        bound.pending.as_ref(),
        Some(&canonical(&row)),
        "conflicting repeat keeps original",
    );
    assert_eq!(bound.disposition, AttemptOutcome::Applied);
}

#[test]
fn offroute_matrix_all_four_properties_narrow() {
    let mut engine = engine_with(caps_none());
    // All caps stay absent here: null native claims keep the attempt
    // policy under test instead of grading.
    let mut fa = fact("win-a", "out-a", 0);
    fa.sticky = None;
    fa.maximized = None;
    let mut fb = fact("win-b", "out-b", 800);
    fb.sticky = None;
    fb.maximized = None;
    accepted(
        &mut engine,
        &report_full(
            1,
            1,
            vec![screen("out-a", 0), screen("out-b", 800)],
            vec![fa.clone(), fb.clone()],
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    let rows = vec![
        attempt(
            "win-a",
            StateProperty::Fullscreen,
            true,
            99,
            FrameSetter::Accepted,
            Some(false),
            Some(true),
            2,
        ),
        attempt(
            "win-a",
            StateProperty::Maximized,
            true,
            99,
            FrameSetter::Accepted,
            Some(false),
            Some(true),
            2,
        ),
        attempt(
            "win-a",
            StateProperty::Sticky,
            true,
            99,
            FrameSetter::Accepted,
            Some(false),
            Some(true),
            2,
        ),
        attempt(
            "win-a",
            StateProperty::Above,
            true,
            99,
            FrameSetter::Accepted,
            Some(false),
            Some(true),
            2,
        ),
    ];
    let reply = accepted(
        &mut engine,
        &with_attempts(
            report_full(
                2,
                2,
                vec![screen("out-a", 0), screen("out-b", 800)],
                vec![fa, fb],
                vec![],
                "win-a",
                None,
                None,
            ),
            rows.clone(),
        ),
    );
    let last_report = engine.last_report_v4();
    let last = last_report.as_ref().expect("last report");
    assert_eq!(last.state_attempts, rows);
    assert_eq!(reply.diagnostics.len(), 4);
    for diagnostic in &reply.diagnostics {
        assert_eq!(diagnostic.row, RowDiagnosticLane::Attempt);
        assert_eq!(diagnostic.kind, RowDiagnosticKind::ConflictingFact);
        assert_eq!(diagnostic.id.as_deref(), Some("win-a"));
    }
    assert!(reply.diagnostics.iter().all(|diagnostic| {
        matches!(
            diagnostic.scope,
            crate::world_report::AuthorityScope::Output(ref out) if out.0 == "out-a"
        )
    }));
    for row in &reply.windows {
        assert!(row.state.is_empty());
        assert!(row.frame_authority.hold_reason().is_none(), "{row:?}");
        assert!(row.membership_authority.hold_reason().is_none(), "{row:?}");
    }
}

#[test]
fn offroute_scope_falls_back_to_proven_home_then_no_invention() {
    let mut engine = engine_with(caps_none());
    let mut fa = fact("win-a", "out-a", 0);
    fa.sticky = None;
    fa.maximized = None;
    accepted(
        &mut engine,
        &report_full(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![fa],
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    let mut unknown = fact("win-a", "out-a", 0);
    unknown.output = None;
    unknown.sticky = None;
    unknown.maximized = None;
    let reply = accepted(
        &mut engine,
        &with_attempts(
            report_full(
                2,
                2,
                vec![screen("out-a", 0)],
                vec![unknown],
                vec![],
                "win-a",
                None,
                None,
            ),
            vec![attempt(
                "win-a",
                StateProperty::Above,
                true,
                99,
                FrameSetter::Accepted,
                Some(false),
                Some(true),
                2,
            )],
        ),
    );
    assert_eq!(reply.diagnostics.len(), 1);
    assert!(matches!(
        reply.diagnostics[0].scope,
        crate::world_report::AuthorityScope::Output(ref out) if out.0 == "out-a"
    ));
    let reply = accepted(
        &mut engine,
        &with_attempts(
            report_full(
                3,
                3,
                vec![screen("out-a", 0)],
                vec![{
                    let mut keep = fact("win-a", "out-a", 0);
                    keep.sticky = None;
                    keep.maximized = None;
                    keep
                }],
                vec![],
                "win-a",
                None,
                None,
            ),
            vec![attempt(
                "ghost",
                StateProperty::Above,
                true,
                99,
                FrameSetter::Accepted,
                Some(false),
                Some(true),
                3,
            )],
        ),
    );
    assert!(reply.diagnostics.is_empty());
    assert_eq!(
        engine
            .last_report_v4()
            .as_ref()
            .expect("last")
            .state_attempts
            .len(),
        1,
    );
}

#[test]
fn offroute_held_first_appearance_uses_held_output() {
    let mut engine = engine_with(caps_none());
    // All caps stay absent here: the null native claim keeps the
    // proven-home fallback under test instead of grading.
    let mut fa = fact("win-a", "out-a", 0);
    fa.sticky = None;
    fa.maximized = None;
    accepted(
        &mut engine,
        &report_full(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![fa],
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    let mut held_report = report_full(
        2,
        2,
        vec![screen("out-a", 0), screen("out-b", 800)],
        vec![],
        vec![],
        "",
        None,
        None,
    );
    held_report.held_windows = vec![crate::world_report::HeldWindowRow {
        window: WindowId("win-held".to_owned()),
        ordinal: 0,
        output: Some(OutputId("out-b".to_owned())),
        has_native_workspace: false,
        diagnostic: None,
        kind: crate::world_report::RowDiagnosticKind::ConflictingFact,
    }];
    let rows = vec![
        attempt(
            "win-held",
            StateProperty::Above,
            true,
            3,
            FrameSetter::Accepted,
            Some(false),
            Some(true),
            5,
        ),
        attempt(
            "win-held",
            StateProperty::Sticky,
            true,
            4,
            FrameSetter::Accepted,
            Some(false),
            Some(true),
            6,
        ),
    ];
    held_report.state_attempts = rows.clone();
    let reply = accepted(&mut engine, &held_report);
    let last_report = engine.last_report_v4();
    let last = last_report.as_ref().expect("last");
    assert_eq!(last.state_attempts, rows);
    let attempt_diags: Vec<_> = reply
        .diagnostics
        .iter()
        .filter(|diag| diag.row == RowDiagnosticLane::Attempt)
        .collect();
    assert_eq!(attempt_diags.len(), 2);
    for diag in attempt_diags {
        assert_eq!(diag.kind, RowDiagnosticKind::ConflictingFact);
        assert!(matches!(
            diag.scope,
            crate::world_report::AuthorityScope::Output(ref out) if out.0 == "out-b"
        ));
    }
}

#[test]
fn offroute_diagnostics_survive_command_restage() {
    let mut engine = engine_with(caps_none());
    // All caps stay absent here: null native claims keep the restage
    // policy under test instead of grading.
    let mut fa = fact("win-a", "out-a", 0);
    fa.sticky = None;
    fa.maximized = None;
    let mut fb = fact("win-b", "out-a", 400);
    fb.sticky = None;
    fb.maximized = None;
    accepted(
        &mut engine,
        &report_full(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![fa.clone(), fb.clone()],
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    let rows = vec![attempt(
        "win-a",
        StateProperty::Above,
        true,
        77,
        FrameSetter::Accepted,
        Some(false),
        Some(true),
        2,
    )];
    let mut commanded = with_attempts(
        report_full(
            2,
            2,
            vec![screen("out-a", 0)],
            vec![fa, fb],
            vec![],
            "win-a",
            Some(1),
            Some(crate::world_report::WorldCommand::Focus {
                window: crate::directional::WindowSubject::Window(WindowId("win-a".to_owned())),
            }),
        ),
        rows.clone(),
    );
    commanded.request_seq = 2;
    let reply = match engine.handle_report(&commanded, &[]).0 {
        crate::world_engine::WorldOutcome::Accepted(reply) => reply,
        crate::world_engine::WorldOutcome::CommandConsumed(reply) => reply,
        other => panic!("expected accepted, got {other:?}"),
    };
    assert_eq!(
        engine
            .last_report_v4()
            .as_ref()
            .expect("last")
            .state_attempts,
        rows
    );
    assert_eq!(reply.diagnostics.len(), 1);
    assert_eq!(reply.diagnostics[0].row, RowDiagnosticLane::Attempt);
    assert_eq!(
        reply.diagnostics[0].kind,
        RowDiagnosticKind::ConflictingFact
    );
    assert_eq!(reply.diagnostics[0].id.as_deref(), Some("win-a"));
}

#[test]
fn terminal_proof_stable_against_later_flip() {
    let mut engine = engine_with(caps_all());
    let rev = accepted(
        &mut engine,
        &report_full(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![base_fact_above("win-a", "out-a", Some(false))],
            vec![],
            "win-a",
            None,
            None,
        ),
    )
    .state_revision;
    insert(&mut engine, "win-a", StateProperty::Above, true, rev);
    accepted(
        &mut engine,
        &with_attempts(
            report_full(
                2,
                2,
                vec![screen("out-a", 0)],
                vec![base_fact_above("win-a", "out-a", Some(true))],
                vec![],
                "win-a",
                None,
                None,
            ),
            vec![attempt(
                "win-a",
                StateProperty::Above,
                true,
                rev,
                FrameSetter::Accepted,
                Some(false),
                Some(true),
                7,
            )],
        ),
    );
    assert_eq!(
        binding(&engine, "win-a", StateProperty::Above)
            .expect("binding")
            .disposition,
        AttemptOutcome::Applied,
    );
    let reply = accepted(
        &mut engine,
        &report_full(
            3,
            3,
            vec![screen("out-a", 0)],
            vec![base_fact_above("win-a", "out-a", Some(false))],
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    assert_eq!(
        binding(&engine, "win-a", StateProperty::Above)
            .expect("binding")
            .disposition,
        AttemptOutcome::Applied,
    );
    assert!(reply.windows.iter().all(|row| row.state.is_empty()));
}

#[test]
fn bounds_upsert_and_lifecycle_cleanup() {
    let mut engine = engine_with(caps_all());
    accepted(
        &mut engine,
        &report_full(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![base_fact_above("win-a", "out-a", Some(false))],
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    for property in [
        StateProperty::Fullscreen,
        StateProperty::Maximized,
        StateProperty::Sticky,
        StateProperty::Above,
    ] {
        insert(&mut engine, "win-a", property, true, 1);
    }
    assert_eq!(engine.world.settlement.retained_states.len(), 4);
    insert(&mut engine, "win-a", StateProperty::Above, false, 2);
    assert_eq!(engine.world.settlement.retained_states.len(), 4);
    let above = binding(&engine, "win-a", StateProperty::Above).expect("above");
    assert!(!above.target.value);
    assert_eq!(above.target.revision, 2);
    insert(&mut engine, "ghost", StateProperty::Above, true, 9);
    assert_eq!(engine.world.settlement.retained_states.len(), 5);
    accepted(
        &mut engine,
        &report_full(
            2,
            2,
            vec![screen("out-a", 0)],
            vec![base_fact_above("win-a", "out-a", Some(false))],
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    assert!(binding(&engine, "ghost", StateProperty::Above).is_none());
    assert!(binding(&engine, "win-a", StateProperty::Fullscreen).is_some());
    let mut closed = report_full(
        3,
        3,
        vec![screen("out-a", 0)],
        vec![],
        vec![],
        "",
        None,
        None,
    );
    closed.closed = vec![WindowId("win-a".to_owned())];
    accepted(&mut engine, &closed);
    assert!(engine.world.settlement.retained_states.is_empty());
    assert_eq!(
        crate::world_state::MAX_RETAINED_STATE_BINDINGS,
        crate::world_report::MAX_WORLD_FACTS * 4,
    );
    for i in 0..crate::world_state::MAX_RETAINED_STATE_BINDINGS {
        engine.world.settlement.retained_states.insert(
            (WindowId(format!("fill-{i}")), StateProperty::Above),
            RetainedStateBinding {
                target: RetainedStateTarget {
                    window: WindowId(format!("fill-{i}")),
                    property: StateProperty::Above,
                    value: true,
                    revision: 1,
                },
                pending: None,
                spent: false,
                disposition: AttemptOutcome::Unattempted,
                issued_obs: 0,
                meta: StateBindingMeta::Unattributed,
            },
        );
    }
    let before = engine.world.settlement.retained_states.len();
    let mut incomplete = report_full(
        4,
        4,
        vec![screen("out-a", 0)],
        vec![base_fact_above("win-a", "out-a", Some(false))],
        vec![],
        "win-a",
        None,
        None,
    );
    incomplete.inventory_complete = false;
    accepted(&mut engine, &incomplete);
    assert_eq!(engine.world.settlement.retained_states.len(), before);
    assert_eq!(
        engine.world.settlement.retained_states.len(),
        crate::world_state::MAX_RETAINED_STATE_BINDINGS,
    );
    let probe = attempt(
        "fill-0",
        StateProperty::Above,
        true,
        1,
        FrameSetter::Accepted,
        Some(false),
        Some(true),
        7,
    );
    let reply = accepted(
        &mut engine,
        &with_attempts(
            report_full(
                5,
                5,
                vec![screen("out-a", 0)],
                vec![base_fact_above("fill-0", "out-a", Some(true))],
                vec![],
                "fill-0",
                None,
                None,
            ),
            vec![probe.clone()],
        ),
    );
    assert!(reply.diagnostics.is_empty());
    let settled = engine
        .world
        .settlement
        .retained_states
        .get(&(WindowId("fill-0".to_owned()), StateProperty::Above))
        .expect("exact-cap binding settles");
    assert!(settled.spent);
    assert_eq!(settled.pending.as_ref(), Some(&canonical(&probe)));
    assert_eq!(settled.disposition, AttemptOutcome::Applied);
    for i in 0..crate::world_state::MAX_RETAINED_STATE_BINDINGS {
        engine
            .world
            .settlement
            .retained_states
            .entry((WindowId(format!("fill-{i}")), StateProperty::Above))
            .or_insert(RetainedStateBinding {
                target: RetainedStateTarget {
                    window: WindowId(format!("fill-{i}")),
                    property: StateProperty::Above,
                    value: true,
                    revision: 1,
                },
                pending: None,
                spent: false,
                disposition: AttemptOutcome::Unattempted,
                issued_obs: 0,
                meta: StateBindingMeta::Unattributed,
            });
    }
    engine.world.settlement.retained_states.insert(
        (WindowId("fill-over".to_owned()), StateProperty::Above),
        RetainedStateBinding {
            target: RetainedStateTarget {
                window: WindowId("fill-over".to_owned()),
                property: StateProperty::Above,
                value: true,
                revision: 1,
            },
            pending: None,
            spent: false,
            disposition: AttemptOutcome::Unattempted,
            issued_obs: 0,
            meta: StateBindingMeta::Unattributed,
        },
    );
    assert_eq!(
        engine.world.settlement.retained_states.len(),
        crate::world_state::MAX_RETAINED_STATE_BINDINGS + 1,
    );
    let over_probe = attempt(
        "fill-1",
        StateProperty::Above,
        true,
        1,
        FrameSetter::Accepted,
        Some(false),
        Some(true),
        7,
    );
    let mut overfull = with_attempts(
        report_full(
            6,
            6,
            vec![screen("out-a", 0)],
            vec![base_fact_above("win-a", "out-a", Some(false))],
            vec![],
            "win-a",
            None,
            None,
        ),
        vec![over_probe],
    );
    overfull.inventory_complete = false;
    let reply = accepted(&mut engine, &overfull);
    assert!(reply.diagnostics.is_empty());
    assert!(
        engine
            .world
            .settlement
            .retained_states
            .get(&(WindowId("fill-1".to_owned()), StateProperty::Above))
            .expect("over-cap binding kept")
            .pending
            .is_none()
    );
}

#[test]
fn own_process_prunes_even_when_incomplete() {
    let mut engine = engine_with(caps_all());
    let rev = accepted(
        &mut engine,
        &report_full(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![base_fact_above("win-a", "out-a", Some(false))],
            vec![],
            "win-a",
            None,
            None,
        ),
    )
    .state_revision;
    insert(&mut engine, "win-a", StateProperty::Above, true, rev);
    let mut own_fact = base_fact_above("win-a", "out-a", Some(false));
    own_fact.process_id = Some("test-own-pid".to_owned());
    let mut incomplete = report_full(
        2,
        2,
        vec![screen("out-a", 0)],
        vec![own_fact],
        vec![],
        "win-a",
        None,
        None,
    );
    incomplete.inventory_complete = false;
    accepted(&mut engine, &incomplete);
    assert!(
        binding(&engine, "win-a", StateProperty::Above).is_none(),
        "proven own-process prunes incomplete",
    );
}

#[test]
fn rehandshake_starts_with_no_bindings() {
    let mut engine = engine_with(caps_all());
    let rev = accepted(
        &mut engine,
        &report_full(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![base_fact_above("win-a", "out-a", Some(false))],
            vec![],
            "win-a",
            None,
            None,
        ),
    )
    .state_revision;
    insert(&mut engine, "win-a", StateProperty::Above, true, rev);
    assert!(!engine.world.settlement.retained_states.is_empty());
    let reply = engine.handshake(&crate::connection::HandshakeRequest {
        adapter: "adapter-2".to_owned(),
        request: "handshake-2".to_owned(),
        application_identity: crate::connection::ApplicationIdentity {
            app_id: Some("example.app".to_owned()),
            executable: Some("example".to_owned()),
            process_id: Some("pid-own-1".to_owned()),
        },
        capabilities: caps_all(),
    });
    assert!(reply.kind.is_none());
    assert!(engine.world.settlement.retained_states.is_empty());
}

#[test]
fn reply_bound_state_term_rejected_without_mutation() {
    // Local format-neutral preflight gate proves state-attempt factual counts
    // and non-mutation on preflight refusal, plus retry recovery. Protocol
    // diagnostic bound crossing lives in
    // `tiler-protocol/tests/world_envelope_budget.rs`.
    use crate::world_engine::{
        AdmissionGateDecision, CoreAdmissionGate, ExactInnerCheck, ExactInnerDecision,
        FutureReserveGateFacts, PreflightGateFacts,
    };
    use std::cell::{Cell, RefCell};

    struct LocalStatePreflightGate {
        refuse_preflight: Cell<bool>,
        observed_attempts: RefCell<Option<usize>>,
        observed_domains: RefCell<Option<usize>>,
        observed_screens: RefCell<Option<usize>>,
        observed_staged: RefCell<Option<usize>>,
        observed_retained: RefCell<Option<usize>>,
    }

    impl CoreAdmissionGate for LocalStatePreflightGate {
        fn check_request_size(&self, _report: &WorldReportV4) -> AdmissionGateDecision {
            AdmissionGateDecision::Allow
        }

        fn check_preflight(
            &self,
            report: &WorldReportV4,
            facts: &PreflightGateFacts<'_>,
        ) -> AdmissionGateDecision {
            *self.observed_attempts.borrow_mut() = Some(report.state_attempts.len());
            *self.observed_domains.borrow_mut() = Some(facts.domain_count);
            *self.observed_screens.borrow_mut() = Some(facts.screen_count);
            *self.observed_staged.borrow_mut() = Some(facts.staged_window_count);
            *self.observed_retained.borrow_mut() = Some(facts.retained_publish_footprint);
            if self.refuse_preflight.get() {
                AdmissionGateDecision::Refuse
            } else {
                AdmissionGateDecision::Allow
            }
        }

        fn check_exact_inner(
            &self,
            _reply: &crate::world_report::WorldReplyV4,
        ) -> ExactInnerDecision {
            ExactInnerDecision::Allow(ExactInnerCheck::new(0))
        }

        fn check_future_reserve(
            &self,
            _reply: &crate::world_report::WorldReplyV4,
            _facts: &FutureReserveGateFacts,
            _exact: ExactInnerCheck,
        ) -> AdmissionGateDecision {
            AdmissionGateDecision::Allow
        }
    }

    let mut engine = engine_with(crate::connection::HostCapabilities {
        native_sticky: true,
        // Fixtures carry native maximize facts; the lane under test is
        // preflight gating, so the orthogonal native route stays valid.
        maximize: true,
        ..Default::default()
    });
    accepted(
        &mut engine,
        &report_full(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 400)],
            vec![],
            "",
            None,
            None,
        ),
    );
    let expected_domains = engine.world.layout.domain_keys().len();
    let expected_staged = engine.world.staged.facts.len() + engine.world.staged.held_windows.len();
    let expected_retained = engine.world.retained_publish_footprint();
    let attempts = 400usize;
    let windows = vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 400)];
    let mut report: WorldReportV4 = report_full(
        2,
        2,
        vec![screen("out-a", 0)],
        windows,
        vec![],
        "",
        None,
        None,
    );
    report.state_attempts = (0..attempts)
        .map(|i| {
            attempt(
                &format!("win-pad-{i:05}"),
                StateProperty::Above,
                true,
                9,
                FrameSetter::Accepted,
                Some(false),
                Some(true),
                1,
            )
        })
        .collect();
    let revision = engine.state_revision();
    let gate = LocalStatePreflightGate {
        refuse_preflight: Cell::new(true),
        observed_attempts: RefCell::new(None),
        observed_domains: RefCell::new(None),
        observed_screens: RefCell::new(None),
        observed_staged: RefCell::new(None),
        observed_retained: RefCell::new(None),
    };
    match engine
        .handle_report_with_gate_and_prepare(&report, &[], &gate, |_| {
            Ok::<(), std::convert::Infallible>(())
        })
        .unwrap_or_else(|e| match e {})
        .outcome
    {
        crate::world_engine::WorldOutcome::Rejected { kind, .. } => {
            assert_eq!(kind, crate::world_engine::KIND_REPLY_SIZE);
        }
        other => panic!("expected reply-oversize, got {other:?}"),
    }
    assert_eq!(*gate.observed_attempts.borrow(), Some(attempts));
    assert_eq!(*gate.observed_domains.borrow(), Some(expected_domains));
    assert_eq!(*gate.observed_screens.borrow(), Some(1));
    assert_eq!(*gate.observed_staged.borrow(), Some(expected_staged));
    assert_eq!(*gate.observed_retained.borrow(), Some(expected_retained));
    assert_eq!(engine.state_revision(), revision);
    gate.refuse_preflight.set(false);
    let retry = report_full(
        2,
        2,
        vec![screen("out-a", 0)],
        vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 400)],
        vec![],
        "",
        None,
        None,
    );
    match engine
        .handle_report_with_gate_and_prepare(&retry, &[], &gate, |_| {
            Ok::<(), std::convert::Infallible>(())
        })
        .unwrap_or_else(|e| match e {})
        .outcome
    {
        crate::world_engine::WorldOutcome::Accepted(_)
        | crate::world_engine::WorldOutcome::CommandConsumed(_) => {}
        other => panic!("expected accepted retry, got {other:?}"),
    }
}
