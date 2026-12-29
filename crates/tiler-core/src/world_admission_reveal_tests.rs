//! Admission-focus lifetime regressions moved from the parent visibility
//! module: owned reveals, gap retention, ID reuse,
//! burst losers, held-at-bootstrap adoption, and settled transfers.
//! Helpers come from the parent visibility module.

use super::*;

fn reveal_hidden_tiled_peers(
    settled: bool,
    follow: bool,
    newcomer_first: Option<bool>,
) -> (
    crate::world_report::WorldReplyV4,
    crate::world_report::WorldReplyV4,
) {
    use crate::directional::WindowSubject;
    use crate::world_report::SendSource;

    let out = OutputId("out-a".to_owned());
    let mut engine = engine_with_caps(caps_both());
    let facts = |hidden| {
        let mut rows = vec![
            sfact("mover", "out-a", 0),
            sfact("source-peer", "out-a", 100),
        ];
        for (id, x) in [("peer1", 200), ("peer2", 300)] {
            rows.push(if hidden {
                hidden_fact(id, "out-a", x)
            } else {
                sfact(id, "out-a", x)
            });
        }
        rows
    };
    let capture = |seq, command: Option<WorldCommand>, windows, focused| {
        let mut r = report(
            seq,
            windows,
            command.as_ref().map(|_| seq),
            command,
            focused,
        );
        r.screens.push(screen("out-b", 800));
        r
    };
    let send = |id: &str, follow| WorldCommand::SendNumbered {
        window: WindowSubject::Window(WindowId(id.to_owned())),
        source: SendSource::Explicit(out.clone()),
        index: 2,
        follow,
    };
    let select = |id: &str| WorldCommand::SelectWorkspace {
        output: out.clone(),
        workspace: WorkspaceId(id.to_owned()),
    };
    let mut boot_facts = facts(false);
    if !settled {
        boot_facts.truncate(2);
    }
    let boot = accepted(&mut engine, &capture(1, None, boot_facts, "mover"));
    let source = row(&boot, "mover").workspace.clone();
    let destination = ring_ids(&boot, "out-a")[1].clone();
    let mut seq = 2;
    for (index, id) in ["peer1", "peer2"].into_iter().enumerate() {
        let mut windows = facts(false);
        if index == 0 && !settled {
            windows.pop();
        } else if index == 1 {
            windows[2] = hidden_fact("peer1", "out-a", 200);
        }
        let sent = accepted(
            &mut engine,
            &capture(seq, Some(send(id, false)), windows.clone(), id),
        );
        assert_eq!(row(&sent, id).workspace, destination);
        let mut seen = capture(seq + 1, None, windows, "mover");
        if let Some(transfer) = sent
            .transfers
            .iter()
            .find(|t| t.kind == crate::world_report::TransferKind::Window(WindowId(id.to_owned())))
        {
            seen.member_attempts.push(proving_attempt(
                &transfer.operation_id,
                id,
                &source,
                &destination,
            ));
        }
        accepted(&mut engine, &seen);
        seq += 2;
    }
    if settled {
        accepted(
            &mut engine,
            &capture(seq, Some(select(&destination)), facts(true), "mover"),
        );
        for offset in 1..=3 {
            let mut windows = facts(false);
            windows[0] = hidden_fact("mover", "out-a", 0);
            windows[1] = hidden_fact("source-peer", "out-a", 100);
            let shown = accepted(&mut engine, &capture(seq + offset, None, windows, "peer2"));
            for id in ["peer1", "peer2"] {
                let frame = row(&shown, id);
                assert!(!frame.floating && frame.effective_frame.is_some());
            }
        }
        accepted(
            &mut engine,
            &capture(seq + 4, Some(select(&source)), facts(false), "mover"),
        );
        for offset in 5..=7 {
            accepted(
                &mut engine,
                &capture(seq + offset, None, facts(true), "mover"),
            );
        }
        seq += 8;
    }
    let command = if follow {
        send("mover", true)
    } else {
        select(&destination)
    };
    let mut windows = facts(true);
    windows[0].rect = row(&boot, "mover").effective_frame;
    let issue = accepted(&mut engine, &capture(seq, Some(command), windows, "mover"));
    let mut reveal_facts = facts(false);
    if let Some(first) = newcomer_first {
        let newcomer = sfact("newbie", "out-a", 400);
        if first {
            reveal_facts.insert(0, newcomer);
        } else {
            reveal_facts.push(newcomer);
        }
    }
    let mut seen = capture(seq + 1, None, reveal_facts, "mover");
    if let Some(transfer) = issue
        .transfers
        .iter()
        .find(|t| t.kind == crate::world_report::TransferKind::Window(WindowId("mover".to_owned())))
    {
        seen.member_attempts.push(proving_attempt(
            &transfer.operation_id,
            "mover",
            &source,
            &destination,
        ));
    }
    let reveal = accepted(&mut engine, &seen);
    (issue, reveal)
}

#[test]
fn owned_reveal_does_not_grant_newcomer_focus_to_known_tiled_peers() {
    let mut failures = Vec::new();
    for (settled, follow) in [(false, false), (false, true), (true, false), (true, true)] {
        let (issue, reveal) = reveal_hidden_tiled_peers(settled, follow, None);
        assert!(
            issue.focus_request.is_some(),
            "selection grants explicit focus"
        );
        if let Some(request) = &reveal.focus_request
            && request.cause == crate::world_report::FocusRequestCause::AutomaticAdmission
        {
            failures.push(format!(
                "settled={settled}, follow={follow}: {:?}",
                reveal.focus_request,
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "a reveal is not an admission: {failures:?}"
    );
}

#[test]
fn owned_reveal_with_genuine_newcomer_grants_admission_in_either_order() {
    let mut failures = Vec::new();
    for newcomer_first in [true, false] {
        let (_issue, reveal) = reveal_hidden_tiled_peers(true, true, Some(newcomer_first));
        match &reveal.focus_request {
            Some(request)
                if request.cause == crate::world_report::FocusRequestCause::AutomaticAdmission
                    && request.target
                        == crate::world_report::FocusTarget::Window(WindowId(
                            "newbie".to_owned(),
                        )) => {}
            other => failures.push(format!("newcomer_first={newcomer_first}: {other:?}")),
        }
    }
    assert!(
        failures.is_empty(),
        "revealed spent peer must not shadow the genuine newcomer: {failures:?}"
    );
}

#[test]
fn owned_reveal_after_incomplete_or_held_absence_keeps_spent_without_minting() {
    use crate::directional::WindowSubject;
    use crate::world_report::SendSource;

    // The gap runs after the disjoint roster has retired the destination
    // domain, when w2 has no layout slot, membership, or fact left: only
    // the incomplete-inventory / held-row retain guards can keep its spent
    // mark, so removing either guard makes the reveal below mint.
    let out = OutputId("out-a".to_owned());
    let mut failures = Vec::new();
    for incomplete in [true, false] {
        let mut engine = engine_with_caps(caps_both());
        let capture = |seq, command: Option<WorldCommand>, windows, focused| {
            let mut r = report(
                seq,
                windows,
                command.as_ref().map(|_| seq),
                command,
                focused,
            );
            r.screens.push(screen("out-b", 800));
            r
        };
        let both = |hidden: &[&str]| {
            ["w1", "w2"]
                .into_iter()
                .enumerate()
                .map(|(index, id)| {
                    let x = i32::try_from(index * 100).unwrap();
                    if hidden.contains(&id) {
                        hidden_fact(id, "out-a", x)
                    } else {
                        sfact(id, "out-a", x)
                    }
                })
                .collect::<Vec<_>>()
        };
        let boot = accepted(&mut engine, &capture(1, None, both(&[]), "w1"));
        let source = row(&boot, "w1").workspace.clone();
        plain(&mut engine, 2, both(&[]), "w1");
        let sent = accepted(
            &mut engine,
            &capture(
                3,
                Some(WorldCommand::SendNumbered {
                    window: WindowSubject::Window(WindowId("w2".to_owned())),
                    source: SendSource::Explicit(out.clone()),
                    index: 2,
                    follow: false,
                }),
                both(&[]),
                "w2",
            ),
        );
        let destination = row(&sent, "w2").workspace.clone();
        let mut seen = capture(4, None, both(&[]), "w1");
        if let Some(transfer) = sent.transfers.iter().find(|t| {
            t.kind == crate::world_report::TransferKind::Window(WindowId("w2".to_owned()))
        }) {
            seen.member_attempts.push(proving_attempt(
                &transfer.operation_id,
                "w2",
                &source,
                &destination,
            ));
        }
        accepted(&mut engine, &seen);
        accepted(
            &mut engine,
            &capture(
                5,
                Some(WorldCommand::SelectWorkspace {
                    output: out.clone(),
                    workspace: WorkspaceId(destination.clone()),
                }),
                both(&["w1"]),
                "w2",
            ),
        );
        accepted(
            &mut engine,
            &capture(
                6,
                Some(WorldCommand::SelectWorkspace {
                    output: out.clone(),
                    workspace: WorkspaceId(source.clone()),
                }),
                both(&["w2"]),
                "w1",
            ),
        );
        plain(&mut engine, 7, both(&["w1", "w2"]), "w1");
        let mut w1_fact = sfact("w1", "out-a", 0);
        w1_fact.rect = row(&boot, "w1").effective_frame;
        let issue = accepted(
            &mut engine,
            &capture(
                8,
                Some(WorldCommand::SendNumbered {
                    window: WindowSubject::Window(WindowId("w1".to_owned())),
                    source: SendSource::Explicit(out.clone()),
                    index: 2,
                    follow: true,
                }),
                vec![w1_fact],
                "w1",
            ),
        );
        let _ = issue;
        // Gap: w2 absent from every live source after domain drop.
        let mut gap = capture(9, None, vec![sfact("w1", "out-a", 0)], "w1");
        if incomplete {
            gap.inventory_complete = false;
        } else {
            gap.held_windows = vec![HeldWindowRow {
                window: WindowId("w2".to_owned()),
                ordinal: 0,
                output: Some(OutputId("out-a".to_owned())),
                has_native_workspace: false,
                diagnostic: None,
                kind: RowDiagnosticKind::Unreadable,
            }];
        }
        accepted(&mut engine, &gap);
        let reveal = accepted(&mut engine, &capture(10, None, both(&[]), "w1"));
        if let Some(request) = &reveal.focus_request
            && request.cause == crate::world_report::FocusRequestCause::AutomaticAdmission
        {
            failures.push(format!(
                "incomplete={incomplete}: {:?}",
                reveal.focus_request
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "uncertain observation must keep the spent mark without minting: {failures:?}"
    );
}

#[test]
fn admission_focus_spent_prunes_on_close_so_reused_id_mints_fresh() {
    let mut engine = engine_with_caps(caps_both());
    accepted(&mut engine, &report(1, both_facts(), None, None, "w1"));
    plain(&mut engine, 2, both_facts(), "w1");
    let mut closing = report(3, vec![sfact("w1", "out-a", 0)], None, None, "w1");
    closing.closed = vec![WindowId("w2".to_owned())];
    accepted(&mut engine, &closing);
    let reused = plain(&mut engine, 4, both_facts(), "w1");
    let request = reused
        .focus_request
        .as_ref()
        .expect("reused id after close is a fresh newcomer");
    assert_eq!(
        request.cause,
        crate::world_report::FocusRequestCause::AutomaticAdmission,
        "close-reuse: {:?}",
        reused.focus_request,
    );
    assert_eq!(
        request.target,
        crate::world_report::FocusTarget::Window(WindowId("w2".to_owned())),
        "close-reuse target",
    );
}

#[test]
fn admission_reuse_mints_after_disjoint_retirement_and_complete_absence() {
    use crate::directional::WindowSubject;
    use crate::world_report::SendSource;

    let out = OutputId("out-a".to_owned());
    let mut engine = engine_with_caps(caps_both());
    let capture = |seq, command: Option<WorldCommand>, windows, focused| {
        let mut r = report(
            seq,
            windows,
            command.as_ref().map(|_| seq),
            command,
            focused,
        );
        r.screens.push(screen("out-b", 800));
        r
    };
    let both = |hidden: &[&str]| {
        ["w1", "w2"]
            .into_iter()
            .enumerate()
            .map(|(index, id)| {
                if hidden.contains(&id) {
                    hidden_fact(id, "out-a", i32::try_from(index * 100).unwrap())
                } else {
                    sfact(id, "out-a", i32::try_from(index * 100).unwrap())
                }
            })
            .collect::<Vec<_>>()
    };
    let boot = accepted(&mut engine, &capture(1, None, both(&[]), "w1"));
    let source = row(&boot, "w1").workspace.clone();
    plain(&mut engine, 2, both(&[]), "w1");
    // w2 settles on the destination; its lifetime is spent by then.
    let sent = accepted(
        &mut engine,
        &capture(
            3,
            Some(WorldCommand::SendNumbered {
                window: WindowSubject::Window(WindowId("w2".to_owned())),
                source: SendSource::Explicit(out.clone()),
                index: 2,
                follow: false,
            }),
            both(&[]),
            "w2",
        ),
    );
    let destination = row(&sent, "w2").workspace.clone();
    let mut seen = capture(4, None, both(&[]), "w1");
    if let Some(transfer) = sent
        .transfers
        .iter()
        .find(|t| t.kind == crate::world_report::TransferKind::Window(WindowId("w2".to_owned())))
    {
        seen.member_attempts.push(proving_attempt(
            &transfer.operation_id,
            "w2",
            &source,
            &destination,
        ));
    }
    accepted(&mut engine, &seen);
    // Show the destination, then leave w2 hidden there (slotted).
    accepted(
        &mut engine,
        &capture(
            5,
            Some(WorldCommand::SelectWorkspace {
                output: out.clone(),
                workspace: WorkspaceId(destination.clone()),
            }),
            both(&["w1"]),
            "w2",
        ),
    );
    accepted(
        &mut engine,
        &capture(
            6,
            Some(WorldCommand::SelectWorkspace {
                output: out.clone(),
                workspace: WorkspaceId(source.clone()),
            }),
            both(&["w2"]),
            "w1",
        ),
    );
    plain(&mut engine, 7, both(&["w1", "w2"]), "w1");
    // A visible follower arrives on the hidden destination with w2
    // wholly absent: the disjoint roster retires the destination
    // layout, minimized slot included.
    let mut w1_fact = sfact("w1", "out-a", 0);
    w1_fact.rect = row(&boot, "w1").effective_frame;
    let issue_windows = vec![w1_fact];
    let issue = accepted(
        &mut engine,
        &capture(
            8,
            Some(WorldCommand::SendNumbered {
                window: WindowSubject::Window(WindowId("w1".to_owned())),
                source: SendSource::Explicit(out.clone()),
                index: 2,
                follow: true,
            }),
            issue_windows,
            "w1",
        ),
    );
    // Complete inventory with w2 wholly absent: no layout slot, no
    // membership, no fact or held row remains to keep its mark.
    let mut absent = capture(9, None, vec![sfact("w1", "out-a", 0)], "w1");
    if let Some(transfer) = issue
        .transfers
        .iter()
        .find(|t| t.kind == crate::world_report::TransferKind::Window(WindowId("w1".to_owned())))
    {
        absent.member_attempts.push(proving_attempt(
            &transfer.operation_id,
            "w1",
            &source,
            &destination,
        ));
    }
    accepted(&mut engine, &absent);
    let spent = engine.tx(|tx| tx.world.focus.admission_focus_spent.clone());
    assert!(
        !spent.contains("w2"),
        "proven complete absence after disjoint retirement prunes the mark: {spent:?}"
    );
    // ID reuse on the shown destination is a fresh newcomer.
    let reused = accepted(&mut engine, &capture(10, None, both(&[]), "w1"));
    let request = reused
        .focus_request
        .as_ref()
        .expect("reused id after proven absence mints fresh");
    assert_eq!(
        request.cause,
        crate::world_report::FocusRequestCause::AutomaticAdmission,
        "disjoint-retirement reuse: {:?}",
        reused.focus_request,
    );
    assert_eq!(
        request.target,
        crate::world_report::FocusTarget::Window(WindowId("w2".to_owned())),
        "disjoint-retirement reuse target",
    );
}

#[test]
fn host_owned_genuine_newcomer_still_gets_automatic_admission() {
    let mut engine = WorldEngine::new_test_bound_with_capabilities(
        "gen-1",
        "adapter-1",
        HostCapabilities {
            host_owned: true,
            native_dynamic_roster: true,
            native_selector_scope: crate::connection::NativeSelectorScope::AllOutputs,
            window_suppression: true,
            native_sticky: true,
            maximize: true,
            ..Default::default()
        },
    )
    .expect("host-owned generation");
    let boot = vec![ho_fact("w1", "native-1", 0), ho_fact("w2", "native-1", 100)];
    accepted(
        &mut engine,
        &ho_report(1, boot.clone(), None, None, "w1", "native-1"),
    );
    accepted(
        &mut engine,
        &ho_report(2, boot.clone(), None, None, "w1", "native-1"),
    );
    let mut facts = boot;
    facts.push(ho_fact("w3", "native-1", 200));
    let reply = accepted(
        &mut engine,
        &ho_report(3, facts, None, None, "w1", "native-1"),
    );
    let request = reply
        .focus_request
        .as_ref()
        .expect("host-owned genuine newcomer keeps admission parity");
    assert_eq!(
        request.cause,
        crate::world_report::FocusRequestCause::AutomaticAdmission,
        "host-owned parity: {:?}",
        reply.focus_request,
    );
    assert_eq!(
        request.target,
        crate::world_report::FocusTarget::Window(WindowId("w3".to_owned())),
        "host-owned parity target",
    );
}

fn admission_mint(reply: &crate::world_report::WorldReplyV4, window: &str) -> bool {
    reply.focus_request.as_ref().is_some_and(|request| {
        request.cause == crate::world_report::FocusRequestCause::AutomaticAdmission
            && request.target
                == crate::world_report::FocusTarget::Window(WindowId(window.to_owned()))
    })
}

/// Hide `peer` on its destination, retire that domain with a disjoint
/// follow-send of w1 while `peer` is absent, then reveal `peer` on the
/// shown destination. Returns the reveal reply.
fn hide_drop_reveal(
    engine: &mut WorldEngine,
    mut seq: u64,
    peer: &str,
    others: &[&str],
    source: &str,
    destination: &str,
) -> crate::world_report::WorldReplyV4 {
    use crate::directional::WindowSubject;
    use crate::world_report::SendSource;

    let out = OutputId("out-a".to_owned());
    let ids: Vec<&str> = ["w1", peer]
        .into_iter()
        .chain(others.iter().copied())
        .collect();
    let facts = |hidden: &[&str]| {
        ids.iter()
            .enumerate()
            .map(|(index, id)| {
                let x = i32::try_from(index * 100).unwrap();
                if hidden.contains(id) {
                    hidden_fact(id, "out-a", x)
                } else {
                    sfact(id, "out-a", x)
                }
            })
            .collect::<Vec<_>>()
    };
    let capture = |seq, command: Option<WorldCommand>, windows, focused| {
        let mut r = report(
            seq,
            windows,
            command.as_ref().map(|_| seq),
            command,
            focused,
        );
        r.screens.push(screen("out-b", 800));
        r
    };
    let hidden_except_peer: Vec<&str> = ids.iter().copied().filter(|id| *id != peer).collect();
    accepted(
        engine,
        &capture(
            seq,
            Some(WorldCommand::SelectWorkspace {
                output: out.clone(),
                workspace: WorkspaceId(destination.to_owned()),
            }),
            facts(&hidden_except_peer),
            peer,
        ),
    );
    seq += 1;
    accepted(
        engine,
        &capture(
            seq,
            Some(WorldCommand::SelectWorkspace {
                output: out.clone(),
                workspace: WorkspaceId(source.to_owned()),
            }),
            facts(&[peer]),
            "w1",
        ),
    );
    seq += 1;
    accepted(engine, &capture(seq, None, facts(&ids), "w1"));
    seq += 1;
    let mut drop_windows = vec![sfact("w1", "out-a", 0)];
    for (index, id) in others.iter().enumerate() {
        drop_windows.push(hidden_fact(
            id,
            "out-a",
            i32::try_from(200 + index * 100).unwrap(),
        ));
    }
    accepted(
        engine,
        &capture(
            seq,
            Some(WorldCommand::SendNumbered {
                window: WindowSubject::Window(WindowId("w1".to_owned())),
                source: SendSource::Explicit(out.clone()),
                index: 2,
                follow: true,
            }),
            drop_windows,
            "w1",
        ),
    );
    seq += 1;
    accepted(engine, &capture(seq, None, facts(&[]), "w1"))
}

#[test]
fn bootstrap_held_row_window_never_mints_on_recovery_or_reveal() {
    use crate::directional::WindowSubject;
    use crate::world_report::SendSource;

    let out = OutputId("out-a".to_owned());
    let mut engine = engine_with_caps(caps_both());
    let capture = |seq, command: Option<WorldCommand>, windows, focused| {
        let mut r = report(
            seq,
            windows,
            command.as_ref().map(|_| seq),
            command,
            focused,
        );
        r.screens.push(screen("out-b", 800));
        r
    };
    let both = |hidden_peer: bool| {
        vec![
            sfact("w1", "out-a", 0),
            if hidden_peer {
                hidden_fact("peer1", "out-a", 100)
            } else {
                sfact("peer1", "out-a", 100)
            },
        ]
    };
    let mut boot = capture(1, None, vec![sfact("w1", "out-a", 0)], "w1");
    boot.held_windows = vec![HeldWindowRow {
        window: WindowId("peer1".to_owned()),
        ordinal: 0,
        output: Some(OutputId("out-a".to_owned())),
        has_native_workspace: false,
        diagnostic: None,
        kind: RowDiagnosticKind::Unreadable,
    }];
    let boot_reply = accepted(&mut engine, &boot);
    let source = row(&boot_reply, "w1").workspace.clone();
    // Read recovery: the held-at-bootstrap lifetime is adopted, not born.
    let recovered = accepted(&mut engine, &capture(2, None, both(false), "w1"));
    assert!(
        !admission_mint(&recovered, "peer1"),
        "held-at-bootstrap recovery must not mint: {:?}",
        recovered.focus_request,
    );
    let sent = accepted(
        &mut engine,
        &capture(
            3,
            Some(WorldCommand::SendNumbered {
                window: WindowSubject::Window(WindowId("peer1".to_owned())),
                source: SendSource::Explicit(out.clone()),
                index: 2,
                follow: false,
            }),
            both(false),
            "peer1",
        ),
    );
    let destination = row(&sent, "peer1").workspace.clone();
    let mut seen = capture(4, None, both(false), "w1");
    if let Some(transfer) = sent
        .transfers
        .iter()
        .find(|t| t.kind == crate::world_report::TransferKind::Window(WindowId("peer1".to_owned())))
    {
        seen.member_attempts.push(proving_attempt(
            &transfer.operation_id,
            "peer1",
            &source,
            &destination,
        ));
    }
    accepted(&mut engine, &seen);
    let reveal = hide_drop_reveal(&mut engine, 5, "peer1", &[], &source, &destination);
    assert!(
        !admission_mint(&reveal, "peer1"),
        "held-at-bootstrap reveal after domain drop must not mint: {:?}",
        reveal.focus_request,
    );
}

#[test]
fn bootstrap_held_scope_window_never_mints_on_recovery() {
    use crate::directional::WindowSubject;
    use crate::world_report::SendSource;

    // Full sequence: held scope at startup -> readable recovery ->
    // hidden on a destination -> domain dropped -> revealed. The
    // peer is spent from startup adoption onward, so no step mints.
    let out = OutputId("out-a".to_owned());
    let mut engine = engine_with_caps(caps_both());
    let capture = |seq, command: Option<WorldCommand>, windows, focused| {
        let mut r = report(
            seq,
            windows,
            command.as_ref().map(|_| seq),
            command,
            focused,
        );
        r.screens.push(screen("out-b", 800));
        r
    };
    let both = vec![sfact("w1", "out-a", 0), sfact("peer1", "out-a", 100)];
    let mut boot = capture(1, None, both.clone(), "w1");
    boot.screens.retain(|s| s.output.0 != "out-a");
    boot.held_screens = vec![crate::world_report::HeldScreenRow {
        output: OutputId("out-a".to_owned()),
        ordinal: 0,
        diagnostic: crate::world_report::RowDiagnostic {
            scope: crate::world_report::AuthorityScope::Output(OutputId("out-a".to_owned())),
            row: crate::world_report::RowDiagnosticLane::Screen,
            id: Some("out-a".to_owned()),
            kind: RowDiagnosticKind::Unreadable,
        },
    }];
    let boot_reply = accepted(&mut engine, &boot);
    // Positive hold proof: the startup reply itself carries a Hold
    // scope for out-a, held by the unreadable screen row.
    let ws_on_a = ring_ids(&boot_reply, "out-a")
        .into_iter()
        .next()
        .unwrap_or_default();
    assert!(
        boot_reply.scopes.iter().any(|status| {
            matches!(status.authority, ScopeAuthority::Hold(_))
                && (ws_on_a.is_empty()
                    || status
                        .scope
                        .covers_workspace(&OutputId("out-a".to_owned()), &ws_on_a))
        }),
        "bootstrap reply must positively carry a held out-a scope: {:?}",
        boot_reply.scopes,
    );
    let recovered = accepted(&mut engine, &capture(2, None, both.clone(), "w1"));
    assert!(
        !admission_mint(&recovered, "peer1"),
        "held-scope-at-bootstrap recovery must not mint: {:?}",
        recovered.focus_request,
    );
    assert_eq!(
        row(&recovered, "peer1").membership_authority,
        ScopeAuthority::Controlled,
        "recovery is readable and controlled"
    );
    let source = row(&recovered, "peer1").workspace.clone();
    let sent = accepted(
        &mut engine,
        &capture(
            3,
            Some(WorldCommand::SendNumbered {
                window: WindowSubject::Window(WindowId("peer1".to_owned())),
                source: SendSource::Explicit(out.clone()),
                index: 2,
                follow: false,
            }),
            both.clone(),
            "peer1",
        ),
    );
    let destination = row(&sent, "peer1").workspace.clone();
    assert_ne!(destination, source, "transfer must cross workspaces");
    let mut seen = capture(4, None, both.clone(), "w1");
    if let Some(transfer) = sent
        .transfers
        .iter()
        .find(|t| t.kind == crate::world_report::TransferKind::Window(WindowId("peer1".to_owned())))
    {
        seen.member_attempts.push(proving_attempt(
            &transfer.operation_id,
            "peer1",
            &source,
            &destination,
        ));
    }
    accepted(&mut engine, &seen);
    let reveal = hide_drop_reveal(&mut engine, 5, "peer1", &[], &source, &destination);
    assert!(
        !admission_mint(&reveal, "peer1"),
        "held-scope reveal after domain drop must not mint: {:?}",
        reveal.focus_request,
    );
}

#[test]
fn burst_loser_reveal_after_domain_drop_does_not_mint() {
    use crate::directional::WindowSubject;
    use crate::world_report::SendSource;

    let out = OutputId("out-a".to_owned());
    let mut engine = engine_with_caps(caps_both());
    let capture = |seq, command: Option<WorldCommand>, windows, focused| {
        let mut r = report(
            seq,
            windows,
            command.as_ref().map(|_| seq),
            command,
            focused,
        );
        r.screens.push(screen("out-b", 800));
        r
    };
    let all = vec![
        sfact("w1", "out-a", 0),
        sfact("loser", "out-a", 100),
        sfact("winner", "out-a", 200),
    ];
    let boot_reply = accepted(
        &mut engine,
        &capture(1, None, vec![sfact("w1", "out-a", 0)], "w1"),
    );
    let source = row(&boot_reply, "w1").workspace.clone();
    let burst = accepted(&mut engine, &capture(2, None, all.clone(), "w1"));
    assert!(
        admission_mint(&burst, "winner"),
        "burst winner keeps admission: {:?}",
        burst.focus_request,
    );
    let sent = accepted(
        &mut engine,
        &capture(
            3,
            Some(WorldCommand::SendNumbered {
                window: WindowSubject::Window(WindowId("loser".to_owned())),
                source: SendSource::Explicit(out.clone()),
                index: 2,
                follow: false,
            }),
            all.clone(),
            "loser",
        ),
    );
    let destination = row(&sent, "loser").workspace.clone();
    let mut seen = capture(4, None, all.clone(), "w1");
    if let Some(transfer) = sent
        .transfers
        .iter()
        .find(|t| t.kind == crate::world_report::TransferKind::Window(WindowId("loser".to_owned())))
    {
        seen.member_attempts.push(proving_attempt(
            &transfer.operation_id,
            "loser",
            &source,
            &destination,
        ));
    }
    accepted(&mut engine, &seen);
    let reveal = hide_drop_reveal(&mut engine, 5, "loser", &["winner"], &source, &destination);
    assert!(
        !admission_mint(&reveal, "loser"),
        "burst loser reveal after domain drop must not mint: {:?}",
        reveal.focus_request,
    );
}

#[test]
fn one_report_settled_float_transfer_reveal_does_not_mint() {
    use crate::directional::WindowSubject;
    use crate::world_report::SendSource;

    // The floater lives on a floating workspace, so it is never in
    // known_now and never spent before its transfer. The transfer
    // settles on the very next report (fast retirement): only the
    // settle report's admission marking can spend it.
    let out = OutputId("out-a".to_owned());
    let mut engine = engine_with_caps(caps_both());
    let capture = |seq, command: Option<WorldCommand>, windows, focused| {
        let mut r = report(
            seq,
            windows,
            command.as_ref().map(|_| seq),
            command,
            focused,
        );
        r.screens.push(screen("out-b", 800));
        r
    };
    let both = vec![sfact("w1", "out-a", 0), sfact("floater", "out-a", 100)];
    let boot_reply = accepted(
        &mut engine,
        &capture(1, None, vec![sfact("w1", "out-a", 0)], "w1"),
    );
    let source = row(&boot_reply, "w1").workspace.clone();
    let set_tiling = |tiled: bool| {
        Some(WorldCommand::SetWorkspaceTiling {
            output: out.clone(),
            workspace: WorkspaceId(source.clone()),
            tiled,
        })
    };
    accepted(
        &mut engine,
        &capture(2, set_tiling(false), vec![sfact("w1", "out-a", 0)], "w1"),
    );
    let arrived = accepted(&mut engine, &capture(3, None, both.clone(), "w1"));
    assert!(
        !admission_mint(&arrived, "floater"),
        "floating-workspace arrival must not mint: {:?}",
        arrived.focus_request,
    );
    let spent_before = engine.tx(|tx| tx.world.focus.admission_focus_spent.contains("floater"));
    assert!(
        !spent_before,
        "floater must be unspent before transfer (never known_now)"
    );
    let sent = accepted(
        &mut engine,
        &capture(
            4,
            Some(WorldCommand::SendNumbered {
                window: WindowSubject::Window(WindowId("floater".to_owned())),
                source: SendSource::Explicit(out.clone()),
                index: 2,
                follow: false,
            }),
            both.clone(),
            "floater",
        ),
    );
    let destination = row(&sent, "floater").workspace.clone();
    assert_ne!(destination, source, "transfer must cross workspaces");
    let transfer = sent
        .transfers
        .iter()
        .find(|t| {
            t.kind == crate::world_report::TransferKind::Window(WindowId("floater".to_owned()))
        })
        .expect("floating send issues a transfer");
    let mut seen = capture(5, None, both.clone(), "w1");
    seen.member_attempts.push(proving_attempt(
        &transfer.operation_id,
        "floater",
        &source,
        &destination,
    ));
    accepted(&mut engine, &seen);
    let retained_after = engine.tx(|tx| {
        tx.world.settlement.retained.iter().any(|retained| {
            matches!(&retained.target.kind, crate::world_report::TransferKind::Window(w) if w.0 == "floater")
        })
    });
    assert!(
        !retained_after,
        "transfer must retire on the first report after issue (fast settle)"
    );
    accepted(
        &mut engine,
        &capture(6, set_tiling(true), both.clone(), "w1"),
    );
    let reveal = hide_drop_reveal(&mut engine, 7, "floater", &[], &source, &destination);
    assert!(
        !admission_mint(&reveal, "floater"),
        "1-report settled transfer reveal must not mint: {:?}",
        reveal.focus_request,
    );
}

/// Shared setup for the unseen-settle transfer variants: `peer1` is
/// settled into the tiled destination first (so the destination domain
/// has a retained layout peer), then the unspent `floater` arrives on
/// the floating source workspace and is sent to that destination.
/// Returns the engine plus (source, destination, floater operation).
fn float_transfer_setup(
    follow: bool,
) -> (
    WorldEngine,
    String,
    String,
    String,
    Option<crate::world_report::FocusRequest>,
) {
    use crate::directional::WindowSubject;
    use crate::world_report::SendSource;

    let out = OutputId("out-a".to_owned());
    let mut engine = engine_with_caps(caps_both());
    let capture = |seq, command: Option<WorldCommand>, windows, focused| {
        let mut r = report(
            seq,
            windows,
            command.as_ref().map(|_| seq),
            command,
            focused,
        );
        r.screens.push(screen("out-b", 800));
        r
    };
    let send = |id: &str, follow| {
        Some(WorldCommand::SendNumbered {
            window: WindowSubject::Window(WindowId(id.to_owned())),
            source: SendSource::Explicit(out.clone()),
            index: 2,
            follow,
        })
    };
    let w1 = sfact("w1", "out-a", 0);
    let peer1 = sfact("peer1", "out-a", 100);
    let floater = sfact("floater", "out-a", 200);
    let boot_reply = accepted(&mut engine, &capture(1, None, vec![w1.clone()], "w1"));
    let source = row(&boot_reply, "w1").workspace.clone();
    accepted(
        &mut engine,
        &capture(2, None, vec![w1.clone(), peer1.clone()], "w1"),
    );
    let sent_peer = accepted(
        &mut engine,
        &capture(
            3,
            send("peer1", false),
            vec![w1.clone(), peer1.clone()],
            "peer1",
        ),
    );
    let destination = row(&sent_peer, "peer1").workspace.clone();
    assert_ne!(destination, source, "peer transfer must cross workspaces");
    let peer_op = sent_peer
        .transfers
        .iter()
        .find(|t| t.kind == crate::world_report::TransferKind::Window(WindowId("peer1".to_owned())))
        .expect("peer send issues a transfer")
        .operation_id
        .clone();
    let mut seen_peer = capture(4, None, vec![w1.clone(), peer1.clone()], "w1");
    seen_peer
        .member_attempts
        .push(proving_attempt(&peer_op, "peer1", &source, &destination));
    accepted(&mut engine, &seen_peer);
    let peer_retained = engine.tx(|tx| {
        tx.world.settlement.retained.iter().any(|retained| {
            matches!(&retained.target.kind, crate::world_report::TransferKind::Window(w) if w.0 == "peer1")
        })
    });
    assert!(!peer_retained, "peer transfer must retire on settle");
    accepted(
        &mut engine,
        &capture(
            5,
            Some(WorldCommand::SetWorkspaceTiling {
                output: out.clone(),
                workspace: WorkspaceId(source.clone()),
                tiled: false,
            }),
            vec![w1.clone(), peer1.clone()],
            "w1",
        ),
    );
    let arrived = accepted(
        &mut engine,
        &capture(
            6,
            None,
            vec![w1.clone(), peer1.clone(), floater.clone()],
            "w1",
        ),
    );
    assert!(
        !admission_mint(&arrived, "floater"),
        "floating-workspace arrival must not mint: {:?}",
        arrived.focus_request,
    );
    let spent_before = engine.tx(|tx| tx.world.focus.admission_focus_spent.contains("floater"));
    assert!(
        !spent_before,
        "floater must be unspent before transfer (never known_now)"
    );
    let sent = accepted(
        &mut engine,
        &capture(
            7,
            send("floater", follow),
            vec![w1.clone(), peer1.clone(), floater.clone()],
            "floater",
        ),
    );
    assert_eq!(
        row(&sent, "floater").workspace,
        destination,
        "floater must land on the destination holding peer1"
    );
    let floater_op = sent
        .transfers
        .iter()
        .find(|t| {
            t.kind == crate::world_report::TransferKind::Window(WindowId("floater".to_owned()))
        })
        .expect("floating send issues a transfer")
        .operation_id
        .clone();
    let issued_focus = sent.focus_request.clone();
    (engine, source, destination, floater_op, issued_focus)
}

fn floater_retained(engine: &mut WorldEngine) -> bool {
    engine.tx(|tx| {
        tx.world.settlement.retained.iter().any(|retained| {
            matches!(&retained.target.kind, crate::world_report::TransferKind::Window(w) if w.0 == "floater")
        })
    })
}

#[derive(Clone, Copy)]
enum UnseenSettle {
    Hidden,
    HeldScreen,
    HeldRow,
}

fn float_transfer_unseen_settle_reveal_does_not_mint(mode: UnseenSettle) {
    let out = OutputId("out-a".to_owned());
    let (mut engine, source, destination, floater_op, _) = float_transfer_setup(false);
    let capture = |seq, command: Option<WorldCommand>, windows, focused| {
        let mut r = report(
            seq,
            windows,
            command.as_ref().map(|_| seq),
            command,
            focused,
        );
        r.screens.push(screen("out-b", 800));
        r
    };
    let w1 = sfact("w1", "out-a", 0);
    let peer1 = sfact("peer1", "out-a", 100);
    let floater = sfact("floater", "out-a", 200);
    let mut settle = match mode {
        UnseenSettle::Hidden => capture(
            8,
            None,
            vec![
                w1.clone(),
                hidden_fact("peer1", "out-a", 100),
                hidden_fact("floater", "out-a", 200),
            ],
            "w1",
        ),
        UnseenSettle::HeldScreen => {
            let mut held = capture(
                8,
                None,
                vec![w1.clone(), peer1.clone(), floater.clone()],
                "w1",
            );
            held.screens.retain(|s| s.output.0 != "out-a");
            held.held_screens = vec![crate::world_report::HeldScreenRow {
                output: OutputId("out-a".to_owned()),
                ordinal: 0,
                diagnostic: crate::world_report::RowDiagnostic {
                    scope: crate::world_report::AuthorityScope::Output(OutputId(
                        "out-a".to_owned(),
                    )),
                    row: crate::world_report::RowDiagnosticLane::Screen,
                    id: Some("out-a".to_owned()),
                    kind: RowDiagnosticKind::Unreadable,
                },
            }];
            held
        }
        UnseenSettle::HeldRow => {
            let mut held = capture(8, None, vec![w1.clone(), peer1.clone()], "w1");
            held.held_windows = vec![HeldWindowRow {
                window: WindowId("floater".to_owned()),
                ordinal: 0,
                output: Some(OutputId("out-a".to_owned())),
                has_native_workspace: false,
                diagnostic: None,
                kind: RowDiagnosticKind::Unreadable,
            }];
            held
        }
    };
    settle.member_attempts.push(proving_attempt(
        &floater_op,
        "floater",
        &source,
        &destination,
    ));
    accepted(&mut engine, &settle);
    let mut seq = 9;
    if matches!(mode, UnseenSettle::HeldRow) {
        assert!(
            floater_retained(&mut engine),
            "held-row settle report cannot prove the transfer: the flight must hold for recovery"
        );
        accepted(
            &mut engine,
            &capture(
                seq,
                None,
                vec![w1.clone(), peer1.clone(), floater.clone()],
                "w1",
            ),
        );
        seq += 1;
        assert!(
            !floater_retained(&mut engine),
            "transfer must retire on the readable recovery report"
        );
    } else {
        assert!(
            !floater_retained(&mut engine),
            "transfer must retire on the unseen settle report"
        );
    }
    accepted(
        &mut engine,
        &capture(
            seq,
            Some(WorldCommand::SelectWorkspace {
                output: out.clone(),
                workspace: WorkspaceId(destination.clone()),
            }),
            vec![
                sfact("w1", "out-a", 0),
                hidden_fact("peer1", "out-a", 100),
                hidden_fact("floater", "out-a", 200),
            ],
            "w1",
        ),
    );
    seq += 1;
    let reveal = accepted(
        &mut engine,
        &capture(
            seq,
            None,
            vec![
                hidden_fact("w1", "out-a", 0),
                hidden_fact("peer1", "out-a", 100),
                floater.clone(),
            ],
            "floater",
        ),
    );
    assert!(
        !admission_mint(&reveal, "floater"),
        "reveal after unseen settle must not mint: {:?}",
        reveal.focus_request,
    );
}

#[test]
fn float_transfer_hidden_settle_reveal_does_not_mint() {
    float_transfer_unseen_settle_reveal_does_not_mint(UnseenSettle::Hidden);
}

#[test]
fn float_transfer_held_screen_settle_reveal_does_not_mint() {
    float_transfer_unseen_settle_reveal_does_not_mint(UnseenSettle::HeldScreen);
}

#[test]
fn float_transfer_held_row_settle_holds_until_recovery() {
    float_transfer_unseen_settle_reveal_does_not_mint(UnseenSettle::HeldRow);
}

#[test]
fn float_transfer_follow_visible_settle_keeps_current_focus() {
    // Follow owns focus explicitly at issue; settlement must spend
    // admission without replacing that pending request.
    let (mut engine, source, destination, floater_op, issued_focus) = float_transfer_setup(true);
    let issued = issued_focus.expect("follow send issues explicit focus");
    assert_eq!(
        issued.cause,
        crate::world_report::FocusRequestCause::ExplicitCommand,
        "follow issue must carry explicit focus: {issued:?}",
    );
    assert_eq!(
        issued.target,
        crate::world_report::FocusTarget::Window(WindowId("floater".to_owned())),
        "follow issue must name the mover: {issued:?}",
    );
    let pending_before = engine
        .tx(|tx| tx.world.focus.pending_focus.clone())
        .expect("follow issue retains pending focus");
    assert_eq!(
        pending_before.id, issued.id,
        "pending focus is the issued one"
    );
    let capture = |seq, command: Option<WorldCommand>, windows, focused| {
        let mut r = report(
            seq,
            windows,
            command.as_ref().map(|_| seq),
            command,
            focused,
        );
        r.screens.push(screen("out-b", 800));
        r
    };
    let mut settle = capture(
        8,
        None,
        vec![
            sfact("w1", "out-a", 0),
            sfact("peer1", "out-a", 100),
            sfact("floater", "out-a", 200),
        ],
        "w1",
    );
    settle.member_attempts.push(proving_attempt(
        &floater_op,
        "floater",
        &source,
        &destination,
    ));
    let settled = accepted(&mut engine, &settle);
    assert!(
        !floater_retained(&mut engine),
        "follow transfer must retire on the visible settle report"
    );
    assert!(
        !admission_mint(&settled, "floater"),
        "follow settle must not mint AutomaticAdmission: {:?}",
        settled.focus_request,
    );
    let pending_after = engine.tx(|tx| tx.world.focus.pending_focus.clone());
    assert_eq!(
        pending_after,
        Some(pending_before),
        "settle must keep the same pending explicit focus, not replace it",
    );
}

fn float_visible_capture(
    seq: u64,
    windows: Vec<crate::world_report::WindowFact>,
    focused: &str,
) -> crate::world_report::WorldReportV4 {
    let mut r = report(seq, windows, None, None, focused);
    r.screens.push(screen("out-b", 800));
    r
}

#[test]
fn float_transfer_visible_settle_fenced_by_held_sibling_no_mint() {
    let (mut engine, source, destination, floater_op, _) = float_transfer_setup(false);
    let mut settle = float_visible_capture(
        8,
        vec![sfact("w1", "out-a", 0), sfact("floater", "out-a", 200)],
        "w1",
    );
    settle.held_windows = vec![HeldWindowRow {
        window: WindowId("peer1".to_owned()),
        ordinal: 0,
        output: Some(OutputId("out-a".to_owned())),
        has_native_workspace: false,
        diagnostic: None,
        kind: RowDiagnosticKind::Unreadable,
    }];
    settle.member_attempts.push(proving_attempt(
        &floater_op,
        "floater",
        &source,
        &destination,
    ));
    let settled = accepted(&mut engine, &settle);
    assert!(
        !floater_retained(&mut engine),
        "visible arrival must retire despite held sibling fencing the sweep"
    );
    assert!(
        !admission_mint(&settled, "floater"),
        "fenced visible settle must not mint: {:?}",
        settled.focus_request,
    );
    let mut select = float_visible_capture(
        9,
        vec![
            sfact("w1", "out-a", 0),
            sfact("peer1", "out-a", 100),
            sfact("floater", "out-a", 200),
        ],
        "w1",
    );
    select.command = Some(WorldCommand::SelectWorkspace {
        output: OutputId("out-a".to_owned()),
        workspace: WorkspaceId(destination.clone()),
    });
    select.command_seq = Some(9);
    let readable = accepted(&mut engine, &select);
    assert!(
        !admission_mint(&readable, "floater"),
        "readable reveal after fenced settle must not mint: {:?}",
        readable.focus_request,
    );
    let after = accepted(
        &mut engine,
        &float_visible_capture(
            10,
            vec![
                sfact("w1", "out-a", 0),
                sfact("peer1", "out-a", 100),
                sfact("floater", "out-a", 200),
            ],
            "w1",
        ),
    );
    assert!(
        !admission_mint(&after, "floater"),
        "later reveal after fenced settle must not mint: {:?}",
        after.focus_request,
    );
}

#[test]
fn float_transfer_delayed_capture_at_floating_source_no_mint() {
    // Delayed capture still homes the mover on the floating source
    // (its fact is still on the source output); only the raw arrival
    // proof retires the flight on this report.
    let (mut engine, source, destination, floater_op, _) = float_cross_output_setup(false);
    let mut settle = float_visible_capture(
        5,
        vec![
            sfact("w1", "out-a", 0),
            sfact("floater", "out-a", 200),
            sfact("wb", "out-b", 800),
        ],
        "w1",
    );
    settle.member_attempts.push(cross_output_proving_attempt(
        &floater_op,
        &source,
        &destination,
    ));
    let settled = accepted(&mut engine, &settle);
    assert!(
        !floater_retained(&mut engine),
        "raw arrival proof must retire the flight despite delayed capture"
    );
    assert!(
        !admission_mint(&settled, "floater"),
        "delayed-capture settle must not mint: {:?}",
        settled.focus_request,
    );
    let next = accepted(
        &mut engine,
        &float_visible_capture(
            6,
            vec![
                sfact("w1", "out-a", 0),
                sfact("floater", "out-b", 800),
                sfact("wb", "out-b", 900),
            ],
            "w1",
        ),
    );
    assert!(
        !admission_mint(&next, "floater"),
        "target capture after delayed settle must not mint: {:?}",
        next.focus_request,
    );
}

fn float_cross_output_setup(
    follow: bool,
) -> (
    WorldEngine,
    String,
    String,
    String,
    Option<crate::world_report::FocusRequest>,
) {
    let out_a = OutputId("out-a".to_owned());
    let mut engine = engine_with_caps(caps_both());
    let capture = |seq, command: Option<WorldCommand>, windows, focused| {
        let mut r = report(
            seq,
            windows,
            command.as_ref().map(|_| seq),
            command,
            focused,
        );
        r.screens.push(screen("out-b", 800));
        r
    };
    let w1 = sfact("w1", "out-a", 0);
    let wb = sfact("wb", "out-b", 800);
    let floater = sfact("floater", "out-a", 200);
    let boot = accepted(
        &mut engine,
        &capture(1, None, vec![w1.clone(), wb.clone()], "w1"),
    );
    let source = row(&boot, "w1").workspace.clone();
    let destination = row(&boot, "wb").workspace.clone();
    accepted(
        &mut engine,
        &capture(
            2,
            Some(WorldCommand::SetWorkspaceTiling {
                output: out_a.clone(),
                workspace: WorkspaceId(source.clone()),
                tiled: false,
            }),
            vec![w1.clone(), wb.clone()],
            "w1",
        ),
    );
    let arrived = accepted(
        &mut engine,
        &capture(3, None, vec![w1.clone(), wb.clone(), floater.clone()], "w1"),
    );
    assert!(
        !admission_mint(&arrived, "floater"),
        "floating-workspace arrival must not mint: {:?}",
        arrived.focus_request,
    );
    assert!(
        !engine.tx(|tx| tx.world.focus.admission_focus_spent.contains("floater")),
        "floater must be unspent before the cross-output send"
    );
    let sent = accepted(
        &mut engine,
        &capture(
            4,
            Some(WorldCommand::Send {
                window: crate::directional::WindowSubject::Window(WindowId("floater".to_owned())),
                target_output: OutputId("out-b".to_owned()),
                target_workspace: WorkspaceId(destination.clone()),
                follow,
            }),
            vec![w1.clone(), wb.clone(), floater.clone()],
            "floater",
        ),
    );
    assert_eq!(row(&sent, "floater").output.0, "out-b");
    assert_eq!(row(&sent, "floater").workspace, destination);
    let op = sent
        .transfers
        .iter()
        .find(|t| {
            t.kind == crate::world_report::TransferKind::Window(WindowId("floater".to_owned()))
        })
        .expect("cross-output send issues a transfer")
        .operation_id
        .clone();
    let issued_focus = sent.focus_request.clone();
    (engine, source, destination, op, issued_focus)
}

fn cross_output_proving_attempt(
    operation_id: &str,
    source: &str,
    destination: &str,
) -> crate::world_report::MemberAttempt {
    crate::world_report::MemberAttempt {
        operation_id: operation_id.to_owned(),
        window: WindowId("floater".to_owned()),
        target_output: OutputId("out-b".to_owned()),
        target_workspace: destination.to_owned(),
        disposition: FrameSetter::Accepted.into(),
        pre: Some(crate::world_report::WorkspaceRef::Logical {
            output: OutputId("out-a".to_owned()),
            workspace: WorkspaceId(source.to_owned()),
        }),
        post: Some(crate::world_report::WorkspaceRef::Logical {
            output: OutputId("out-b".to_owned()),
            workspace: WorkspaceId(destination.to_owned()),
        }),
        attempt_ms: 7,
    }
}

#[test]
fn float_cross_output_visible_settle_without_follow_no_focus() {
    let (mut engine, source, destination, op, _) = float_cross_output_setup(false);
    assert!(floater_retained(&mut engine), "cross-output flight is live");
    let mut settle = float_visible_capture(
        5,
        vec![
            sfact("w1", "out-a", 0),
            sfact("floater", "out-b", 800),
            sfact("wb", "out-b", 900),
        ],
        "w1",
    );
    settle
        .member_attempts
        .push(cross_output_proving_attempt(&op, &source, &destination));
    let settled = accepted(&mut engine, &settle);
    assert!(
        !floater_retained(&mut engine),
        "one-report visible cross-output arrival must retire the flight"
    );
    assert!(
        !admission_mint(&settled, "floater"),
        "one-report visible settle without follow must not mint: {:?}",
        settled.focus_request,
    );
    assert!(
        !settled.focus_request.as_ref().is_some_and(|request| {
            request.target
                == crate::world_report::FocusTarget::Window(WindowId("floater".to_owned()))
        }),
        "settle without follow must not focus the mover: {:?}",
        settled.focus_request,
    );
}

#[test]
fn float_cross_output_follow_issues_explicit_focus() {
    let (_engine, _source, _destination, _op, issued_focus) = float_cross_output_setup(true);
    let issued = issued_focus.expect("cross-output follow issues a focus request");
    assert_eq!(
        issued.cause,
        crate::world_report::FocusRequestCause::ExplicitCommand,
        "cross-output follow must issue explicit focus: {issued:?}",
    );
    assert_eq!(
        issued.target,
        crate::world_report::FocusTarget::Window(WindowId("floater".to_owned())),
        "cross-output follow must name the mover: {issued:?}",
    );
}
