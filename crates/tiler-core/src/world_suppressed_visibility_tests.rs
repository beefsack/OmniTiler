//! Project-owned suppressed (parked) exceptions through full reports:
//! hide/reveal geometry and focus exactness, close/departure pruning,
//! held and minimised lanes, workspace migration carry, the visible
//! newcomer sweep guard, and maximised/fullscreen/born-fullscreen
//! overlay parking. Helpers come from the parent visibility module;
//! round-1 suppressed-float tests and their round-2 regressions live
//! here so the parent module keeps its pre-existing scope.

use super::*;

fn hide_fact(fact: &mut WindowFact) {
    suppressed(fact);
    fact.host_hidden = Some(true);
}

fn focus_target(reply: &crate::world_report::WorldReplyV4) -> Option<String> {
    reply
        .focus_request
        .as_ref()
        .and_then(|f| f.target.window_id())
        .map(|w| w.0.clone())
}

fn float_fact(window: &str, frame: crate::geometry::Rect) -> WindowFact {
    let mut fact = sfact(window, "out-a", frame.x);
    fact.rect = Some(frame);
    fact
}

fn toggle_float(
    engine: &mut WorldEngine,
    seq: u64,
    window: &str,
    frame: Option<crate::geometry::Rect>,
    facts: Vec<WindowFact>,
    focused: &str,
) -> crate::world_report::WorldReplyV4 {
    accepted(
        engine,
        &report(
            seq,
            facts,
            Some(seq),
            Some(WorldCommand::Operation(
                crate::boundary::CoreCommand::ToggleFloat {
                    window: crate::directional::WindowSubject::Window(WindowId(window.to_owned())),
                    float_rect: frame,
                },
            )),
            focused,
        ),
    )
}

fn select_numbered(
    engine: &mut WorldEngine,
    seq: u64,
    index: u8,
    facts: Vec<WindowFact>,
) -> crate::world_report::WorldReplyV4 {
    accepted(
        engine,
        &report(
            seq,
            facts,
            Some(seq),
            Some(WorldCommand::SelectNumbered {
                output: Some(OutputId("out-a".to_owned())),
                index,
            }),
            "",
        ),
    )
}

/// Two settled plain floats on the home workspace, then the workspace is
/// hidden by project-owned suppression: while hidden neither float
/// publishes a frame target and a directional command grants nothing;
/// on reveal both live geometries are exact again and directional
/// focus between the floats works from the preserved geometry.
#[test]
fn suppressed_floats_keep_live_geometry_and_directional_restore() {
    let frame1 = rect(100, 100, 200, 150);
    let frame2 = rect(300, 100, 200, 150);
    let facts = || vec![float_fact("w1", frame1), float_fact("w2", frame2)];
    let mut engine = engine_with_caps(caps_both());
    let _ = plain(
        &mut engine,
        1,
        vec![sfact("w1", "out-a", 0), sfact("w2", "out-a", 100)],
        "w1",
    );
    let _ = toggle_float(&mut engine, 2, "w1", Some(frame1), facts(), "w1");
    let _ = toggle_float(&mut engine, 3, "w2", Some(frame2), facts(), "w1");
    let settled = plain(&mut engine, 4, facts(), "w1");
    assert_eq!(row(&settled, "w1").effective_frame, Some(frame1));
    assert_eq!(row(&settled, "w2").effective_frame, Some(frame2));
    assert!(row(&settled, "w1").frame_operation.is_none());
    assert!(row(&settled, "w2").frame_operation.is_none());

    let _ = select_numbered(&mut engine, 5, 2, facts());
    let hidden = || {
        let mut v = facts();
        for f in &mut v {
            hide_fact(f);
        }
        v
    };
    for seq in [6, 7] {
        let hidden_reply = plain(&mut engine, seq, hidden(), "");
        for win in ["w1", "w2"] {
            let r = row(&hidden_reply, win);
            assert_eq!(
                r.effective_frame, None,
                "{win} publishes no frame target while suppressed"
            );
            assert_eq!(
                r.frame_operation, None,
                "{win} publishes no frame operation while suppressed"
            );
            assert_eq!(
                r.allocation, None,
                "{win} publishes no live allocation while suppressed"
            );
        }
        assert_eq!(
            focus_target(&hidden_reply),
            None,
            "no focus arrival while suppressed"
        );
    }
    let dir_hidden = accepted(
        &mut engine,
        &report(
            8,
            hidden(),
            Some(8),
            Some(WorldCommand::FocusDirectional {
                window: crate::world_report::FocusDirectionalSubject::Window(WindowId(
                    "w1".to_owned(),
                )),
                direction: crate::directional::Direction::Right,
            }),
            "",
        ),
    );
    assert_eq!(
        focus_target(&dir_hidden),
        None,
        "directional grants nothing while suppressed"
    );

    let back = select_numbered(&mut engine, 9, 1, facts());
    assert_eq!(
        row(&back, "w1").effective_frame,
        Some(frame1),
        "w1 geometry preserved across hide/reveal"
    );
    assert_eq!(
        row(&back, "w2").effective_frame,
        Some(frame2),
        "w2 geometry preserved across hide/reveal"
    );
    assert!(row(&back, "w1").floating && row(&back, "w2").floating);
    assert_eq!(
        row(&back, "w1").frame_operation,
        None,
        "reveal is no fresh admission: no frame op"
    );
    assert_eq!(row(&back, "w2").frame_operation, None);

    let dir = accepted(
        &mut engine,
        &report(
            10,
            facts(),
            Some(10),
            Some(WorldCommand::FocusDirectional {
                window: crate::world_report::FocusDirectionalSubject::Window(WindowId(
                    "w1".to_owned(),
                )),
                direction: crate::directional::Direction::Right,
            }),
            "w1",
        ),
    );
    assert_eq!(
        focus_target(&dir).as_deref(),
        Some("w2"),
        "directional restore uses preserved geometry"
    );
}

#[test]
fn constrained_directional_move_restores_revealed_float_base() {
    use crate::directional::{Direction, SameAxisMove, WindowSubject};

    let base = rect(100, 100, 200, 150);
    let area = rect(0, 0, 800, 600);
    let mut engine = engine_with_caps(HostCapabilities {
        maximize: false,
        ..caps_both()
    });
    let fact_at = |frame| {
        let mut fact = float_fact("w1", frame);
        fact.maximized = None;
        fact
    };
    let _ = plain(&mut engine, 1, vec![fact_at(base)], "w1");
    let _ = toggle_float(&mut engine, 2, "w1", Some(base), vec![fact_at(base)], "w1");
    let _ = plain(&mut engine, 3, vec![fact_at(base)], "w1");

    let _ = select_numbered(&mut engine, 4, 2, vec![fact_at(base)]);
    let mut hidden = fact_at(base);
    hide_fact(&mut hidden);
    let parked = plain(&mut engine, 5, vec![hidden], "");
    assert_eq!(row(&parked, "w1").effective_frame, None);
    let _ = select_numbered(&mut engine, 6, 1, vec![fact_at(base)]);
    let subject = || WindowSubject::Window(WindowId("w1".to_owned()));
    let composed = accepted(
        &mut engine,
        &report(
            7,
            vec![fact_at(base)],
            Some(7),
            Some(WorldCommand::ToggleMaximize { window: subject() }),
            "w1",
        ),
    );
    assert_eq!(row(&composed, "w1").effective_frame, Some(area));

    let mut constrained = fact_at(area);
    constrained.hints = Some(crate::size_hints::WindowSizeHints {
        min_w: Some(10_000),
        min_h: None,
        max_w: None,
        max_h: None,
    });
    let restored = accepted(
        &mut engine,
        &report(
            8,
            vec![constrained],
            Some(8),
            Some(WorldCommand::MoveDirectional {
                window: subject(),
                direction: Direction::Right,
                same_axis: SameAxisMove::default(),
            }),
            "w1",
        ),
    );
    assert_eq!(row(&restored, "w1").effective_frame, Some(base));
    assert_eq!(
        row(&restored, "w1").frame_operation.as_deref(),
        Some("op-8")
    );
}

/// A dialog first observed while project-owned suppression hides it is
/// not given synthesised retained membership: it stays on the hidden
/// lane until it can receive ordinary admission on reveal.
#[test]
fn never_admitted_hidden_dialog_is_new_on_reveal() {
    let mut engine = engine_with_caps(caps_both());
    let _ = plain(&mut engine, 1, vec![sfact("editor", "out-a", 0)], "editor");
    let mut dialog = sfact("print", "out-a", 100);
    transient(&mut dialog, "editor");
    let mut hidden_dialog = dialog.clone();
    hide_fact(&mut hidden_dialog);
    let mut hidden_editor = sfact("editor", "out-a", 0);
    hide_fact(&mut hidden_editor);
    let intro = plain(&mut engine, 2, vec![hidden_editor, hidden_dialog], "");
    let r = row(&intro, "print");
    assert!(
        !r.floating,
        "never-admitted hidden dialog is not synthesised into a float"
    );
    assert_eq!(
        r.effective_frame, None,
        "never-admitted hidden dialog has no frame target"
    );
    assert_eq!(r.frame_operation, None);
    assert_ne!(
        focus_target(&intro).as_deref(),
        Some("print"),
        "no arrival for the hidden newcomer"
    );

    let revealed = plain(
        &mut engine,
        3,
        vec![sfact("editor", "out-a", 0), dialog],
        "editor",
    );
    assert!(
        row(&revealed, "print").floating,
        "dialog admits as floating on reveal"
    );
    assert_eq!(
        row(&revealed, "print").workspace,
        row(&revealed, "editor").workspace
    );
    assert_eq!(focus_target(&revealed).as_deref(), Some("print"));
}

/// Explicitly closing a suppressed float prunes its retained record:
/// the same window id reused afterwards is a fresh tiled admission,
/// not the closed float resurrected with its old geometry.
#[test]
fn suppressed_float_close_prunes_and_id_reuse_is_fresh() {
    let frame = rect(300, 200, 200, 150);
    let mut engine = engine_with_caps(caps_both());
    let _ = plain(
        &mut engine,
        1,
        vec![sfact("w1", "out-a", 0), sfact("w2", "out-a", 100)],
        "w1",
    );
    let _ = toggle_float(
        &mut engine,
        2,
        "w2",
        Some(frame),
        vec![sfact("w1", "out-a", 0), float_fact("w2", frame)],
        "w1",
    );
    let _ = plain(
        &mut engine,
        3,
        vec![sfact("w1", "out-a", 0), float_fact("w2", frame)],
        "w1",
    );
    let _ = select_numbered(
        &mut engine,
        4,
        2,
        vec![sfact("w1", "out-a", 0), float_fact("w2", frame)],
    );
    let mut hidden_w1 = sfact("w1", "out-a", 0);
    hide_fact(&mut hidden_w1);
    let mut hidden_w2 = float_fact("w2", frame);
    hide_fact(&mut hidden_w2);
    let _ = plain(&mut engine, 5, vec![hidden_w1.clone(), hidden_w2], "");

    let mut close_report = report(6, vec![hidden_w1], None, None, "");
    close_report.closed = vec![WindowId("w2".to_owned())];
    let closed = accepted(&mut engine, &close_report);
    assert!(
        closed.windows.iter().all(|r| r.lifetime.0 != "w2"),
        "closed suppressed float publishes no row"
    );

    let reuse = plain(
        &mut engine,
        7,
        vec![sfact("w1", "out-a", 0), sfact("w2", "out-a", 100)],
        "w1",
    );
    let r = row(&reuse, "w2");
    assert!(
        !r.floating,
        "reused id is a fresh tiled admission, not the pruned float"
    );
    assert_eq!(
        r.effective_frame, r.allocation,
        "reused id tiles on the viewed workspace"
    );
    assert_ne!(
        r.effective_frame,
        Some(frame),
        "closed float geometry is not resurrected"
    );
}

/// A fresh generation bootstraps quietly: no suppressed membership is
/// persisted, so a booting dialog receives no automatic focus arrival.
#[test]
fn restart_bootstrap_is_quiet_without_persisted_suppression() {
    let mut engine = engine_with_caps(caps_both());
    let mut dialog = sfact("print", "out-a", 100);
    transient(&mut dialog, "editor");
    let boot = plain(
        &mut engine,
        1,
        vec![sfact("editor", "out-a", 0), dialog],
        "editor",
    );
    assert_eq!(boot.focus_request, None, "quiet bootstrap mints no focus");
    assert!(row(&boot, "print").floating);
}

/// A real user minimise of a float stays on the minimise lane (held
/// row, no frame target), never the project-suppression lane, and the
/// restore brings the float back with its live geometry.
#[test]
fn user_minimised_float_stays_on_minimise_path() {
    let frame = rect(300, 200, 200, 150);
    let mut engine = engine_with_caps(caps_both());
    let _ = plain(
        &mut engine,
        1,
        vec![sfact("w1", "out-a", 0), sfact("w2", "out-a", 100)],
        "w1",
    );
    let _ = toggle_float(
        &mut engine,
        2,
        "w2",
        Some(frame),
        vec![sfact("w1", "out-a", 0), float_fact("w2", frame)],
        "w1",
    );
    let _ = plain(
        &mut engine,
        3,
        vec![sfact("w1", "out-a", 0), float_fact("w2", frame)],
        "w1",
    );

    let mut minimised = float_fact("w2", frame);
    minimised.minimized = Some(true);
    minimised.visibility.visible = Some(false);
    minimised.visibility.suppression_owned = Some(false);
    minimised.host_hidden = Some(false);
    let min_reply = plain(
        &mut engine,
        4,
        vec![sfact("w1", "out-a", 0), minimised],
        "w1",
    );
    let r = row(&min_reply, "w2");
    assert!(
        !r.floating,
        "user-minimised float is not a live/suppressed float row"
    );
    assert_eq!(r.effective_frame, None);
    assert_eq!(r.frame_operation, None);
    assert_eq!(
        r.frame_authority,
        ScopeAuthority::Hold(crate::world_report::HoldReason::Minimized)
    );

    let restored = plain(
        &mut engine,
        5,
        vec![sfact("w1", "out-a", 0), float_fact("w2", frame)],
        "w1",
    );
    assert!(row(&restored, "w2").floating, "restore returns the float");
    // The restored float's retained geometry is live again: unfloat and
    // refloat without a rect and the core reuses the pre-minimise frame.
    let _ = toggle_float(
        &mut engine,
        6,
        "w2",
        None,
        vec![sfact("w1", "out-a", 0), float_fact("w2", frame)],
        "w1",
    );
    let refloated = toggle_float(
        &mut engine,
        7,
        "w2",
        None,
        vec![sfact("w1", "out-a", 0), float_fact("w2", frame)],
        "w1",
    );
    assert_eq!(
        row(&refloated, "w2").effective_frame,
        Some(frame),
        "restore preserves live geometry"
    );
}

/// Visibility isolation on the viewed workspace: while a dialog is
/// suppressed on the hidden home workspace it is neither a
/// directional target nor the close survivor for the viewed window.
#[test]
fn suppressed_dialog_is_not_directional_or_close_survivor() {
    let mut engine = engine_with_caps(caps_both());
    let mut dialog = sfact("print", "out-a", 100);
    transient(&mut dialog, "editor");
    let boot_facts = || {
        vec![
            sfact("editor", "out-a", 0),
            dialog.clone(),
            sfact("w3", "out-a", 200),
        ]
    };
    let boot = plain(&mut engine, 1, boot_facts(), "editor");
    let ring = ring_ids(&boot, "out-a");
    let away = ring[1].clone();
    let _ = send(&mut engine, 2, "w3", &away, boot_facts());
    let mut hidden_editor = sfact("editor", "out-a", 0);
    hide_fact(&mut hidden_editor);
    let mut hidden_dialog = dialog.clone();
    hide_fact(&mut hidden_dialog);
    let hidden_facts = || {
        vec![
            hidden_editor.clone(),
            hidden_dialog.clone(),
            sfact("w3", "out-a", 200),
        ]
    };
    let _ = plain(&mut engine, 3, hidden_facts(), "w3");

    let dir = accepted(
        &mut engine,
        &report(
            4,
            hidden_facts(),
            Some(4),
            Some(WorldCommand::FocusDirectional {
                window: crate::world_report::FocusDirectionalSubject::Window(WindowId(
                    "w3".to_owned(),
                )),
                direction: crate::directional::Direction::Left,
            }),
            "w3",
        ),
    );
    assert_ne!(
        focus_target(&dir).as_deref(),
        Some("print"),
        "suppressed dialog is no directional target"
    );

    let mut close_report = report(
        5,
        vec![hidden_editor.clone(), hidden_dialog.clone()],
        None,
        None,
        "w3",
    );
    close_report.closed = vec![WindowId("w3".to_owned())];
    let closed = accepted(&mut engine, &close_report);
    assert_ne!(
        focus_target(&closed).as_deref(),
        Some("print"),
        "suppressed dialog is no close survivor"
    );
}

#[test]
fn minimising_foreground_skips_suppressed_float_on_the_same_workspace() {
    let mut engine = engine_with_caps(caps_both());
    let mut foreground = sfact("w1", "out-a", 0);
    let base = rect(100, 100, 200, 150);
    let mut float = float_fact("w2", base);
    let survivor = sfact("w3", "out-a", 200);
    let facts = || vec![foreground.clone(), float.clone(), survivor.clone()];
    let _ = plain(&mut engine, 1, facts(), "w3");
    let _ = toggle_float(&mut engine, 2, "w2", Some(base), facts(), "w2");
    let settled = plain(&mut engine, 3, facts(), "w2");
    assert_eq!(row(&settled, "w2").effective_frame, Some(base));
    let _ = select_numbered(&mut engine, 4, 2, facts());
    hide_fact(&mut float);
    let mut hidden_foreground = foreground.clone();
    hide_fact(&mut hidden_foreground);
    let mut hidden_survivor = survivor.clone();
    hide_fact(&mut hidden_survivor);
    let _ = plain(
        &mut engine,
        5,
        vec![hidden_foreground, float.clone(), hidden_survivor],
        "",
    );
    let _ = select_numbered(
        &mut engine,
        6,
        1,
        vec![foreground.clone(), float.clone(), survivor.clone()],
    );
    let before_minimise = plain(
        &mut engine,
        7,
        vec![foreground.clone(), float.clone(), survivor.clone()],
        "w1",
    );
    assert_eq!(
        row(&before_minimise, "w2").workspace,
        row(&before_minimise, "w1").workspace
    );
    assert_eq!(row(&before_minimise, "w2").effective_frame, None);
    assert!(
        engine
            .world
            .layout
            .all_suppressed_exception_windows()
            .any(|id| id.0 == "w2")
    );

    as_minimized(&mut foreground);
    let after = plain(&mut engine, 8, vec![foreground, float, survivor], "w1");
    assert_eq!(focus_target(&after).as_deref(), Some("w3"));
}

/// Held/unreadable facts about a suppressed float authorise nothing:
/// no focus arrival and no frame operation publish for it, and the
/// retained float survives to reveal with its geometry intact.
#[test]
fn held_suppressed_float_publishes_no_arrival_or_writes() {
    let frame = rect(300, 200, 200, 150);
    let mut engine = engine_with_caps(caps_both());
    let _ = plain(
        &mut engine,
        1,
        vec![sfact("w1", "out-a", 0), sfact("w2", "out-a", 100)],
        "w1",
    );
    let _ = toggle_float(
        &mut engine,
        2,
        "w2",
        Some(frame),
        vec![sfact("w1", "out-a", 0), float_fact("w2", frame)],
        "w1",
    );
    let _ = plain(
        &mut engine,
        3,
        vec![sfact("w1", "out-a", 0), float_fact("w2", frame)],
        "w1",
    );
    let _ = select_numbered(
        &mut engine,
        4,
        2,
        vec![sfact("w1", "out-a", 0), float_fact("w2", frame)],
    );
    let mut hidden_w1 = sfact("w1", "out-a", 0);
    hide_fact(&mut hidden_w1);
    let mut hidden_w2 = float_fact("w2", frame);
    hide_fact(&mut hidden_w2);
    let _ = plain(&mut engine, 5, vec![hidden_w1.clone(), hidden_w2], "");

    let mut held_report = report(6, vec![hidden_w1.clone()], None, None, "");
    held_report.held_windows = vec![HeldWindowRow {
        window: WindowId("w2".to_owned()),
        ordinal: 1,
        output: Some(OutputId("out-a".to_owned())),
        has_native_workspace: false,
        diagnostic: None,
        kind: RowDiagnosticKind::Unreadable,
    }];
    let held = accepted(&mut engine, &held_report);
    assert_eq!(
        focus_target(&held),
        None,
        "held facts mint no focus arrival"
    );
    let held_row = held.windows.iter().find(|r| r.lifetime.0 == "w2");
    if let Some(r) = held_row {
        assert_eq!(
            r.frame_operation, None,
            "held float publishes no frame write"
        );
        assert_ne!(
            r.effective_frame,
            Some(frame),
            "held float publishes no live frame target"
        );
    }

    let back = select_numbered(
        &mut engine,
        7,
        1,
        vec![sfact("w1", "out-a", 0), float_fact("w2", frame)],
    );
    assert!(row(&back, "w2").floating, "float survives the held report");
    assert_eq!(
        row(&back, "w2").effective_frame,
        Some(frame),
        "geometry preserved across the held report"
    );
}

/// Display unplug: a whole-workspace migration carries a suppressed
/// float to the surviving output (no partial-observation refusal);
/// after reveal there the float keeps its geometry and takes focus.
#[test]
fn explicit_workspace_migration_carries_suppressed_float_through_reveal() {
    let frame = rect(900, 200, 200, 150);
    let mut engine = engine_with_caps(caps_both());
    let boot = plain(
        &mut engine,
        1,
        vec![
            sfact("editor", "out-a", 0),
            sfact("print", "out-a", 100),
            sfact("cal", "out-a", 200),
        ],
        "cal",
    );
    let away = ring_ids(&boot, "out-a")[1].clone();
    let give = |stage: &str| -> Vec<WindowFact> {
        match stage {
            "home" => vec![
                sfact("editor", "out-a", 0),
                float_fact("print", rect(100, 200, 200, 150)),
                sfact("cal", "out-a", 200),
            ],
            "away" => vec![
                sfact("editor", "out-a", 0),
                float_fact("print", rect(100, 200, 200, 150)),
                sfact("cal", "out-a", 200),
            ],
            _ => vec![
                sfact("editor", "out-b", 800),
                float_fact("print", frame),
                sfact("cal", "out-a", 200),
            ],
        }
    };
    let _ = toggle_float(
        &mut engine,
        2,
        "print",
        Some(rect(100, 200, 200, 150)),
        give("home"),
        "cal",
    );
    let _ = accepted(
        &mut engine,
        &report(
            3,
            give("home"),
            Some(3),
            Some(WorldCommand::Focus {
                window: crate::directional::WindowSubject::Window(WindowId("print".to_owned())),
            }),
            "cal",
        ),
    );
    let sent = send(&mut engine, 4, "print", &away, give("away"));
    assert_eq!(
        row(&sent, "print").workspace,
        away,
        "float sends to the away workspace"
    );
    let _cal = plain(&mut engine, 5, give("away"), "cal");

    let mut hidden_editor = sfact("editor", "out-a", 0);
    hide_fact(&mut hidden_editor);
    let mut hidden_print = float_fact("print", rect(100, 200, 200, 150));
    hide_fact(&mut hidden_print);
    let hidden_facts = || {
        vec![
            hidden_editor.clone(),
            hidden_print.clone(),
            sfact("cal", "out-a", 200),
        ]
    };
    let _ = plain(&mut engine, 6, hidden_facts(), "cal");

    let mut mig = report(
        7,
        hidden_facts(),
        Some(7),
        Some(WorldCommand::MigrateWorkspace {
            source_output: OutputId("out-a".to_owned()),
            target_output: OutputId("out-b".to_owned()),
            workspace: WorkspaceId(away.clone()),
        }),
        "cal",
    );
    mig.screens.push(screen("out-b", 800));
    let (outcome, dispositions) = engine.handle_report(&mig, &[]);
    let migrated = match outcome {
        WorldOutcome::Accepted(reply) => reply,
        other => panic!("unplug migration must not refuse on the suppressed float, got {other:?}"),
    };
    assert!(
        dispositions.iter().any(|d| matches!(
            &d.disposition,
            crate::world_report::CommandDisposition::Executed(_)
        )),
        "migration executed: {dispositions:?}"
    );
    assert_eq!(
        row(&migrated, "print").output.0,
        "out-b",
        "suppressed float carried to the surviving output"
    );
    assert_eq!(row(&migrated, "print").workspace, away);

    let mut reveal_report = report(8, give("out-b"), None, None, "cal");
    reveal_report.screens.push(screen("out-b", 800));
    let revealed = accepted(&mut engine, &reveal_report);
    let r = row(&revealed, "print");
    assert_eq!(r.output.0, "out-b");
    assert!(r.floating, "float reveals as floating on the new output");
    assert_eq!(
        r.effective_frame,
        Some(rect(100, 200, 200, 150)),
        "float geometry carried verbatim across unplug"
    );
    assert_eq!(
        r.frame_operation, None,
        "reveal after unplug is no fresh admission"
    );

    let mut focus_report = report(
        9,
        give("out-b"),
        Some(9),
        Some(WorldCommand::Focus {
            window: crate::directional::WindowSubject::Window(WindowId("print".to_owned())),
        }),
        "cal",
    );
    focus_report.screens.push(screen("out-b", 800));
    let focused = accepted(&mut engine, &focus_report);
    assert_eq!(
        focus_target(&focused).as_deref(),
        Some("print"),
        "carried float takes focus on the new output"
    );
}

/// Boot with settled floats w1/w2 on home, switched away and suppressed
/// (parked). Returns the engine and w1's frame.
fn parked_float_boot() -> (WorldEngine, crate::geometry::Rect) {
    let frame = rect(100, 100, 200, 150);
    let facts = || {
        vec![
            float_fact("w1", frame),
            float_fact("w2", rect(300, 100, 200, 150)),
        ]
    };
    let mut engine = engine_with_caps(caps_both());
    let _ = plain(
        &mut engine,
        1,
        vec![sfact("w1", "out-a", 0), sfact("w2", "out-a", 100)],
        "w1",
    );
    let _ = toggle_float(&mut engine, 2, "w1", Some(frame), facts(), "w1");
    let _ = toggle_float(
        &mut engine,
        3,
        "w2",
        Some(rect(300, 100, 200, 150)),
        facts(),
        "w1",
    );
    let _ = plain(&mut engine, 4, facts(), "w1");
    let _ = select_numbered(&mut engine, 5, 2, facts());
    let mut hidden = facts();
    for f in &mut hidden {
        hide_fact(f);
    }
    let _ = plain(&mut engine, 6, hidden, "");
    (engine, frame)
}

/// A parked suppressed float whose facts go held (unreadable) while its
/// home workspace is swept must survive with no writes or focus arrival,
/// and restore its exact live geometry on reveal. A never-parked held
/// window must not be admitted by the same sweep.
#[test]
fn held_suppressed_float_survives_swept_home() {
    let (mut engine, frame) = parked_float_boot();
    let mut r7 = report(7, vec![], None, None, "");
    r7.windows = vec![{
        let mut f = float_fact("w2", rect(300, 100, 200, 150));
        hide_fact(&mut f);
        f
    }];
    r7.held_windows = vec![
        HeldWindowRow {
            window: WindowId("w1".to_owned()),
            ordinal: 0,
            output: Some(OutputId("out-a".to_owned())),
            has_native_workspace: false,
            diagnostic: None,
            kind: RowDiagnosticKind::Unreadable,
        },
        HeldWindowRow {
            window: WindowId("w3".to_owned()),
            ordinal: 1,
            output: Some(OutputId("out-a".to_owned())),
            has_native_workspace: false,
            diagnostic: None,
            kind: RowDiagnosticKind::Unreadable,
        },
    ];
    let reply = accepted(&mut engine, &r7);
    let w1 = row(&reply, "w1");
    assert_eq!(
        w1.effective_frame, None,
        "held parked float publishes no frame"
    );
    assert_eq!(w1.frame_operation, None, "held parked float gets no write");
    assert!(
        reply.windows.iter().all(|r| r.lifetime.0 != "w3"),
        "never-parked held window not admitted"
    );
    assert_eq!(focus_target(&reply), None, "no focus arrival while held");

    let facts = vec![
        float_fact("w1", frame),
        float_fact("w2", rect(300, 100, 200, 150)),
    ];
    let back = select_numbered(&mut engine, 8, 1, facts);
    assert_eq!(row(&back, "w1").effective_frame, Some(frame));
}

/// Known minimised while parked: the parked record must drop, so on
/// reveal the window re-admits fresh (tiled) while its still-suppressed
/// sibling restores its exact float frame.
#[test]
fn minimised_suppressed_float_drops_parked_record_and_restores() {
    let (mut engine, frame) = parked_float_boot();
    let frame2 = rect(300, 100, 200, 150);
    let mut parked_min = vec![float_fact("w1", frame), float_fact("w2", frame2)];
    for f in &mut parked_min {
        hide_fact(f);
    }
    parked_min[0].minimized = Some(true);
    let reply = plain(&mut engine, 7, parked_min, "w2");
    assert_eq!(row(&reply, "w1").effective_frame, None);

    let facts = || vec![float_fact("w1", frame), float_fact("w2", frame2)];
    let back = select_numbered(&mut engine, 8, 1, facts());
    assert_eq!(
        row(&back, "w2").effective_frame,
        Some(frame2),
        "still-suppressed sibling restores its parked frame"
    );
    // The known minimise left parked storage for the existing minimise
    // lane: the window returns through its slot (floating membership,
    // no parked frame target), never with the parked geometry.
    assert_eq!(row(&back, "w1").effective_frame, None);
    assert!(row(&back, "w1").floating);
}

fn is_suppressed(engine: &WorldEngine, window: &str) -> bool {
    engine
        .world
        .layout
        .all_suppressed_exception_windows()
        .any(|id| id.0 == window)
}

/// Finding 1: a visible newcomer arriving on a domain whose only
/// retained members are still-suppressed floats must not sweep the
/// parked records away; both floats reveal with exact geometry and
/// no fresh-admission frame operation.
#[test]
fn visible_newcomer_sweep_keeps_still_suppressed_floats() {
    let (mut engine, frame) = parked_float_boot();
    let frame2 = rect(300, 100, 200, 150);
    assert!(is_suppressed(&engine, "w1") && is_suppressed(&engine, "w2"));
    let hidden = || {
        let mut h1 = float_fact("w1", frame);
        hide_fact(&mut h1);
        let mut h2 = float_fact("w2", frame2);
        hide_fact(&mut h2);
        vec![h1, h2]
    };
    // Switch back to the parked home while both floats are still
    // suppression-hidden (absent from the visible windows slice) and
    // a visible newcomer shares that home this same report.
    let _ = select_numbered(
        &mut engine,
        7,
        1,
        vec![
            hidden()[0].clone(),
            hidden()[1].clone(),
            sfact("w4", "out-a", 500),
        ],
    );
    let arrival = plain(
        &mut engine,
        8,
        vec![
            hidden()[0].clone(),
            hidden()[1].clone(),
            sfact("w4", "out-a", 500),
        ],
        "w4",
    );
    assert!(
        is_suppressed(&engine, "w1") && is_suppressed(&engine, "w2"),
        "visible newcomer sweep must keep still-suppressed floats, arrival rows: {:?}",
        arrival
            .windows
            .iter()
            .map(|r| r.lifetime.0.clone())
            .collect::<Vec<_>>()
    );
    let facts = || {
        vec![
            float_fact("w1", frame),
            float_fact("w2", frame2),
            sfact("w4", "out-a", 500),
        ]
    };
    let back = select_numbered(&mut engine, 9, 1, facts());
    assert_eq!(row(&back, "w1").effective_frame, Some(frame));
    assert_eq!(row(&back, "w2").effective_frame, Some(frame2));
    assert_eq!(row(&back, "w1").frame_operation, None);
    assert_eq!(row(&back, "w2").frame_operation, None);
}

/// Finding 1 guard: a domain whose suppressed records are all closed
/// (or departed this report) still drops them when a visible newcomer
/// arrives; closed ids never resurrect their parked geometry.
#[test]
fn visible_newcomer_sweep_drops_closed_suppressed_floats() {
    let (mut engine, frame) = parked_float_boot();
    assert!(is_suppressed(&engine, "w1"));
    let mut close_report = report(7, vec![sfact("w3", "out-a", 500)], None, None, "w3");
    close_report.closed = vec![WindowId("w1".to_owned()), WindowId("w2".to_owned())];
    let _ = accepted(&mut engine, &close_report);
    assert!(
        !is_suppressed(&engine, "w1") && !is_suppressed(&engine, "w2"),
        "closed suppressed floats drop on the newcomer sweep"
    );
    let reuse = plain(
        &mut engine,
        8,
        vec![sfact("w1", "out-a", 0), sfact("w3", "out-a", 500)],
        "w3",
    );
    assert!(!row(&reuse, "w1").floating, "reused id is fresh tiled");
    assert_ne!(row(&reuse, "w1").effective_frame, Some(frame));
}

#[test]
fn visible_newcomer_sweep_drops_departed_suppressed_floats() {
    let (mut engine, _frame) = parked_float_boot();
    assert!(is_suppressed(&engine, "w1"));
    // w1/w2 absent and unhomed this report: departed, not retained.
    let _ = plain(&mut engine, 7, vec![sfact("w3", "out-a", 500)], "w3");
    assert!(
        !is_suppressed(&engine, "w1") && !is_suppressed(&engine, "w2"),
        "departed suppressed floats drop on the newcomer sweep"
    );
}

fn overlay_caps() -> HostCapabilities {
    HostCapabilities {
        fullscreen: true,
        ..caps_both()
    }
}

fn exception_flags_any(
    engine: &WorldEngine,
    window: &str,
) -> Option<crate::session::ExceptionFlags> {
    engine.world.layout.domain_keys().iter().find_map(|key| {
        engine
            .world
            .layout
            .exception_flags(key, &WindowId(window.to_owned()))
    })
}

/// Boot w1 tiled + w2 floated, apply the overlay fact shape, hide the
/// workspace under owned suppression, then reveal still overlaid.
/// Returns nothing; assertions inside pin setup, hidden and reveal.
fn overlay_float_hide_reveal(kind: &str) {
    let frame = rect(300, 200, 200, 150);
    let mut engine = engine_with_caps(overlay_caps());
    let overlaid = |fact: &mut WindowFact| match kind {
        "maximised" => {
            fact.maximized = Some(true);
            fact.rect = Some(rect(0, 0, 800, 600));
        }
        _ => {
            fact.fullscreen = Some(true);
            fact.rect = Some(rect(0, 0, 800, 600));
        }
    };
    let _ = plain(
        &mut engine,
        1,
        vec![sfact("w1", "out-a", 0), sfact("w2", "out-a", 100)],
        "w1",
    );
    let _ = toggle_float(
        &mut engine,
        2,
        "w2",
        Some(frame),
        vec![sfact("w1", "out-a", 0), float_fact("w2", frame)],
        "w1",
    );
    let mut overlay_fact = float_fact("w2", frame);
    overlaid(&mut overlay_fact);
    let shown = || vec![sfact("w1", "out-a", 0), overlay_fact.clone()];
    let _ = plain(&mut engine, 3, shown(), "w1");
    let settled = plain(&mut engine, 4, shown(), "w1");
    let flags = exception_flags_any(&engine, "w2").unwrap_or_else(|| {
        panic!(
            "{kind} float setup: w2 must be a retained exception, rows: {:?}",
            settled
                .windows
                .iter()
                .map(|r| (r.lifetime.0.clone(), r.floating))
                .collect::<Vec<_>>()
        )
    });
    assert!(
        flags.floating,
        "{kind} float setup: record floating, got {flags:?}"
    );
    // The overlay rides the fact/state, not the retained record flags:
    // record exactness below is equality with this setup record.

    let _ = select_numbered(&mut engine, 5, 2, shown());
    let mut hidden = shown();
    hidden.iter_mut().for_each(hide_fact);
    let hidden_reply = plain(&mut engine, 6, hidden, "");
    assert!(
        is_suppressed(&engine, "w2"),
        "{kind} float parks while hidden (flags {flags:?})"
    );
    let hr = row(&hidden_reply, "w2");
    assert_eq!(
        hr.effective_frame, None,
        "{kind} hidden float: no frame target"
    );
    assert_eq!(
        hr.frame_operation, None,
        "{kind} hidden float: no frame operation"
    );
    assert_eq!(
        hr.allocation, None,
        "{kind} hidden float: no live allocation"
    );
    assert!(
        hr.state.is_empty(),
        "{kind} hidden float: no live state rows, got {:?}",
        hr.state
    );
    assert_ne!(focus_target(&hidden_reply).as_deref(), Some("w2"));

    let back = select_numbered(&mut engine, 7, 1, shown());
    let br = row(&back, "w2");
    assert_eq!(
        br.frame_operation, None,
        "{kind} reveal is no fresh admission (no automatic-admission write)"
    );
    assert_ne!(
        focus_target(&back).as_deref(),
        Some("w2"),
        "{kind} reveal steals no newcomer focus from remembered sibling"
    );
    let flags_after = exception_flags_any(&engine, "w2")
        .unwrap_or_else(|| panic!("{kind} reveal: w2 exception record lost"));
    assert_eq!(flags_after, flags, "{kind} reveal preserves exact record");
}

#[test]
fn maximised_float_hide_reveal_preserves_record() {
    overlay_float_hide_reveal("maximised");
}

#[test]
fn fullscreen_float_hide_reveal_preserves_record() {
    overlay_float_hide_reveal("fullscreen");
}

/// Finding 4: a born-fullscreen hold hidden under owned suppression
/// parks its exact record; reveal while still fullscreen mints no
/// newcomer admission or focus, and a later nonfixed exit tiles.
#[test]
fn born_fullscreen_hide_reveal_preserves_hold() {
    let mut engine = engine_with_caps(overlay_caps());
    let mut born = sfact("w2", "out-a", 100);
    born.fullscreen = Some(true);
    born.rect = Some(rect(0, 0, 800, 600));
    let boot = plain(
        &mut engine,
        1,
        vec![sfact("w1", "out-a", 0), born.clone()],
        "w1",
    );
    assert!(
        engine.world.layout.domain_keys().iter().any(|k| engine
            .world
            .layout
            .is_exception(k, &WindowId("w2".to_owned()))),
        "born-fullscreen setup: w2 held exception, rows: {:?}",
        boot.windows
            .iter()
            .map(|r| (r.lifetime.0.clone(), r.floating))
            .collect::<Vec<_>>()
    );
    let _ = plain(
        &mut engine,
        2,
        vec![sfact("w1", "out-a", 0), born.clone()],
        "w1",
    );
    let _ = select_numbered(
        &mut engine,
        3,
        2,
        vec![sfact("w1", "out-a", 0), born.clone()],
    );
    let mut h1 = sfact("w1", "out-a", 0);
    hide_fact(&mut h1);
    let mut h2 = born.clone();
    hide_fact(&mut h2);
    let hidden_reply = plain(&mut engine, 4, vec![h1.clone(), h2.clone()], "");
    assert!(
        is_suppressed(&engine, "w2"),
        "born-fullscreen hold parks while hidden"
    );
    let hr = row(&hidden_reply, "w2");
    assert_eq!(hr.effective_frame, None, "born hidden: no frame target");
    assert_eq!(hr.frame_operation, None, "born hidden: no frame operation");
    assert_eq!(hr.allocation, None, "born hidden: no live allocation");
    assert!(
        hr.state.is_empty(),
        "born hidden: no live state rows, got {:?}",
        hr.state
    );
    assert_ne!(focus_target(&hidden_reply).as_deref(), Some("w2"));

    let mut held = report(5, vec![h1, h2], None, None, "");
    held.screens.clear();
    held.held_screens = vec![crate::world_report::HeldScreenRow {
        output: OutputId("out-a".to_owned()),
        ordinal: 0,
        diagnostic: crate::world_report::RowDiagnostic {
            scope: crate::world_report::AuthorityScope::Output(OutputId("out-a".to_owned())),
            row: crate::world_report::RowDiagnosticLane::Screen,
            id: Some("out-a".to_owned()),
            kind: RowDiagnosticKind::Unreadable,
        },
    }];
    let held_reply = accepted(&mut engine, &held);
    let held_row = row(&held_reply, "w2");
    assert!(matches!(held_row.frame_authority, ScopeAuthority::Hold(_)));
    assert!(!held_row.floating, "held born-fullscreen is not a float");

    let back = select_numbered(&mut engine, 6, 1, vec![sfact("w1", "out-a", 0), born]);
    assert_eq!(
        row(&back, "w2").frame_operation,
        None,
        "born reveal while fullscreen is no fresh admission"
    );
    assert_ne!(
        focus_target(&back).as_deref(),
        Some("w2"),
        "born reveal steals no newcomer focus"
    );
    assert!(
        exception_flags_any(&engine, "w2").is_some(),
        "born reveal preserves the exception record"
    );

    // Nonfixed exit from the preserved hold tiles (no stale float).
    let exit = plain(
        &mut engine,
        7,
        vec![sfact("w1", "out-a", 0), sfact("w2", "out-a", 100)],
        "w1",
    );
    assert!(
        !row(&exit, "w2").floating,
        "born-fullscreen nonfixed exit tiles"
    );
    assert_ne!(focus_target(&exit).as_deref(), Some("w2"));
}

/// A parked-only workspace (only suppressed floats retained) whose
/// whole-workspace migration is wholly refused must roll back with
/// the parked records intact: exactly one row per window, no retained
/// transfer or permanent hold on later reports, and exact geometry
/// on reveal at the source.
#[test]
fn parked_only_migration_refusal_rolls_back_suppressed_geometry() {
    let frame = rect(100, 100, 200, 150);
    let frame2 = rect(300, 100, 200, 150);
    let live = || vec![float_fact("w1", frame), float_fact("w2", frame2)];
    let mut engine = engine_with_caps(caps_both());
    let two_screens = |r: &mut WorldReportV4| {
        r.screens = vec![screen("out-a", 0), screen("out-b", 800)];
    };
    let mut boot_report = report(
        1,
        vec![sfact("w1", "out-a", 0), sfact("w2", "out-a", 100)],
        None,
        None,
        "w1",
    );
    two_screens(&mut boot_report);
    let boot = accepted(&mut engine, &boot_report);
    let home = boot
        .outputs
        .iter()
        .find(|row| row.output.0 == "out-a")
        .and_then(|row| row.logical_view.clone())
        .expect("home view");
    let _ = toggle_float(&mut engine, 2, "w1", Some(frame), live(), "w1");
    let _ = toggle_float(&mut engine, 3, "w2", Some(frame2), live(), "w1");
    let _ = plain(&mut engine, 4, live(), "w1");
    let _ = select_numbered(&mut engine, 5, 2, live());
    let mut hidden = live();
    for fact in &mut hidden {
        hide_fact(fact);
    }
    let _ = plain(&mut engine, 6, hidden.clone(), "");
    assert!(
        is_suppressed(&engine, "w1") && is_suppressed(&engine, "w2"),
        "setup: parked-only domain"
    );

    // Commit the migration, then prove it wholly refused at the source.
    let mut migrate = report(
        7,
        hidden.clone(),
        Some(11),
        Some(WorldCommand::MigrateWorkspace {
            source_output: OutputId("out-a".to_owned()),
            target_output: OutputId("out-b".to_owned()),
            workspace: WorkspaceId(home.clone()),
        }),
        "",
    );
    two_screens(&mut migrate);
    let _ = accepted(&mut engine, &migrate);
    assert!(
        is_suppressed(&engine, "w1") && is_suppressed(&engine, "w2"),
        "migration commit carries the parked records"
    );
    let refused = |window: &str| MemberAttempt {
        operation_id: "op-11".to_owned(),
        window: WindowId(window.to_owned()),
        target_output: OutputId("out-b".to_owned()),
        target_workspace: home.clone(),
        disposition: FrameSetter::Refused.into(),
        pre: Some(WorkspaceRef::Logical {
            output: OutputId("out-a".to_owned()),
            workspace: WorkspaceId(home.clone()),
        }),
        post: Some(WorkspaceRef::Logical {
            output: OutputId("out-a".to_owned()),
            workspace: WorkspaceId(home.clone()),
        }),
        attempt_ms: 5,
    };
    let mut refusal = report(8, hidden.clone(), None, None, "");
    two_screens(&mut refusal);
    refusal.member_attempts = vec![refused("w1"), refused("w2")];
    let settled = accepted(&mut engine, &refusal);
    assert!(
        settled.transfers.is_empty(),
        "refusal settles with no retained transfer: {:?}",
        settled.transfers
    );
    for window in ["w1", "w2"] {
        assert_eq!(
            settled
                .windows
                .iter()
                .filter(|row| row.lifetime.0 == window)
                .count(),
            1,
            "{window} leaves exactly one record after refusal"
        );
        assert_eq!(
            (
                row(&settled, window).output.0.as_str(),
                row(&settled, window).workspace.as_str()
            ),
            ("out-a", home.as_str()),
            "{window} homed at the source after refusal"
        );
    }
    assert!(
        is_suppressed(&engine, "w1") && is_suppressed(&engine, "w2"),
        "rollback keeps the parked records"
    );

    // Later reports keep accepting with no permanent hold.
    let mut later = report(9, hidden, None, None, "");
    two_screens(&mut later);
    let later = accepted(&mut engine, &later);
    assert!(
        later.transfers.is_empty(),
        "no permanent hold: {:?}",
        later.transfers
    );

    // Reveal at the source restores the exact parked geometry.
    let mut reveal = report(
        12,
        live(),
        Some(12),
        Some(WorldCommand::SelectNumbered {
            output: Some(OutputId("out-a".to_owned())),
            index: 1,
        }),
        "",
    );
    two_screens(&mut reveal);
    let revealed = accepted(&mut engine, &reveal);
    assert_eq!(row(&revealed, "w1").effective_frame, Some(frame));
    assert_eq!(row(&revealed, "w2").effective_frame, Some(frame2));
    assert_eq!(row(&revealed, "w1").frame_operation, None);
    assert_eq!(row(&revealed, "w2").frame_operation, None);
    assert_eq!(
        revealed
            .windows
            .iter()
            .filter(|row| row.lifetime.0 == "w1")
            .count(),
        1
    );
}

#[test]
fn actual_unplug_carries_suppressed_float_to_survivor() {
    let frames = [rect(900, 100, 200, 150), rect(1200, 100, 200, 150)];
    let windows = ["w1", "w2"];
    let mut engine = engine_with_caps(caps_both());
    let facts_b = || {
        windows
            .into_iter()
            .zip(frames)
            .map(|(id, frame)| {
                let mut fact = float_fact(id, frame);
                fact.output = Some(OutputId("out-b".to_owned()));
                fact
            })
            .collect::<Vec<_>>()
    };
    let screens = || vec![screen("out-a", 0), screen("out-b", 800)];

    let mut boot = report(
        1,
        vec![sfact("w1", "out-b", 800), sfact("w2", "out-b", 900)],
        None,
        None,
        "w1",
    );
    boot.screens = screens();
    accepted(&mut engine, &boot);
    for (i, (id, frame)) in windows.into_iter().zip(frames).enumerate() {
        let seq = 2 + i as u64;
        let mut r = report(
            seq,
            facts_b(),
            Some(seq),
            Some(WorldCommand::Operation(
                crate::boundary::CoreCommand::ToggleFloat {
                    window: crate::directional::WindowSubject::Window(WindowId(id.to_owned())),
                    float_rect: Some(frame),
                },
            )),
            "w1",
        );
        r.screens = screens();
        accepted(&mut engine, &r);
    }
    let mut settle = report(4, facts_b(), None, None, "w1");
    settle.screens = screens();
    let settled = accepted(&mut engine, &settle);
    for (id, frame) in windows.into_iter().zip(frames) {
        assert_eq!(row(&settled, id).effective_frame, Some(frame));
    }

    let mut away = report(
        5,
        facts_b(),
        Some(5),
        Some(WorldCommand::SelectNumbered {
            output: Some(OutputId("out-b".to_owned())),
            index: 2,
        }),
        "",
    );
    away.screens = screens();
    accepted(&mut engine, &away);
    let mut hidden = facts_b();
    hidden.iter_mut().for_each(hide_fact);
    let mut parked = report(6, hidden, None, None, "");
    parked.screens = screens();
    accepted(&mut engine, &parked);
    assert!(windows.into_iter().all(|id| is_suppressed(&engine, id)));

    // A changed live observation on the survivor must not replace the parked frame.
    for (seq, screens) in [(7, vec![screen("out-a", 0)]), (8, screens())] {
        let mut r = report(
            seq,
            vec![
                float_fact("w1", rect(500, 200, 111, 77)),
                float_fact("w2", frames[1]),
            ],
            None,
            None,
            "w1",
        );
        r.screens = screens;
        let reply = accepted(&mut engine, &r);
        for (id, frame) in windows.into_iter().zip(frames) {
            assert_eq!(
                reply.windows.iter().filter(|r| r.lifetime.0 == id).count(),
                1
            );
            assert!(row(&reply, id).floating);
            assert_eq!(row(&reply, id).effective_frame, Some(frame));
        }
    }
}
