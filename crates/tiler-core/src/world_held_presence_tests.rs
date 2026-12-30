//! Held-presence and safety-exclusion regressions (HIGH2+MED3):
//! narrowly held rows keep live membership/homes/slots with no writes,
//! exclusions never enter or keep membership, slots, or control.

use crate::boundary::CoreCommand;
use crate::connection::FactName;
use crate::directional::{OutputId, WindowId};
use crate::size_hints::WindowSizeHints;
use crate::world_engine::{WorldEngine, WorldOutcome};
use crate::world_report::{
    AuthorityScope, HeldScreenRow, HeldWindowRow, RowDiagnostic, RowDiagnosticKind,
    RowDiagnosticLane, ScopeAuthority, WorldCommand, WorldReplyV4, WorldReportV4,
};
use crate::world_v4_support_tests::{accepted, fact, report_full, screen};

fn engine() -> WorldEngine {
    WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation")
}

fn born_engine() -> WorldEngine {
    WorldEngine::new_test_bound_with_capabilities(
        "gen-1",
        "adapter-1",
        crate::connection::HostCapabilities {
            birth_clear: true,
            // Fixtures carry native sticky and maximize facts; the held
            // lane under test is the native route.
            native_sticky: true,
            maximize: true,
            ..Default::default()
        },
    )
    .expect("generation")
}

fn title_unavailable_engine() -> WorldEngine {
    WorldEngine::new_test_bound_with_capabilities(
        "gen-1",
        "adapter-1",
        crate::connection::HostCapabilities {
            unavailable_facts: vec![FactName::Title],
            // Fixtures carry native sticky and maximize facts; the held
            // lane under test is the native route.
            native_sticky: true,
            maximize: true,
            ..Default::default()
        },
    )
    .expect("generation")
}

fn overlong_title() -> String {
    "x".repeat(crate::world_report::MAX_METADATA_TEXT_BYTES + 1)
}

// The legacy lane echoed views [("out-a", "ws-1"), ("out-b", "ws-1")] here;
// that echo is inert (membership/hold/diagnostic rows carry the proof) and
// has no v4 slot, so the v4 port admits with an empty views lane.
fn two_output_report(seq: u64, windows: Vec<crate::world_report::WindowFact>) -> WorldReportV4 {
    report_full(
        seq,
        seq,
        vec![screen("out-a", 0), screen("out-b", 800)],
        windows,
        Vec::new(),
        "",
        None,
        None,
    )
}

fn controlled_row(reply: &WorldReplyV4, window: &str) -> bool {
    reply.windows.iter().any(|row| {
        row.lifetime.0 == window
            && row.membership_authority == ScopeAuthority::Controlled
            && row.frame_authority == ScopeAuthority::Controlled
    })
}

fn hold_row(reply: &WorldReplyV4, window: &str) -> bool {
    reply.windows.iter().any(|row| {
        row.lifetime.0 == window
            && matches!(row.membership_authority, ScopeAuthority::Hold(_))
            && matches!(row.frame_authority, ScopeAuthority::Hold(_))
    })
}

fn scope_hold(reply: &WorldReplyV4, output: &str, workspace: &str) -> bool {
    reply.scopes.iter().any(|status| {
        status
            .scope
            .covers_workspace(&OutputId(output.to_owned()), workspace)
            && matches!(status.authority, ScopeAuthority::Hold(_))
    })
}

fn scope_controlled(reply: &WorldReplyV4, output: &str, workspace: &str) -> bool {
    reply.scopes.iter().any(|status| {
        status
            .scope
            .covers_workspace(&OutputId(output.to_owned()), workspace)
            && status.authority == ScopeAuthority::Controlled
    })
}

#[test]
fn held_member_keeps_home_sibling_scope_stays_controlled() {
    // Complete admit, then a malformed (overlong title) row for one member:
    // the held scope holds, the independent sibling scope stays controlled,
    // and recovery reuses the same home with no fresh admission focus.
    let mut engine = engine();
    let reply = accepted(
        &mut engine,
        &two_output_report(
            1,
            vec![fact("win-a", "out-a", 0), fact("win-b", "out-b", 800)],
        ),
    );
    assert!(controlled_row(&reply, "win-a"));
    assert!(controlled_row(&reply, "win-b"));
    let home = engine
        .world
        .workspace
        .members
        .get(&WindowId("win-a".to_owned()))
        .expect("member")
        .home
        .clone();
    let spent = engine.world.focus.admission_focus_spent.clone();

    let mut held_fact = fact("win-a", "out-a", 0);
    held_fact.title = Some(overlong_title());
    let reply = accepted(
        &mut engine,
        &two_output_report(2, vec![held_fact, fact("win-b", "out-b", 800)]),
    );
    // Retained membership and home survive the complete held row.
    assert_eq!(
        engine
            .world
            .workspace
            .members
            .get(&WindowId("win-a".to_owned()))
            .expect("held keeps member")
            .home,
        home
    );
    assert!(scope_hold(&reply, &home.output.0, &home.workspace.0));
    assert!(hold_row(&reply, "win-a"));
    // The independent sibling scope stays controlled with a live row.
    assert!(scope_controlled(&reply, "out-b", "ws-1"));
    assert!(controlled_row(&reply, "win-b"));
    // Invalid-vs-conflicting kind survives scope resolution.
    assert!(reply.diagnostics.iter().any(|diagnostic| {
        diagnostic.kind == RowDiagnosticKind::InvalidFact
            && diagnostic.id.as_deref() == Some("win-a")
    }));

    // Recovery reuses the same lifetime: same home, no fresh focus intent.
    let reply = accepted(
        &mut engine,
        &two_output_report(
            3,
            vec![fact("win-a", "out-a", 0), fact("win-b", "out-b", 800)],
        ),
    );
    assert_eq!(
        engine
            .world
            .workspace
            .members
            .get(&WindowId("win-a".to_owned()))
            .expect("recovered")
            .home,
        home
    );
    assert!(controlled_row(&reply, "win-a"));
    assert!(controlled_row(&reply, "win-b"));
    assert_eq!(engine.world.focus.admission_focus_spent, spent);
}

#[test]
fn held_newcomer_has_no_membership_or_row() {
    // A malformed newcomer beside a healthy sibling: no membership, no row,
    // and the shared scope stays controlled.
    let mut engine = engine();
    let reply = accepted(
        &mut engine,
        &two_output_report(1, vec![fact("win-healthy", "out-b", 800)]),
    );
    assert!(controlled_row(&reply, "win-healthy"));

    let mut newcomer = fact("win-new", "out-b", 810);
    newcomer.title = Some(overlong_title());
    let reply = accepted(
        &mut engine,
        &two_output_report(2, vec![fact("win-healthy", "out-b", 800), newcomer]),
    );
    assert!(
        !engine
            .world
            .workspace
            .members
            .contains_key(&WindowId("win-new".to_owned()))
    );
    assert!(!reply.windows.iter().any(|row| row.lifetime.0 == "win-new"));
    assert!(scope_controlled(&reply, "out-b", "ws-1"));
    assert!(controlled_row(&reply, "win-healthy"));
}

#[test]
fn born_binding_survives_hold_and_recovers_same_operation() {
    // A maximized birth binds commandlessly; a held row keeps the binding
    // with no desire, and recovery republishes the same operation id.
    let mut engine = born_engine();
    accepted(
        &mut engine,
        &report_full(
            1,
            1,
            vec![screen("out-a", 0)],
            Vec::new(),
            Vec::new(),
            "",
            None,
            None,
        ),
    );
    let mut maximized = fact("win-born", "out-a", 0);
    maximized.maximized = Some(true);
    let reply = accepted(
        &mut engine,
        &report_full(
            2,
            2,
            vec![screen("out-a", 0)],
            vec![maximized],
            Vec::new(),
            "",
            None,
            None,
        ),
    );
    let born_key = (
        WindowId("win-born".to_owned()),
        crate::world_report::StateProperty::Maximized,
    );
    let born_binding = engine
        .world
        .settlement
        .retained_states
        .get(&born_key)
        .expect("born clear binding");
    assert!(matches!(
        born_binding.clear_meta(),
        Some(crate::world_state::ClearProvenance::Born(_))
    ));
    let born_rev = born_binding.target.revision;
    let desire = reply
        .windows
        .iter()
        .find(|row| row.lifetime.0 == "win-born")
        .and_then(|row| row.state.iter().find(|t| t.automatic_clear))
        .expect("birth desire");
    assert_eq!(desire.authority, ScopeAuthority::Controlled);

    // Held: binding kept, desire held (not controlled), no remint.
    let mut held_fact = fact("win-born", "out-a", 0);
    held_fact.maximized = Some(true);
    held_fact.title = Some(overlong_title());
    let reply = accepted(
        &mut engine,
        &report_full(
            3,
            3,
            vec![screen("out-a", 0)],
            vec![held_fact],
            Vec::new(),
            "",
            None,
            None,
        ),
    );
    let born_binding = engine
        .world
        .settlement
        .retained_states
        .get(&born_key)
        .expect("born clear binding kept");
    assert_eq!(born_binding.target.revision, born_rev);
    assert!(
        reply
            .windows
            .iter()
            .find(|row| row.lifetime.0 == "win-born")
            .is_none_or(|row| !row
                .state
                .iter()
                .any(|t| t.automatic_clear && t.authority == ScopeAuthority::Controlled))
    );

    // Recovery republishes the same binding revision, never a new binding.
    let mut recovered = fact("win-born", "out-a", 0);
    recovered.maximized = Some(true);
    let reply = accepted(
        &mut engine,
        &report_full(
            4,
            4,
            vec![screen("out-a", 0)],
            vec![recovered],
            Vec::new(),
            "",
            None,
            None,
        ),
    );
    let born_binding = engine
        .world
        .settlement
        .retained_states
        .get(&born_key)
        .expect("born clear binding kept");
    assert_eq!(born_binding.target.revision, born_rev);
    let desire = reply
        .windows
        .iter()
        .find(|row| row.lifetime.0 == "win-born")
        .and_then(|row| row.state.iter().find(|t| t.automatic_clear))
        .expect("recovered birth desire");
    assert_eq!(desire.authority, ScopeAuthority::Controlled);
}

#[test]
fn explicit_close_after_hold_drops_member() {
    // Held retention never pins a lifetime past an explicit close.
    let mut engine = engine();
    accepted(
        &mut engine,
        &two_output_report(
            1,
            vec![fact("win-a", "out-a", 0), fact("win-b", "out-b", 800)],
        ),
    );
    let mut held_fact = fact("win-a", "out-a", 0);
    held_fact.title = Some(overlong_title());
    accepted(
        &mut engine,
        &two_output_report(2, vec![held_fact, fact("win-b", "out-b", 800)]),
    );
    assert!(
        engine
            .world
            .workspace
            .members
            .contains_key(&WindowId("win-a".to_owned()))
    );

    let mut closed = two_output_report(3, vec![fact("win-b", "out-b", 800)]);
    closed.closed = vec![WindowId("win-a".to_owned())];
    let reply = accepted(&mut engine, &closed);
    assert!(
        !engine
            .world
            .workspace
            .members
            .contains_key(&WindowId("win-a".to_owned()))
    );
    assert!(!reply.windows.iter().any(|row| row.lifetime.0 == "win-a"));
    assert!(controlled_row(&reply, "win-b"));
}

#[test]
fn held_plus_closed_same_id_refuses() {
    // One id cannot be both observed-held and reported closed.
    let mut engine = engine();
    let mut held_fact = fact("win-a", "out-a", 0);
    held_fact.title = Some(overlong_title());
    let mut report = two_output_report(1, vec![held_fact, fact("win-b", "out-b", 800)]);
    report.closed = vec![WindowId("win-a".to_owned())];
    assert!(matches!(
        engine.handle_report(&report, &[]).0,
        WorldOutcome::Rejected { .. }
    ));
}

#[test]
fn output_less_held_row_resolves_retained_home_hold() {
    // A hand-carried output-less held row (corpus shape with no authority)
    // resolves its scope from the retained home and holds it narrowly.
    let mut engine = engine();
    accepted(
        &mut engine,
        &two_output_report(
            1,
            vec![fact("win-a", "out-a", 0), fact("win-b", "out-b", 800)],
        ),
    );
    let home = engine
        .world
        .workspace
        .members
        .get(&WindowId("win-a".to_owned()))
        .expect("member")
        .home
        .clone();

    let mut report = two_output_report(2, vec![fact("win-b", "out-b", 800)]);
    report.held_windows = vec![HeldWindowRow {
        window: WindowId("win-a".to_owned()),
        ordinal: 0,
        output: None,
        has_native_workspace: false,
        diagnostic: None,
        kind: RowDiagnosticKind::InvalidFact,
    }];
    let reply = accepted(&mut engine, &report);
    assert_eq!(
        engine
            .world
            .workspace
            .members
            .get(&WindowId("win-a".to_owned()))
            .expect("held keeps member")
            .home,
        home
    );
    assert!(scope_hold(&reply, &home.output.0, &home.workspace.0));
    assert!(hold_row(&reply, "win-a"));
    // The rebuilt diagnostic keeps the invalid-vs-conflicting reason.
    assert!(reply.diagnostics.iter().any(|diagnostic| {
        diagnostic.kind == RowDiagnosticKind::InvalidFact
            && diagnostic.id.as_deref() == Some("win-a")
    }));
}

#[test]
fn conflicting_title_holds_member_and_recovers() {
    // A listed-unavailable fact carried non-null grades to ConflictingFact
    // and keeps the member like the invalid lane.
    let mut engine = title_unavailable_engine();
    let reply = accepted(
        &mut engine,
        &report_full(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 40)],
            Vec::new(),
            "",
            None,
            None,
        ),
    );
    assert!(controlled_row(&reply, "win-a"));
    let home = engine
        .world
        .workspace
        .members
        .get(&WindowId("win-a".to_owned()))
        .expect("member")
        .home
        .clone();

    let mut conflict = fact("win-a", "out-a", 0);
    conflict.title = Some("v1".to_owned());
    let reply = accepted(
        &mut engine,
        &report_full(
            2,
            2,
            vec![screen("out-a", 0)],
            vec![conflict, fact("win-b", "out-a", 40)],
            Vec::new(),
            "",
            None,
            None,
        ),
    );
    assert_eq!(
        engine
            .world
            .workspace
            .members
            .get(&WindowId("win-a".to_owned()))
            .expect("conflict keeps member")
            .home,
        home
    );
    assert!(scope_hold(&reply, &home.output.0, &home.workspace.0));
    assert!(reply.diagnostics.iter().any(|diagnostic| {
        diagnostic.kind == RowDiagnosticKind::ConflictingFact
            && diagnostic.id.as_deref() == Some("win-a")
    }));

    let reply = accepted(
        &mut engine,
        &report_full(
            3,
            3,
            vec![screen("out-a", 0)],
            vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 40)],
            Vec::new(),
            "",
            None,
            None,
        ),
    );
    assert!(controlled_row(&reply, "win-a"));
}

fn owned_fact(window: &str, output: &str, x: i32) -> crate::world_report::WindowFact {
    crate::world_report::WindowFact {
        owned: Some(true),
        ..fact(window, output, x)
    }
}

#[test]
fn known_exclusion_never_members_or_controls() {
    // Safety-excluded windows never enter membership, keep no slot, and
    // authorize no focus, flight, or tiling writes, complete or gapped.
    let mut engine = engine();
    let reply = accepted(
        &mut engine,
        &report_full(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![fact("win-t", "out-a", 0), owned_fact("win-x", "out-a", 40)],
            Vec::new(),
            "",
            None,
            None,
        ),
    );
    assert!(
        engine
            .world
            .workspace
            .members
            .contains_key(&WindowId("win-t".to_owned()))
    );
    assert!(
        !engine
            .world
            .workspace
            .members
            .contains_key(&WindowId("win-x".to_owned()))
    );
    assert!(!reply.windows.iter().any(|row| row.lifetime.0 == "win-x"));
    assert!(reply.transfers.is_empty());
    assert!(controlled_row(&reply, "win-t"));

    // An incomplete repeat drops nothing and still publishes nothing.
    let mut gapped = report_full(
        2,
        2,
        vec![screen("out-a", 0)],
        vec![fact("win-t", "out-a", 0), owned_fact("win-x", "out-a", 40)],
        Vec::new(),
        "",
        None,
        None,
    );
    gapped.inventory_complete = false;
    let reply = accepted(&mut engine, &gapped);
    assert!(
        !engine
            .world
            .workspace
            .members
            .contains_key(&WindowId("win-x".to_owned()))
    );
    assert!(!reply.windows.iter().any(|row| row.lifetime.0 == "win-x"));

    // Fixed-hint recovery floats untouched with no placement or clear ops.
    let mut fixed = fact("win-x", "out-a", 40);
    fixed.owned = Some(false);
    fixed.hints = Some(WindowSizeHints {
        min_w: Some(40),
        min_h: Some(90),
        max_w: Some(40),
        max_h: Some(90),
    });
    let reply = accepted(
        &mut engine,
        &report_full(
            3,
            3,
            vec![screen("out-a", 0)],
            vec![fact("win-t", "out-a", 0), fixed],
            Vec::new(),
            "",
            None,
            None,
        ),
    );
    let row = reply
        .windows
        .iter()
        .find(|row| row.lifetime.0 == "win-x")
        .expect("float row");
    assert_eq!(row.membership_authority, ScopeAuthority::Untouched);
    assert_eq!(row.frame_authority, ScopeAuthority::Untouched);
    assert!(row.frame_operation.is_none());
    assert!(!row.state.iter().any(|t| t.automatic_clear));

    // Tiled-hint recovery tiles controlled with an allocation. A fresh
    // excluded window recovers straight to tiled: the fixed latch above
    // intentionally keeps win-x floating, so this step uses win-y.
    let mut tiled = fact("win-y", "out-a", 200);
    tiled.owned = Some(false);
    let reply = accepted(
        &mut engine,
        &report_full(
            4,
            4,
            vec![screen("out-a", 0)],
            vec![fact("win-t", "out-a", 0), tiled],
            Vec::new(),
            "",
            None,
            None,
        ),
    );
    let row = reply
        .windows
        .iter()
        .find(|row| row.lifetime.0 == "win-y")
        .expect("tiled row");
    assert_eq!(row.membership_authority, ScopeAuthority::Controlled);
    assert_eq!(row.frame_authority, ScopeAuthority::Controlled);
    assert!(row.allocation.is_some());
}

#[test]
fn own_process_windows_never_member() {
    // The connection's own process fact drops before closes: never a
    // member, never a row, complete or gapped.
    let mut engine = engine();
    let mut own = fact("win-self", "out-a", 40);
    own.process_id = Some("test-own-pid".to_owned());
    let reply = accepted(
        &mut engine,
        &report_full(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![fact("win-t", "out-a", 0), own],
            Vec::new(),
            "",
            None,
            None,
        ),
    );
    assert!(
        !engine
            .world
            .workspace
            .members
            .contains_key(&WindowId("win-self".to_owned()))
    );
    assert!(!reply.windows.iter().any(|row| row.lifetime.0 == "win-self"));
    assert!(reply.transfers.is_empty());

    let mut own = fact("win-self", "out-a", 40);
    own.process_id = Some("test-own-pid".to_owned());
    let mut gapped = report_full(
        2,
        2,
        vec![screen("out-a", 0)],
        vec![fact("win-t", "out-a", 0), own],
        Vec::new(),
        "",
        None,
        None,
    );
    gapped.inventory_complete = false;
    let reply = accepted(&mut engine, &gapped);
    assert!(
        !engine
            .world
            .workspace
            .members
            .contains_key(&WindowId("win-self".to_owned()))
    );
    assert!(!reply.windows.iter().any(|row| row.lifetime.0 == "win-self"));
}

fn fixed_hints() -> WindowSizeHints {
    WindowSizeHints {
        min_w: Some(400),
        min_h: Some(300),
        max_w: Some(400),
        max_h: Some(300),
    }
}

fn fixed_fact(window: &str, output: &str, x: i32) -> crate::world_report::WindowFact {
    crate::world_report::WindowFact {
        hints: Some(fixed_hints()),
        ..fact(window, output, x)
    }
}

#[test]
fn excluded_fixed_tile_override_restores_after_safety_gap() {
    // Fixed admit floats automatic, ToggleFloat unfloat records the
    // explicit tile override, then an owned safety exclusion retires the
    // slot (complete and gapped): no membership, row, control, focus,
    // effect, or transfer while excluded. Lifting with current fixed
    // hints restores the same-lifetime tiled override with no fresh
    // focus; an explicit close resets it so the reused id floats again.
    let mut engine = engine();
    accepted(
        &mut engine,
        &report_full(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![fact("w0", "out-a", 0), fact("w1", "out-a", 100)],
            Vec::new(),
            "",
            None,
            None,
        ),
    );
    let arrival = accepted(
        &mut engine,
        &report_full(
            2,
            2,
            vec![screen("out-a", 0)],
            vec![
                fact("w0", "out-a", 0),
                fact("w1", "out-a", 100),
                fixed_fact("wf", "out-a", 200),
            ],
            Vec::new(),
            "w0",
            None,
            None,
        ),
    );
    let arrival_row = arrival
        .windows
        .iter()
        .find(|row| row.lifetime.0 == "wf")
        .expect("automatic float row");
    assert!(arrival_row.floating);
    assert!(
        !engine
            .world
            .layout
            .has_fixed_tile_override_any(&WindowId("wf".to_owned()))
    );

    let mut floated = fact("wf", "out-a", 200);
    floated.transient = Some(true);
    floated.hints = Some(fixed_hints());
    let (untiled_outcome, untiled_settlements) = engine.handle_report(
        &report_full(
            3,
            3,
            vec![screen("out-a", 0)],
            vec![fact("w0", "out-a", 0), fact("w1", "out-a", 100), floated],
            Vec::new(),
            "w0",
            Some(10),
            Some(WorldCommand::Operation(CoreCommand::ToggleFloat {
                window: crate::directional::WindowSubject::Window(crate::directional::WindowId(
                    "wf".to_owned(),
                )),
                float_rect: None,
            })),
        ),
        &[],
    );
    let WorldOutcome::Accepted(untiled) = untiled_outcome else {
        panic!("expected accepted, got {untiled_outcome:?}");
    };
    match untiled_settlements.first().map(|s| &s.disposition) {
        Some(crate::world_report::CommandDisposition::Executed(Some(
            crate::world_report::CommandResult::Float {
                window,
                rect,
                no_space,
            },
        ))) => {
            assert_eq!(window.0, "wf");
            assert_eq!(*rect, None);
            assert!(!*no_space);
        }
        other => panic!("expected unfloat tile result, got {other:?}"),
    }
    assert!(
        !untiled
            .windows
            .iter()
            .find(|row| row.lifetime.0 == "wf")
            .expect("tiled row")
            .floating
    );
    assert!(
        engine
            .world
            .layout
            .has_fixed_tile_override_any(&WindowId("wf".to_owned()))
    );

    // Owned safety exclusion, complete inventory: slot retires but the
    // neutral ledger keeps the approved intent.
    let mut excluded = fixed_fact("wf", "out-a", 200);
    excluded.owned = Some(true);
    let denied = accepted(
        &mut engine,
        &report_full(
            4,
            4,
            vec![screen("out-a", 0)],
            vec![fact("w0", "out-a", 0), fact("w1", "out-a", 100), excluded],
            Vec::new(),
            "w0",
            None,
            None,
        ),
    );
    assert!(
        !engine
            .world
            .workspace
            .members
            .contains_key(&WindowId("wf".to_owned()))
    );
    assert!(!denied.windows.iter().any(|row| row.lifetime.0 == "wf"));
    assert!(denied.transfers.is_empty());
    assert!(!denied.windows.iter().any(
        |row| row.lifetime.0 == "wf" && row.membership_authority == ScopeAuthority::Controlled
    ));
    assert!(
        engine
            .world
            .intent
            .excluded_intent
            .get(&WindowId("wf".to_owned()))
            .is_some_and(|intent| intent.tile_override)
    );

    // Gapped repeat changes nothing and keeps the ledger.
    let mut gapped_excluded = fixed_fact("wf", "out-a", 200);
    gapped_excluded.owned = Some(true);
    let mut gapped = report_full(
        5,
        5,
        vec![screen("out-a", 0)],
        vec![
            fact("w0", "out-a", 0),
            fact("w1", "out-a", 100),
            gapped_excluded,
        ],
        Vec::new(),
        "w0",
        None,
        None,
    );
    gapped.inventory_complete = false;
    let denied_gapped = accepted(&mut engine, &gapped);
    assert!(
        !engine
            .world
            .workspace
            .members
            .contains_key(&WindowId("wf".to_owned()))
    );
    assert!(
        !denied_gapped
            .windows
            .iter()
            .any(|row| row.lifetime.0 == "wf")
    );
    assert!(
        engine
            .world
            .intent
            .excluded_intent
            .get(&WindowId("wf".to_owned()))
            .is_some_and(|intent| intent.tile_override)
    );

    // Lift with current fixed hints: same lifetime tiles controlled
    // with the override restored and no fresh admission focus.
    let lifted = accepted(
        &mut engine,
        &report_full(
            6,
            6,
            vec![screen("out-a", 0)],
            vec![
                fact("w0", "out-a", 0),
                fact("w1", "out-a", 100),
                fixed_fact("wf", "out-a", 200),
            ],
            Vec::new(),
            "w0",
            None,
            None,
        ),
    );
    let row = lifted
        .windows
        .iter()
        .find(|row| row.lifetime.0 == "wf")
        .expect("restored row");
    assert!(!row.floating);
    assert_eq!(row.membership_authority, ScopeAuthority::Controlled);
    assert_eq!(row.frame_authority, ScopeAuthority::Controlled);
    assert!(
        engine
            .world
            .layout
            .has_fixed_tile_override_any(&WindowId("wf".to_owned()))
    );
    assert!(
        engine
            .world
            .workspace
            .members
            .contains_key(&WindowId("wf".to_owned()))
    );

    // Explicit native close ends the lifetime: the ledger clears and the
    // reused id with fixed hints floats automatic again.
    let mut closed = report_full(
        7,
        7,
        vec![screen("out-a", 0)],
        vec![fact("w0", "out-a", 0), fact("w1", "out-a", 100)],
        Vec::new(),
        "w0",
        None,
        None,
    );
    closed.closed = vec![WindowId("wf".to_owned())];
    accepted(&mut engine, &closed);
    assert!(
        !engine
            .world
            .intent
            .excluded_intent
            .contains_key(&WindowId("wf".to_owned()))
    );
    let readmitted = accepted(
        &mut engine,
        &report_full(
            8,
            8,
            vec![screen("out-a", 0)],
            vec![
                fact("w0", "out-a", 0),
                fact("w1", "out-a", 100),
                fixed_fact("wf", "out-a", 200),
            ],
            Vec::new(),
            "w0",
            None,
            None,
        ),
    );
    let row = readmitted
        .windows
        .iter()
        .find(|row| row.lifetime.0 == "wf")
        .expect("reused row");
    assert!(row.floating);
    assert!(
        !engine
            .world
            .layout
            .has_fixed_tile_override_any(&WindowId("wf".to_owned()))
    );
}

#[test]
fn unknown_sticky_migration_rejects_without_partial_move() {
    // Raw unknown sticky (None) is never proven non-sticky: a tiled
    // directional migration refuses with the migration vocabulary and
    // no retained flight, mapping, or membership mutation. The
    // unreadable-hold fence refuses first here; the command gates below
    // cover the fact-less member path that never stages a hold.
    use crate::world_report::TransferKind;
    let mut eng = engine();
    accepted(
        &mut eng,
        &two_output_report(1, vec![fact("win-a", "out-a", 0)]),
    );
    let mapping_before = eng.world.workspace.mapping.clone();
    let mut unknown = fact("win-a", "out-a", 0);
    unknown.sticky = None;
    let mut report = two_output_report(2, vec![unknown]);
    report.focused_global = "win-a".to_owned();
    report.foreground_known = true;
    report.action_outputs = vec![OutputId("out-a".to_owned()), OutputId("out-b".to_owned())];
    report.command_seq = Some(11);
    report.command = Some(WorldCommand::MigrateDirectional {
        direction: crate::directional::Direction::Right,
    });
    match eng.handle_report(&report, &[]) {
        (WorldOutcome::Accepted(_), settlements) => assert_eq!(
            settlements.first().map(|s| s.disposition.clone()),
            Some(crate::world_report::CommandDisposition::Refused(
                crate::world_report::CommandRejectKind::MigrationRefused
            )),
            "unknown sticky must refuse"
        ),
        other => panic!("unknown sticky must refuse, got {other:?}"),
    }
    assert_eq!(eng.world.workspace.mapping, mapping_before);
    assert!(
        eng.world
            .settlement
            .retained
            .iter()
            .all(|retained| !matches!(retained.target.kind, TransferKind::Migration))
    );
    assert!(
        eng.world
            .workspace
            .members
            .contains_key(&WindowId("win-a".to_owned()))
    );

    // Proven sticky stays physical under the existing stay policy:
    // the workspace migrates with an empty member set while the
    // sticky lifetime never moves. Unknown (above) refuses instead.
    let mut sticky_engine = engine();
    accepted(
        &mut sticky_engine,
        &two_output_report(1, vec![fact("win-a", "out-a", 0)]),
    );
    let mut sticky = fact("win-a", "out-a", 0);
    sticky.sticky = Some(true);
    let mut report = two_output_report(2, vec![sticky]);
    report.focused_global = "win-a".to_owned();
    report.foreground_known = true;
    report.action_outputs = vec![OutputId("out-a".to_owned()), OutputId("out-b".to_owned())];
    report.command_seq = Some(11);
    report.command = Some(WorldCommand::MigrateDirectional {
        direction: crate::directional::Direction::Right,
    });
    match sticky_engine.handle_report(&report, &[]) {
        (WorldOutcome::Accepted(_), settlements) => {
            match settlements.first().map(|s| &s.disposition) {
                Some(crate::world_report::CommandDisposition::Executed(Some(
                    crate::world_report::CommandResult::Migration { members, .. },
                ))) => {
                    assert!(members.is_empty(), "sticky stays: {members:?}");
                }
                other => panic!("expected migration result, got {other:?}"),
            }
        }
        other => panic!("proven sticky stays, got {other:?}"),
    }

    let mut proven_engine = engine();
    accepted(
        &mut proven_engine,
        &two_output_report(1, vec![fact("win-a", "out-a", 0)]),
    );
    let mut report = two_output_report(2, vec![fact("win-a", "out-a", 0)]);
    report.focused_global = "win-a".to_owned();
    report.foreground_known = true;
    report.action_outputs = vec![OutputId("out-a".to_owned()), OutputId("out-b".to_owned())];
    report.command_seq = Some(11);
    report.command = Some(WorldCommand::MigrateDirectional {
        direction: crate::directional::Direction::Right,
    });
    match proven_engine.handle_report(&report, &[]).0 {
        WorldOutcome::Accepted(reply) => {
            assert!(reply.transfers.iter().any(|transfer| matches!(
                transfer.kind,
                crate::world_report::TransferKind::Migration
            )));
        }
        other => panic!("proven non-sticky must apply, got {other:?}"),
    }
}

#[test]
fn swap_source_unknown_sticky_flags_only_unproven() {
    // The swap/migration unknown gate: proven sticky and proven
    // non-sticky never flag (existing stay/move policy owns them);
    // a member with a null sticky fact or no staged fact at all flags,
    // so the command refuses instead of swapping a partial subset.
    use crate::directional::WorkspaceId;
    use crate::session::DomainKey;
    let key = DomainKey {
        output: OutputId("out-a".to_owned()),
        workspace: WorkspaceId("ws-1".to_owned()),
    };
    let member = |window: &str| {
        (
            WindowId(window.to_owned()),
            crate::world_members::MemberState {
                home: key.clone(),
                floating: false,
                minimized: false,
                geometry: None,
            },
        )
    };
    // All proven non-sticky: no flag.
    let mut proven_engine = engine();
    let (id, state) = member("win-a");
    proven_engine
        .world
        .workspace
        .members
        .insert(id.clone(), state);
    let mut proven = fact("win-a", "out-a", 0);
    proven.sticky = Some(false);
    proven_engine.world.staged.facts.insert(id, proven);
    assert!(!proven_engine.swap_source_unknown_sticky(&key));
    // Proven sticky: no flag (stay policy, not a refusal).
    let mut sticky_engine = engine();
    let (id, state) = member("win-a");
    sticky_engine
        .world
        .workspace
        .members
        .insert(id.clone(), state);
    let mut sticky = fact("win-a", "out-a", 0);
    sticky.sticky = Some(true);
    sticky_engine.world.staged.facts.insert(id, sticky);
    assert!(!sticky_engine.swap_source_unknown_sticky(&key));
    // Null sticky fact: flags.
    let mut unknown_engine = engine();
    let (id, state) = member("win-a");
    unknown_engine
        .world
        .workspace
        .members
        .insert(id.clone(), state);
    let mut unknown = fact("win-a", "out-a", 0);
    unknown.sticky = None;
    unknown_engine.world.staged.facts.insert(id, unknown);
    assert!(unknown_engine.swap_source_unknown_sticky(&key));
    // Member with no staged fact at all: flags (never silently moved).
    let mut missing_engine = engine();
    let (id, state) = member("win-a");
    missing_engine.world.workspace.members.insert(id, state);
    assert!(missing_engine.swap_source_unknown_sticky(&key));
}

fn proved_two_output_report(
    seq: u64,
    windows: Vec<crate::world_report::WindowFact>,
) -> WorldReportV4 {
    let mut report = two_output_report(seq, windows);
    report.primary_output = Some(OutputId("out-a".to_owned()));
    report
}

fn migration_command_report(
    seq: u64,
    windows: Vec<crate::world_report::WindowFact>,
    focused: &str,
    focused_output: &str,
    direction: crate::directional::Direction,
) -> WorldReportV4 {
    let mut report = proved_two_output_report(seq, windows);
    report.focused_global = focused.to_owned();
    report.foreground_known = true;
    report.action_foreground = Some(OutputId(focused_output.to_owned()));
    report.action_outputs = vec![OutputId("out-a".to_owned()), OutputId("out-b".to_owned())];
    report.command_seq = Some(100 + seq);
    report.command = Some(WorldCommand::MigrateDirectional { direction });
    report
}

#[test]
fn secondary_unknown_sticky_migrates_off_secondary() {
    // A null sticky fact on a distinct valid non-held secondary under a
    // proved non-held primary is unobservable-pin, not unknown: the
    // workspace migrates off the secondary with the member moving.
    let mut eng = engine();
    let boot = accepted(
        &mut eng,
        &proved_two_output_report(1, vec![fact("win-b", "out-b", 800)]),
    );
    let ws_b = boot
        .windows
        .iter()
        .find(|row| row.lifetime.0 == "win-b")
        .expect("win-b boot row")
        .workspace
        .clone();
    let mut unknown = fact("win-b", "out-b", 800);
    unknown.sticky = None;
    let report = migration_command_report(
        2,
        vec![unknown],
        "win-b",
        "out-b",
        crate::directional::Direction::Left,
    );
    match eng.handle_report(&report, &[]) {
        (WorldOutcome::Accepted(_), settlements) => {
            match settlements.first().map(|s| &s.disposition) {
                Some(crate::world_report::CommandDisposition::Executed(Some(
                    crate::world_report::CommandResult::Migration { members, .. },
                ))) => {
                    assert!(
                        members.iter().any(|m| m.0 == "win-b"),
                        "secondary unknown member moves: {members:?}"
                    );
                }
                other => panic!("expected migration result, got {other:?}"),
            }
            assert!(
                eng.world
                    .workspace
                    .mapping
                    .get("out-a")
                    .is_some_and(|ring| ring.iter().any(|id| id == &ws_b)),
                "workspace id lands on the primary ring: {:?}",
                eng.world.workspace.mapping
            );
        }
        other => panic!("secondary unknown must migrate, got {other:?}"),
    }
}

#[test]
fn primary_unknown_sticky_migration_onto_secondary_refuses_unchanged() {
    // The same null fact on the proved primary itself stays unknown:
    // migrating onto the secondary refuses with the migration
    // vocabulary and no mapping/membership mutation.
    let mut eng = engine();
    accepted(
        &mut eng,
        &proved_two_output_report(1, vec![fact("win-a", "out-a", 0)]),
    );
    let mapping_before = eng.world.workspace.mapping.clone();
    let mut unknown = fact("win-a", "out-a", 0);
    unknown.sticky = None;
    let report = migration_command_report(
        2,
        vec![unknown],
        "win-a",
        "out-a",
        crate::directional::Direction::Right,
    );
    match eng.handle_report(&report, &[]) {
        (WorldOutcome::Accepted(_), settlements) => assert_eq!(
            settlements.first().map(|s| s.disposition.clone()),
            Some(crate::world_report::CommandDisposition::Refused(
                crate::world_report::CommandRejectKind::MigrationRefused
            )),
            "primary null must refuse"
        ),
        other => panic!("primary null must refuse, got {other:?}"),
    }
    assert_eq!(eng.world.workspace.mapping, mapping_before);
    assert_eq!(
        eng.world
            .workspace
            .members
            .get(&WindowId("win-a".to_owned()))
            .map(|state| state.home.output.0.as_str()),
        Some("out-a")
    );
}

#[test]
fn secondary_unknown_sticky_floating_workspace_migrates() {
    use crate::directional::WorkspaceId;
    let mut eng = engine();
    let boot = accepted(
        &mut eng,
        &proved_two_output_report(1, vec![fact("win-b", "out-b", 800)]),
    );
    let ws_b = boot
        .windows
        .iter()
        .find(|row| row.lifetime.0 == "win-b")
        .expect("win-b boot row")
        .workspace
        .clone();
    // Float the secondary workspace, then migrate it off the secondary
    // with a null sticky fact: the floating path shares the same gate.
    let mut float_report = proved_two_output_report(2, vec![fact("win-b", "out-b", 800)]);
    float_report.command_seq = Some(10);
    float_report.command = Some(WorldCommand::SetWorkspaceTiling {
        output: OutputId("out-b".to_owned()),
        workspace: WorkspaceId(ws_b.clone()),
        tiled: false,
    });
    accepted(&mut eng, &float_report);
    let mut unknown = fact("win-b", "out-b", 800);
    unknown.sticky = None;
    let report = migration_command_report(
        3,
        vec![unknown],
        "win-b",
        "out-b",
        crate::directional::Direction::Left,
    );
    match eng.handle_report(&report, &[]) {
        (WorldOutcome::Accepted(_), settlements) => {
            assert!(
                settlements.first().is_some_and(|s| matches!(
                    s.disposition,
                    crate::world_report::CommandDisposition::Executed(_)
                )),
                "floating secondary unknown must migrate: {:?}",
                settlements.first().map(|s| &s.disposition)
            );
            assert!(
                eng.world
                    .workspace
                    .mapping
                    .get("out-a")
                    .is_some_and(|ring| ring.iter().any(|id| id == &ws_b)),
                "floating workspace id lands on the primary ring"
            );
        }
        other => panic!("floating secondary unknown must migrate, got {other:?}"),
    }
}

#[test]
fn secondary_unknown_sticky_minimized_member_migrates_off() {
    // A minimized (hidden-lane) member with a null sticky fact on the
    // proved secondary rides the migration instead of refusing it.
    let mut eng = engine();
    let minimized = |sticky| {
        let mut row = fact("win-b", "out-b", 800);
        row.minimized = Some(true);
        row.rect = None;
        row.sticky = sticky;
        row
    };
    accepted(
        &mut eng,
        &proved_two_output_report(1, vec![minimized(Some(false))]),
    );
    let report = migration_command_report(
        2,
        vec![minimized(None)],
        "win-b",
        "out-b",
        crate::directional::Direction::Left,
    );
    match eng.handle_report(&report, &[]) {
        (WorldOutcome::Accepted(_), settlements) => {
            assert!(
                settlements.first().is_some_and(|s| matches!(
                    s.disposition,
                    crate::world_report::CommandDisposition::Executed(Some(
                        crate::world_report::CommandResult::Migration { .. }
                    ))
                )),
                "minimized secondary unknown must migrate: {:?}",
                settlements.first().map(|s| &s.disposition)
            );
        }
        other => panic!("minimized secondary unknown must migrate, got {other:?}"),
    }
}

#[test]
fn primary_migration_onto_occupied_secondary_round_trips_with_null_members() {
    // Positive round trip onto an occupied secondary whose existing
    // member is null-sticky: migrating the proved primary workspace
    // there is not blocked by the secondary's unknown member. The
    // moved member then reports null on the secondary (allowed, proved
    // secondary) and the workspace migrates back. At the original
    // primary source win-a is explicitly sticky-proven (`Some(false)`).
    let proven_a = |output: &str, x: i32| {
        let mut row = fact("win-a", output, x);
        row.sticky = Some(false);
        row
    };
    let mut eng = engine();
    let boot = accepted(
        &mut eng,
        &proved_two_output_report(1, vec![proven_a("out-a", 0), fact("win-b", "out-b", 800)]),
    );
    let ws_a = boot
        .windows
        .iter()
        .find(|row| row.lifetime.0 == "win-a")
        .expect("win-a boot row")
        .workspace
        .clone();
    let ws_b = boot
        .windows
        .iter()
        .find(|row| row.lifetime.0 == "win-b")
        .expect("win-b boot row")
        .workspace
        .clone();
    // Stage the existing secondary member null-sticky.
    let mut null_b = fact("win-b", "out-b", 800);
    null_b.sticky = None;
    accepted(
        &mut eng,
        &proved_two_output_report(2, vec![proven_a("out-a", 0), null_b.clone()]),
    );
    // Migrate the primary workspace onto the occupied secondary.
    let report = migration_command_report(
        3,
        vec![proven_a("out-a", 0), null_b],
        "win-a",
        "out-a",
        crate::directional::Direction::Right,
    );
    match eng.handle_report(&report, &[]) {
        (WorldOutcome::Accepted(_), settlements) => {
            match settlements.first().map(|s| &s.disposition) {
                Some(crate::world_report::CommandDisposition::Executed(Some(
                    crate::world_report::CommandResult::Migration { members, .. },
                ))) => {
                    assert!(
                        members.iter().any(|m| m.0 == "win-a"),
                        "primary member moves onto the secondary: {members:?}"
                    );
                }
                other => panic!("expected migration onto secondary, got {other:?}"),
            }
        }
        other => panic!("expected accepted migration, got {other:?}"),
    }
    assert!(
        eng.world
            .workspace
            .mapping
            .get("out-b")
            .is_some_and(|ring| ring.iter().any(|id| id == &ws_a)),
        "ws_a lands on the secondary ring: {:?}",
        eng.world.workspace.mapping
    );
    assert_eq!(
        eng.world
            .workspace
            .members
            .get(&WindowId("win-b".to_owned()))
            .map(|state| (
                state.home.output.0.as_str(),
                state.home.workspace.0.as_str()
            )),
        Some(("out-b", ws_b.as_str())),
        "existing secondary member stays homed"
    );
    // Settle/report: the moved member now reports null on the secondary.
    let mut moved_null = fact("win-a", "out-b", 800);
    moved_null.sticky = None;
    let mut existing_null = fact("win-b", "out-b", 900);
    existing_null.sticky = None;
    let settled = accepted(
        &mut eng,
        &proved_two_output_report(4, vec![moved_null.clone(), existing_null]),
    );
    let row_a = settled
        .windows
        .iter()
        .find(|row| row.lifetime.0 == "win-a")
        .expect("win-a settled row");
    assert_eq!(row_a.output.0, "out-b");
    assert_eq!(row_a.workspace, ws_a);
    // Migrate back: source is the secondary, null members allowed there.
    let report = migration_command_report(
        5,
        vec![moved_null, {
            let mut row = fact("win-b", "out-b", 900);
            row.sticky = None;
            row
        }],
        "win-a",
        "out-b",
        crate::directional::Direction::Left,
    );
    let settlements = eng.handle_report(&report, &[]).1;
    match settlements.first().map(|s| &s.disposition) {
        Some(crate::world_report::CommandDisposition::Executed(Some(
            crate::world_report::CommandResult::Migration { members, .. },
        ))) => {
            assert!(
                members.iter().any(|m| m.0 == "win-a"),
                "moved member migrates back: {members:?}"
            );
        }
        other => panic!("expected migration back, got {other:?}"),
    }
    assert!(
        eng.world
            .workspace
            .mapping
            .get("out-a")
            .is_some_and(|ring| ring.iter().any(|id| id == &ws_a)),
        "ws_a returns to the primary ring: {:?}",
        eng.world.workspace.mapping
    );
}
#[test]
fn swap_source_unknown_sticky_secondary_proof_variants() {
    // The shared secondary proof gates the command unknown check:
    // only a null fact reported on a distinct valid non-held secondary
    // under a proved non-held primary (non-host-owned, native sticky)
    // is allowed; every other unknown refuses.
    use crate::directional::WorkspaceId;
    use crate::session::DomainKey;
    let key = DomainKey {
        output: OutputId("out-b".to_owned()),
        workspace: WorkspaceId("ws-1".to_owned()),
    };
    let build = |eng: &mut WorldEngine, output: &str| {
        eng.world.workspace.members.insert(
            WindowId("win-b".to_owned()),
            crate::world_members::MemberState {
                home: key.clone(),
                floating: false,
                minimized: false,
                geometry: None,
            },
        );
        let mut row = fact("win-b", output, 800);
        row.sticky = None;
        eng.world
            .staged
            .facts
            .insert(WindowId("win-b".to_owned()), row);
        eng.world.staged.screens = vec![screen("out-a", 0), screen("out-b", 800)];
        let mut observation = (*eng.world.staged.observation).clone();
        observation.primary_output = Some(OutputId("out-a".to_owned()));
        eng.world.staged.observation = std::sync::Arc::new(observation);
    };
    // Allowed: null on the proved secondary, reported output secondary
    // (the member home latch is not consulted).
    let mut eng = engine();
    build(&mut eng, "out-b");
    assert!(
        !eng.swap_source_unknown_sticky(&key),
        "proved secondary null is allowed"
    );
    // Refused: null reported on the primary itself.
    let mut eng = engine();
    build(&mut eng, "out-a");
    assert!(eng.swap_source_unknown_sticky(&key), "primary null refuses");
    // Refused: null with no reported output.
    let mut eng = engine();
    build(&mut eng, "out-b");
    eng.world
        .staged
        .facts
        .get_mut(&WindowId("win-b".to_owned()))
        .expect("fact")
        .output = None;
    assert!(eng.swap_source_unknown_sticky(&key), "no output refuses");
    // Refused: missing fact entirely, even for a secondary home.
    let mut eng = engine();
    build(&mut eng, "out-b");
    eng.world.staged.facts.clear();
    assert!(eng.swap_source_unknown_sticky(&key), "missing fact refuses");
    // Refused: the secondary output is held in the current report.
    let mut eng = engine();
    build(&mut eng, "out-b");
    eng.world.staged.held_screens = vec![held_screen_row("out-b", 1)];
    assert!(eng.swap_source_unknown_sticky(&key), "held output refuses");
    // Refused: unproved primary (no designation across two screens).
    let mut eng = engine();
    build(&mut eng, "out-b");
    let mut observation = (*eng.world.staged.observation).clone();
    observation.primary_output = None;
    eng.world.staged.observation = std::sync::Arc::new(observation);
    assert!(
        eng.swap_source_unknown_sticky(&key),
        "unproved primary refuses"
    );
    // Refused: the designated primary screen itself is held.
    let mut eng = engine();
    build(&mut eng, "out-b");
    eng.world.staged.held_screens = vec![held_screen_row("out-a", 0)];
    assert!(eng.swap_source_unknown_sticky(&key), "held primary refuses");
    // Refused: host-owned mode never takes the secondary allowance.
    let mut eng = WorldEngine::new_test_bound_with_capabilities(
        "gen-1",
        "adapter-1",
        crate::connection::HostCapabilities {
            host_owned: true,
            native_sticky: true,
            maximize: true,
            ..Default::default()
        },
    )
    .expect("generation");
    build(&mut eng, "out-b");
    assert!(eng.swap_source_unknown_sticky(&key), "host-owned refuses");
    let mark_semantic_sticky = |eng: &mut WorldEngine| {
        let window = WindowId("win-b".to_owned());
        let mut derived = eng.tx_ro(|tx| tx.derived_for(&window));
        derived.sticky = true;
        derived.hold = false;
        derived.excluded = false;
        eng.world.staged.derived.insert(window, derived);
    };
    // Semantic intent alone does not lift a null fact on the primary.
    let mut eng = engine();
    build(&mut eng, "out-a");
    mark_semantic_sticky(&mut eng);
    assert!(
        eng.swap_source_unknown_sticky(&key),
        "semantic sticky null on the primary still refuses, as before"
    );
    // On a proved secondary, the null fact passes the gate but the
    // semantic sticky window stays behind.
    let mut eng = engine();
    build(&mut eng, "out-b");
    mark_semantic_sticky(&mut eng);
    assert!(
        !eng.swap_source_unknown_sticky(&key),
        "proved secondary null passes even with semantic sticky intent"
    );
    assert!(
        eng.tx_ro(|tx| {
            crate::world_transaction::WorldTransaction::swap_source_members(tx, &key)
        })
        .is_empty(),
        "semantic sticky is excluded from movers"
    );
}
/// Boot win-a/win-b on two outputs, then send win-a right: an
/// outstanding Window transfer carries win-a to out-b's current
/// workspace. Returns (win-a home output, home workspace, target
/// output, target workspace).
fn send_win_a_right(engine: &mut WorldEngine) -> (String, String, String, String) {
    let boot = accepted(
        engine,
        &two_output_report(
            1,
            vec![fact("win-a", "out-a", 0), fact("win-b", "out-b", 800)],
        ),
    );
    let home = boot
        .windows
        .iter()
        .find(|row| row.lifetime.0 == "win-a")
        .expect("win-a boot row");
    let (home_out, home_ws) = (home.output.0.clone(), home.workspace.clone());
    let mut report = two_output_report(
        2,
        vec![fact("win-a", "out-a", 0), fact("win-b", "out-b", 800)],
    );
    report.focused_global = "win-a".to_owned();
    report.foreground_known = true;
    report.action_outputs = vec![OutputId("out-a".to_owned()), OutputId("out-b".to_owned())];
    report.command_seq = Some(2);
    report.command = Some(WorldCommand::SendDirectional {
        window: crate::directional::WindowSubject::Window(WindowId("win-a".to_owned())),
        direction: crate::directional::Direction::Right,
        follow: false,
    });
    let sent = accepted(engine, &report);
    let transfer = sent
        .transfers
        .iter()
        .find(|transfer| {
            matches!(&transfer.kind, crate::world_report::TransferKind::Window(w) if w.0 == "win-a")
        })
        .expect("send leaves an outstanding window transfer");
    (
        home_out,
        home_ws,
        transfer.target_output.0.clone(),
        transfer.target_workspace.clone(),
    )
}

#[test]
fn omitted_on_incomplete_inventory_holds_outstanding_transfer() {
    // A window with an outstanding transfer that is omitted from an
    // incomplete inventory (the shape KDE/GNOME/macOS report for an
    // unreadable window: no fact, no held row, inventory_complete
    // false) is treated as held: it keeps its retained home and
    // publishes Hold membership, never Controlled at the transfer
    // target. Complete-inventory omission is proven departure and
    // is unchanged.
    let mut engine = engine();
    let (_home_out, _home_ws, target_out, target_ws) = send_win_a_right(&mut engine);
    let mut omitted = two_output_report(3, vec![fact("win-b", "out-b", 800)]);
    omitted.inventory_complete = false;
    let reply = accepted(&mut engine, &omitted);
    let row = reply
        .windows
        .iter()
        .find(|row| row.lifetime.0 == "win-a")
        .expect("omitted window keeps exactly one row");
    assert!(
        matches!(row.membership_authority, ScopeAuthority::Hold(_)),
        "omitted-on-incomplete window publishes Hold membership, got {:?}",
        row.membership_authority
    );
    assert_eq!(row.output.0, target_out);
    assert_eq!(
        row.workspace, target_ws,
        "retained (committed send) home, with Hold membership"
    );
}

#[test]
fn present_transfer_to_unreadable_target_holds_not_controlled() {
    // The transferred window is present, but its transfer target
    // display is unreadable this report (incomplete screen row): the
    // reply holds that scope, so the window must not publish a
    // Controlled redirect onto it. It falls through to the retained
    // hold at the same target home.
    let mut engine = engine();
    let (_home_out, _home_ws, target_out, target_ws) = send_win_a_right(&mut engine);
    let mut bad_screen = screen("out-b", 800);
    bad_screen.complete = false;
    let report = report_full(
        3,
        3,
        vec![screen("out-a", 0), bad_screen],
        vec![fact("win-a", "out-a", 0), fact("win-b", "out-b", 800)],
        vec![],
        "",
        None,
        None,
    );
    let reply = accepted(&mut engine, &report);
    assert!(scope_hold(&reply, &target_out, &target_ws));
    let row = reply
        .windows
        .iter()
        .find(|row| row.lifetime.0 == "win-a")
        .expect("transferred window row");
    assert!(
        matches!(row.membership_authority, ScopeAuthority::Hold(_)),
        "no Controlled redirect onto an unreadable target, got {:?}",
        row.membership_authority
    );
    assert_eq!(row.output.0, target_out);
    assert_eq!(row.workspace, target_ws, "retained target home, held");
}

#[test]
fn floating_source_transfer_to_unreadable_target_holds_at_target() {
    // Note 1: the mover's source scope is floating (set before the
    // send, so no tiling flip settles the transfer), so the floating
    // lane would emit it at the stale source (Untouched) before the
    // retained-lifetime backstop can home it at the unreadable
    // target. It must skip the floating emission and publish the
    // backstop Hold row at the transfer target, exactly like a
    // tiled source.
    let mut engine = engine();
    let boot = accepted(
        &mut engine,
        &two_output_report(
            1,
            vec![fact("win-a", "out-a", 0), fact("win-b", "out-b", 800)],
        ),
    );
    let home = boot
        .windows
        .iter()
        .find(|row| row.lifetime.0 == "win-a")
        .expect("win-a boot row");
    let (home_out, home_ws) = (home.output.0.clone(), home.workspace.clone());
    let mut float_report = two_output_report(
        2,
        vec![fact("win-a", "out-a", 0), fact("win-b", "out-b", 800)],
    );
    float_report.command_seq = Some(2);
    float_report.command = Some(WorldCommand::SetWorkspaceTiling {
        output: OutputId(home_out),
        workspace: crate::directional::WorkspaceId(home_ws),
        tiled: false,
    });
    accepted(&mut engine, &float_report);
    let mut send_report = two_output_report(
        3,
        vec![fact("win-a", "out-a", 0), fact("win-b", "out-b", 800)],
    );
    send_report.focused_global = "win-a".to_owned();
    send_report.foreground_known = true;
    send_report.action_outputs = vec![OutputId("out-a".to_owned()), OutputId("out-b".to_owned())];
    send_report.command_seq = Some(3);
    send_report.command = Some(WorldCommand::SendDirectional {
        window: crate::directional::WindowSubject::Window(WindowId("win-a".to_owned())),
        direction: crate::directional::Direction::Right,
        follow: false,
    });
    let sent = accepted(&mut engine, &send_report);
    let transfer = sent
        .transfers
        .iter()
        .find(|transfer| {
            matches!(&transfer.kind, crate::world_report::TransferKind::Window(w) if w.0 == "win-a")
        })
        .expect("send from a floating source leaves an outstanding transfer");
    let (target_out, target_ws) = (
        transfer.target_output.0.clone(),
        transfer.target_workspace.clone(),
    );
    let mut bad_screen = screen("out-b", 800);
    bad_screen.complete = false;
    let report = report_full(
        4,
        4,
        vec![screen("out-a", 0), bad_screen],
        vec![fact("win-a", "out-a", 0), fact("win-b", "out-b", 800)],
        vec![],
        "",
        None,
        None,
    );
    let reply = accepted(&mut engine, &report);
    assert!(scope_hold(&reply, &target_out, &target_ws));
    let row = reply
        .windows
        .iter()
        .find(|row| row.lifetime.0 == "win-a")
        .expect("floating-source mover keeps exactly one row");
    assert!(
        matches!(row.membership_authority, ScopeAuthority::Hold(_)),
        "floating-source mover to an unreadable target holds, got {:?} at {} {}",
        row.membership_authority,
        row.output.0,
        row.workspace
    );
    assert_eq!(row.output.0, target_out);
    assert_eq!(row.workspace, target_ws, "retained target home, held");
}

#[test]
fn present_window_transfer_not_stalled_by_incomplete_inventory() {
    // The same incomplete inventory with the transferred window
    // present (another window omitted) must not stall the ordinary
    // transfer: the redirect row stays Controlled at the target.
    let mut engine = engine();
    let (_home_out, _home_ws, target_out, target_ws) = send_win_a_right(&mut engine);
    let mut gapped = two_output_report(
        3,
        vec![fact("win-a", "out-a", 0), fact("win-b", "out-b", 800)],
    );
    gapped.inventory_complete = false;
    let reply = accepted(&mut engine, &gapped);
    let row = reply
        .windows
        .iter()
        .find(|row| row.lifetime.0 == "win-a")
        .expect("present transferred window row");
    assert_eq!(
        row.membership_authority,
        ScopeAuthority::Controlled,
        "present window keeps Controlled membership on an incomplete inventory"
    );
    assert_eq!(row.output.0, target_out);
    assert_eq!(row.workspace, target_ws);
    assert!(
        reply.transfers.iter().any(|transfer| {
            !transfer.held
                && matches!(&transfer.kind, crate::world_report::TransferKind::Window(w) if w.0 == "win-a")
        }),
        "ordinary transfer is not held by the gapped inventory: {:?}",
        reply.transfers
    );
}

fn mode_engine(mode_token: &str) -> WorldEngine {
    WorldEngine::new_test_bound_with_initial_settings(
        "gen-1",
        "adapter-1",
        crate::connection::HostCapabilities {
            native_sticky: true,
            maximize: true,
            ..Default::default()
        },
        vec![(
            "mode".to_owned(),
            crate::connection::RawSettingValue::String(mode_token.to_owned()),
        )],
    )
    .expect("generation")
}

fn panel(output: &str, x: i32, identity_of: &str) -> crate::world_report::ScreenReport {
    let mut screen = screen(output, x);
    screen.identity = crate::world_report::OutputIdentity {
        manufacturer: Some("Synthetic Panels".to_owned()),
        model: Some("Panel-27".to_owned()),
        serial: Some(format!("serial-{identity_of}")),
        connector: Some(format!("conn-{identity_of}")),
    };
    screen
}

#[test]
fn zero_screen_output_facts_protect_mapping_then_retire_on_return() {
    // F2 private-state proof: facts for rings still in the mapping
    // survive a genuine zero-screen report, transfer protection to
    // the displaced rule on the replacement report, and retire for
    // the old handles once the physical panels return renamed.
    let mut engine = mode_engine("per-output-local");
    let boot = report_full(
        1,
        1,
        vec![panel("out-a", 0, "out-a"), panel("out-b", 800, "out-b")],
        vec![fact("win-a", "out-a", 0), fact("win-b", "out-b", 800)],
        Vec::new(),
        "",
        None,
        None,
    );
    accepted(&mut engine, &boot);
    let facts = &engine.world.workspace.output_facts;
    assert!(facts.contains_key("out-a") && facts.contains_key("out-b"));

    let zero = report_full(
        2,
        2,
        Vec::new(),
        vec![fact("win-a", "out-a", 0), fact("win-b", "out-b", 800)],
        Vec::new(),
        "",
        None,
        None,
    );
    assert!(zero.inventory_complete);
    accepted(&mut engine, &zero);
    let facts = &engine.world.workspace.output_facts;
    assert!(
        facts.contains_key("out-a") && facts.contains_key("out-b"),
        "zero-screen protects mapping outputs' facts: {:?}",
        facts.keys().collect::<Vec<_>>()
    );

    let replacement = report_full(
        3,
        3,
        vec![panel("out-c", 1600, "out-c")],
        vec![fact("win-a", "out-c", 1600), fact("win-b", "out-c", 1600)],
        Vec::new(),
        "",
        None,
        None,
    );
    accepted(&mut engine, &replacement);
    assert!(
        engine.world.workspace.displaced.contains_key("out-a")
            && engine.world.workspace.displaced.contains_key("out-b"),
        "replacement-only report displaces both lost origins"
    );

    let returned = report_full(
        4,
        4,
        vec![
            panel("out-a2", 0, "out-a"),
            panel("out-c", 1600, "out-c"),
            panel("out-b2", 800, "out-b"),
        ],
        vec![fact("win-a", "out-a2", 0), fact("win-b", "out-b2", 800)],
        Vec::new(),
        "",
        None,
        None,
    );
    accepted(&mut engine, &returned);
    let facts = &engine.world.workspace.output_facts;
    assert!(
        !facts.contains_key("out-a") && !facts.contains_key("out-b"),
        "old-handle facts retire after the renamed physical return: {:?}",
        facts.keys().collect::<Vec<_>>()
    );
    assert!(
        facts.contains_key("out-a2") && facts.contains_key("out-b2") && facts.contains_key("out-c"),
        "live handles keep facts: {:?}",
        facts.keys().collect::<Vec<_>>()
    );
}

fn held_screen_row(output: &str, ordinal: usize) -> HeldScreenRow {
    HeldScreenRow {
        output: OutputId(output.to_owned()),
        ordinal,
        diagnostic: RowDiagnostic {
            scope: AuthorityScope::Output(OutputId(output.to_owned())),
            row: RowDiagnosticLane::Screen,
            id: Some(output.to_owned()),
            kind: RowDiagnosticKind::Unreadable,
        },
    }
}

// A readable survivor (out-a) plus a held second output (out-b) in
// an incomplete inventory proves nothing about out-b windows:
// listed win-b and unlisted win-c keep their lifetime homes in
// every mode. The complete-absence control (both screens live,
// inventory complete, both windows absent) still retires them.
fn assert_held_output_retention(mode: &str) {
    let mut engine = mode_engine(mode);
    accepted(
        &mut engine,
        &report_full(
            1,
            1,
            vec![screen("out-a", 0), screen("out-b", 800)],
            vec![
                fact("win-a", "out-a", 0),
                fact("win-b", "out-b", 800),
                fact("win-c", "out-b", 840),
            ],
            Vec::new(),
            "",
            None,
            None,
        ),
    );
    let home_b = engine
        .world
        .workspace
        .members
        .get(&WindowId("win-b".to_owned()))
        .expect("win-b member at boot")
        .home
        .clone();
    let home_c = engine
        .world
        .workspace
        .members
        .get(&WindowId("win-c".to_owned()))
        .expect("win-c member at boot")
        .home
        .clone();

    let mut gap = report_full(
        2,
        2,
        vec![screen("out-a", 0)],
        vec![fact("win-a", "out-a", 0), fact("win-b", "out-b", 800)],
        Vec::new(),
        "",
        None,
        None,
    );
    gap.held_screens = vec![held_screen_row("out-b", 0)];
    gap.inventory_complete = false;
    accepted(&mut engine, &gap);
    for (window, home) in [("win-b", &home_b), ("win-c", &home_c)] {
        let member = engine
            .world
            .workspace
            .members
            .get(&WindowId(window.to_owned()));
        assert_eq!(
            member.map(|state| &state.home),
            Some(home),
            "{mode}: {window} lifetime retained across incomplete held-output report"
        );
    }

    let control = report_full(
        3,
        3,
        vec![screen("out-a", 0), screen("out-b", 800)],
        vec![fact("win-a", "out-a", 0)],
        Vec::new(),
        "",
        None,
        None,
    );
    accepted(&mut engine, &control);
    for window in ["win-b", "win-c"] {
        assert!(
            !engine
                .world
                .workspace
                .members
                .contains_key(&WindowId(window.to_owned())),
            "{mode}: {window} retired on complete absence"
        );
    }
}

#[test]
fn incomplete_held_output_shared_retains_listed_and_unlisted() {
    assert_held_output_retention("shared");
}

#[test]
fn incomplete_held_output_per_output_local_retains_listed_and_unlisted() {
    assert_held_output_retention("per-output-local");
}

#[test]
fn incomplete_held_output_global_unique_retains_listed_and_unlisted() {
    assert_held_output_retention("global-unique");
}

#[test]
fn shared_zero_screen_complete_drops_absent_lifetime_incomplete_retains() {
    // F5 in Shared mode, read directly: a complete zero-screen report
    // drops absent members; an incomplete one retains them.
    for complete in [true, false] {
        let mut engine = mode_engine("shared");
        let boot = report_full(
            1,
            1,
            vec![screen("out-a", 0), screen("out-b", 800)],
            vec![fact("win-a", "out-a", 0), fact("win-b", "out-b", 800)],
            Vec::new(),
            "",
            None,
            None,
        );
        accepted(&mut engine, &boot);
        assert!(
            engine
                .world
                .workspace
                .members
                .contains_key(&WindowId("win-b".to_owned()))
        );
        let mut zero = report_full(2, 2, Vec::new(), Vec::new(), Vec::new(), "", None, None);
        zero.inventory_complete = complete;
        accepted(&mut engine, &zero);
        let retained = engine
            .world
            .workspace
            .members
            .contains_key(&WindowId("win-b".to_owned()))
            && engine
                .world
                .workspace
                .members
                .contains_key(&WindowId("win-a".to_owned()));
        assert_eq!(
            retained, !complete,
            "shared zero-screen complete={complete}: absent lifetime retained={retained}"
        );
    }
}
