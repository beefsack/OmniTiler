//! Geometry regression: sending to a hidden workspace must freeze the
//! mover's tile as it will be once known hidden tiled peers are revealed.
//! Helpers come from the parent visibility module.

use super::*;

#[test]
fn revealing_on_the_provisional_output_does_not_change_the_reply() {
    let mut engine = engine_with_caps(caps_both());
    let capture = |seq, new_window| {
        let mut windows = vec![sfact("resident", "out-a", 50), sfact("peer", "out-b", 900)];
        windows.extend(new_window);
        let mut report = report(seq, windows, None, None, "resident");
        report.cursor = Some((100, 100));
        two_screens(&mut report);
        report
    };
    accepted(&mut engine, &capture(1, None));
    let mut newcomer = hidden_fact("newcomer", "out-a", 200);
    newcomer.visibility.suppression_owned = Some(false);
    accepted(&mut engine, &capture(2, Some(newcomer)));
    let mut control = engine.clone();
    assert!(
        control
            .world
            .workspace
            .hidden_fresh_homes
            .remove(&WindowId("newcomer".into()))
    );

    let reveal = capture(3, Some(sfact("newcomer", "out-a", 200)));
    let expected = accepted(&mut control, &reveal);
    let actual = accepted(&mut engine, &reveal);
    assert_eq!(actual, expected);
    assert!(actual.transfers.is_empty());
}

fn reveal_hidden_tiled_peers(
    settled: bool,
    follow: bool,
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
    let mut seen = capture(seq + 1, None, facts(false), "mover");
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

struct HiddenDest {
    engine: WorldEngine,
    seq: u64,
    source: String,
    dest: String,
    pre_hide: std::collections::BTreeMap<String, crate::geometry::Rect>,
}

fn all_visible() -> Vec<WindowFact> {
    vec![
        sfact("mover", "out-a", 0),
        sfact("source-peer", "out-a", 100),
        sfact("peer1", "out-a", 200),
        sfact("peer2", "out-a", 300),
        sfact("peer3", "out-a", 400),
    ]
}

fn dest_hidden() -> Vec<WindowFact> {
    let mut v = all_visible();
    for f in &mut v[2..] {
        *f = hidden_fact(&f.window.0.clone(), "out-a", 200);
    }
    v
}

fn send_numbered(id: &str, follow: bool) -> WorldCommand {
    WorldCommand::SendNumbered {
        window: crate::directional::WindowSubject::Window(WindowId(id.to_owned())),
        source: crate::world_report::SendSource::Explicit(OutputId("out-a".to_owned())),
        index: 2,
        follow,
    }
}

fn build_hidden_dest() -> HiddenDest {
    let mut engine = engine_with_caps(caps_both());
    let boot = plain(&mut engine, 1, all_visible(), "mover");
    let source = row(&boot, "mover").workspace.clone();
    let dest = ring_ids(&boot, "out-a")[1].clone();
    let mut seq = 2u64;
    for id in ["peer1", "peer2", "peer3"] {
        let sent = accepted(
            &mut engine,
            &report(
                seq,
                all_visible(),
                Some(seq),
                Some(send_numbered(id, false)),
                id,
            ),
        );
        assert_eq!(row(&sent, id).workspace, dest, "send {id} to dest");
        let mut seen = report(seq + 1, all_visible(), None, None, "mover");
        if let Some(transfer) = sent
            .transfers
            .iter()
            .find(|t| t.kind == crate::world_report::TransferKind::Window(WindowId(id.to_owned())))
        {
            seen.member_attempts
                .push(proving_attempt(&transfer.operation_id, id, &source, &dest));
        }
        accepted(&mut engine, &seen);
        seq += 2;
    }
    // View destination and settle.
    accepted(
        &mut engine,
        &report(
            seq,
            all_visible(),
            Some(seq),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: WorkspaceId(dest.clone()),
            }),
            "peer2",
        ),
    );
    seq += 1;
    for _ in 0..2 {
        plain(&mut engine, seq, all_visible(), "peer2");
        seq += 1;
    }
    // Non-default nested shape: toggle peer2 orientation.
    let oriented = accepted(
        &mut engine,
        &report(
            seq,
            all_visible(),
            Some(seq),
            Some(WorldCommand::Operation(
                crate::boundary::CoreCommand::ToggleOrientation {
                    window: crate::directional::WindowSubject::Window(WindowId("peer2".to_owned())),
                },
            )),
            "peer2",
        ),
    );
    seq += 1;
    let mut pre_hide = std::collections::BTreeMap::new();
    for id in ["peer1", "peer2", "peer3"] {
        pre_hide.insert(
            id.to_owned(),
            row(&oriented, id).effective_frame.expect("pre-hide frame"),
        );
    }
    let settled = plain(&mut engine, seq, all_visible(), "peer2");
    seq += 1;
    for id in ["peer1", "peer2", "peer3"] {
        pre_hide.insert(
            id.to_owned(),
            row(&settled, id).effective_frame.expect("settled frame"),
        );
    }
    // Switch home, then hide destination peers under owned suppression.
    accepted(
        &mut engine,
        &report(
            seq,
            all_visible(),
            Some(seq),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: WorkspaceId(source.clone()),
            }),
            "mover",
        ),
    );
    seq += 1;
    for _ in 0..2 {
        plain(&mut engine, seq, dest_hidden(), "mover");
        seq += 1;
    }
    HiddenDest {
        engine,
        seq,
        source,
        dest,
        pre_hide,
    }
}

#[test]
fn owned_follow_freezes_the_tile_for_known_hidden_destination_peers() {
    for settled in [false, true] {
        let (issue, reveal) = reveal_hidden_tiled_peers(settled, true);
        let focus = issue
            .focus_request
            .as_ref()
            .expect("send-follow issues focus");
        let members = &focus.after_shown.as_ref().expect("frozen arrival").members;
        assert!(members.iter().any(|m| m.win.0 == "mover"), "mover frozen");
        assert_eq!(
            row(&issue, "mover").effective_frame,
            row(&reveal, "mover").effective_frame,
            "settled={settled}: reveal of known tiled peers alone must not invalidate the mover's tile",
        );
    }
}

/// Shared reveal tail for the migration and swap scenarios: every
/// listed tile rebases exactly `+800` (out-a to out-b) after reveal.
fn assert_tiles_rebased_to_out_b(
    reply: &crate::world_report::WorldReplyV4,
    pre: &std::collections::BTreeMap<String, Rect>,
    ids: &[&str],
    label: &str,
) {
    for id in ids {
        let expected = Rect {
            x: pre[*id].x + 800,
            ..pre[*id]
        };
        assert_eq!(
            row(reply, id).effective_frame,
            Some(expected),
            "{label}: {id} tile rebased to out-b exactly"
        );
    }
}

fn assert_suppressed_rows(reply: &crate::world_report::WorldReplyV4, ids: &[&str]) {
    for id in ids {
        let r = row(reply, id);
        assert_eq!(
            r.effective_frame, None,
            "{id} publishes no frame while suppressed"
        );
        assert_eq!(
            r.allocation, None,
            "{id} publishes no allocation while suppressed"
        );
        // The tiled publish lane gives suppressed rows Untouched; the
        // held-scope lane (missing/held facts) gives Hold(Unreadable).
        // Neither is Controlled, and neither is a clamp hold.
        assert_ne!(
            r.frame_authority,
            ScopeAuthority::Controlled,
            "{id} holds no frame-write authority while suppressed"
        );
        assert_ne!(
            r.frame_authority,
            ScopeAuthority::Hold(crate::world_report::HoldReason::ConstraintClamp),
            "{id} suppressed row must not carry a clamp hold"
        );
        assert_eq!(
            r.frame_operation, None,
            "{id} publishes no frame operation while suppressed"
        );
        assert!(
            r.state.is_empty(),
            "{id} publishes no state/clear target while suppressed: {:?}",
            r.state
        );
    }
}

fn focus_target(reply: &crate::world_report::WorldReplyV4) -> Option<String> {
    reply
        .focus_request
        .as_ref()
        .and_then(|f| f.target.window_id())
        .map(|w| w.0.clone())
}

/// Send `mover` to the hidden destination and reveal every tile.
/// Returns (issue, reveal).
fn send_mover_to_hidden_dest(
    h: &mut HiddenDest,
    follow: bool,
) -> (
    crate::world_report::WorldReplyV4,
    crate::world_report::WorldReplyV4,
) {
    let issue = accepted(
        &mut h.engine,
        &report(
            h.seq,
            dest_hidden(),
            Some(h.seq),
            Some(send_numbered("mover", follow)),
            "mover",
        ),
    );
    h.seq += 1;
    let mut seen = report(h.seq, all_visible(), None, None, "mover");
    if let Some(transfer) = issue
        .transfers
        .iter()
        .find(|t| t.kind == crate::world_report::TransferKind::Window(WindowId("mover".to_owned())))
    {
        seen.member_attempts.push(proving_attempt(
            &transfer.operation_id,
            "mover",
            &h.source,
            &h.dest,
        ));
    }
    let reveal = accepted(&mut h.engine, &seen);
    h.seq += 1;
    (issue, reveal)
}

#[test]
fn hidden_workspace_preserves_order_nested_shape_and_ratios_across_send() {
    for follow in [false, true] {
        let mut h = build_hidden_dest();
        let pre = h.pre_hide.clone();
        // Pre-hide shape is nested: left column split peer1/peer2, peer3
        // full-height on the right (not a flat three-way split).
        assert_eq!(pre["peer1"].x, pre["peer2"].x, "left column shares x");
        assert_eq!(pre["peer1"].w, pre["peer2"].w, "left column shares width");
        assert_eq!(pre["peer1"].h, pre["peer2"].h, "left column equal halves");
        assert!(pre["peer1"].y < pre["peer2"].y, "peer1 above peer2");
        assert_eq!(pre["peer3"].y, pre["peer1"].y, "peer3 spans from top");
        assert!(
            pre["peer3"].h > pre["peer1"].h && pre["peer3"].x > pre["peer1"].x,
            "peer3 is the full-height right leaf: {pre:?}"
        );

        let (issue, reveal) = send_mover_to_hidden_dest(&mut h, follow);
        if follow {
            let focus = issue
                .focus_request
                .as_ref()
                .expect("send-follow issues focus");
            let frozen_members = &focus.after_shown.as_ref().expect("frozen arrival").members;
            assert!(
                frozen_members.iter().any(|m| m.win.0 == "mover"),
                "mover frozen"
            );
            assert_eq!(
                row(&issue, "mover").effective_frame,
                row(&reveal, "mover").effective_frame,
                "follow: mover tile survives reveal unchanged"
            );
        }
        // Untouched leaves keep their exact pre-hide tiles despite the
        // mover joining the destination tree.
        assert_eq!(
            row(&reveal, "peer1").effective_frame,
            Some(pre["peer1"]),
            "follow={follow} peer1 exact"
        );
        assert_eq!(
            row(&reveal, "peer3").effective_frame,
            Some(pre["peer3"]),
            "follow={follow} peer3 exact"
        );
        // The mover joins peer2's cell as an equal sibling: order is
        // peer2 then mover, and together they exactly refill peer2's
        // pre-hide rectangle (nested shape and ratio preserved).
        let p2 = row(&reveal, "peer2").effective_frame.expect("peer2 tile");
        let mv = row(&reveal, "mover").effective_frame.expect("mover tile");
        assert_eq!(p2.x, pre["peer2"].x, "peer2 keeps its cell origin");
        assert_eq!(p2.y, pre["peer2"].y);
        assert_eq!(p2.h, pre["peer2"].h, "peer2 keeps its cell height");
        assert_eq!(mv.y, p2.y);
        assert_eq!(mv.h, p2.h);
        assert_eq!(p2.w, mv.w, "mover splits peer2's cell evenly");
        assert_eq!(
            mv.x + mv.w,
            pre["peer2"].x + pre["peer2"].w,
            "pair refills peer2 cell exactly"
        );
        assert!(
            mv.x > p2.x,
            "mover lands right of peer2 (insertion order kept)"
        );
        // A settled follow-up report converges on the same tiles
        // (reflowed hidden peers wake without a stale frozen target).
        let settled = plain(&mut h.engine, h.seq, all_visible(), "mover");
        h.seq += 1;
        for id in ["peer1", "peer2", "peer3", "mover"] {
            assert_eq!(
                row(&settled, id).effective_frame,
                row(&reveal, id).effective_frame,
                "follow={follow} {id} stable after reveal"
            );
            assert_eq!(
                row(&settled, id).frame_authority,
                ScopeAuthority::Controlled,
                "follow={follow} {id} controlled after reveal"
            );
        }
    }
}

#[test]
fn suppressed_tiled_leaves_publish_no_frame_and_freeze_null_on_select() {
    let mut h = build_hidden_dest();
    let pre = h.pre_hide.clone();
    let hidden = plain(&mut h.engine, h.seq, dest_hidden(), "mover");
    h.seq += 1;
    assert_suppressed_rows(&hidden, &["peer1", "peer2", "peer3"]);
    assert!(
        hidden.workspaces.iter().any(|w| w.id == h.dest),
        "hidden-tiled-only workspace is not retired while suppressed"
    );

    // Plain select of the hidden destination: suppressed peers still
    // freeze in the arrival snapshot, never with a stale tile.
    let select = accepted(
        &mut h.engine,
        &report(
            h.seq,
            dest_hidden(),
            Some(h.seq),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: WorkspaceId(h.dest.clone()),
            }),
            "mover",
        ),
    );
    h.seq += 1;
    let shown = select
        .focus_request
        .as_ref()
        .expect("plain select of the hidden destination issues a frozen arrival")
        .after_shown
        .as_ref()
        .expect("frozen arrival present");
    for peer in ["peer1", "peer2", "peer3"] {
        assert!(
            shown.members.iter().any(|member| member.win.0 == peer),
            "{peer} freezes while suppressed"
        );
    }
    // Wake on reveal: frames publish immediately as Controlled (no
    // burst/clamp pollution carried from the suppressed period) and
    // restore the exact pre-hide tiles.
    let reveal = plain(&mut h.engine, h.seq, all_visible(), "peer1");
    h.seq += 1;
    for id in ["peer1", "peer2", "peer3"] {
        assert_eq!(
            row(&reveal, id).effective_frame,
            Some(pre[id]),
            "{id} exact pre-hide tile on reveal"
        );
        assert_eq!(row(&reveal, id).frame_authority, ScopeAuthority::Controlled);
    }
}

#[test]
fn explicit_minimize_close_and_exclusion_reflow_suppressed_survivors() {
    for case in ["minimize", "close", "exclude"] {
        let mut h = build_hidden_dest();
        let pre = h.pre_hide.clone();
        let target = if case == "close" { "peer3" } else { "peer1" };
        let survivor = if case == "close" { "peer1" } else { "peer2" };
        let mut windows = dest_hidden();
        let mut closed = Vec::new();
        match case {
            "minimize" => {
                let f = windows.iter_mut().find(|f| f.window.0 == target).unwrap();
                f.minimized = Some(true);
                f.host_hidden = Some(false);
            }
            "close" => {
                windows.retain(|f| f.window.0 != target);
                closed.push(WindowId(target.to_owned()));
            }
            _ => {
                let f = windows.iter_mut().find(|f| f.window.0 == target).unwrap();
                f.managed = Some(false);
            }
        }
        let mut report = report(h.seq, windows, None, None, "mover");
        report.closed = closed;
        let acted = accepted(&mut h.engine, &report);
        h.seq += 1;
        // The remaining suppressed peer still publishes nothing.
        assert_suppressed_rows(&acted, &[survivor]);

        // Reveal: the acted-on leaf is gone from the tile tree and the
        // survivor reflowed into the freed cell.
        let mut reveal_windows = all_visible();
        if case == "close" {
            reveal_windows.retain(|f| f.window.0 != target);
        }
        if case == "minimize" {
            reveal_windows
                .iter_mut()
                .find(|f| f.window.0 == target)
                .unwrap()
                .minimized = Some(true);
        }
        if case == "exclude" {
            reveal_windows
                .iter_mut()
                .find(|f| f.window.0 == target)
                .unwrap()
                .managed = Some(false);
        }
        let reveal = plain(&mut h.engine, h.seq, reveal_windows, "mover");
        h.seq += 1;
        let frame = row(&reveal, survivor)
            .effective_frame
            .expect("survivor tile");
        match case {
            "close" => {
                assert!(
                    reveal.windows.iter().all(|r| r.lifetime.0 != target),
                    "closed peer3 has no row"
                );
                assert!(
                    frame.w > pre[survivor].w,
                    "survivor widened into peer3 cell: {frame:?}"
                );
            }
            _ => {
                assert_eq!(
                    frame,
                    crate::geometry::Rect {
                        x: pre[survivor].x,
                        y: pre["peer1"].y,
                        w: pre[survivor].w,
                        h: pre["peer3"].h
                    },
                    "{case}: survivor reflows over peer1 cell"
                );
                assert_ne!(
                    reveal
                        .windows
                        .iter()
                        .find(|r| r.lifetime.0 == target)
                        .and_then(|r| r.effective_frame),
                    Some(pre[target]),
                    "{case}: acted-on leaf does not keep its old tile"
                );
            }
        }
    }
}

#[test]
fn missing_and_held_facts_retain_suppressed_leaf_but_never_park_a_visible_one() {
    // Retention: already-suppressed peers survive a missing fact
    // (incomplete inventory) and a held/unreadable fact, publishing
    // no writes, and restore exact tiles on reveal.
    let mut h = build_hidden_dest();
    let pre = h.pre_hide.clone();
    // peer1's fact is missing entirely; peer2's fact is present but
    // unreadable (no rect, classified hold). A send-stay arrival of
    // `mover` on the destination forces its reconcile sweep in the
    // same report, so retention must survive the sweep itself.
    let mut windows = dest_hidden();
    windows.retain(|f| f.window.0 != "peer1");
    windows
        .iter_mut()
        .find(|f| f.window.0 == "peer2")
        .unwrap()
        .rect = None;
    let mut held_report = report(
        h.seq,
        windows,
        Some(h.seq),
        Some(send_numbered("mover", false)),
        "mover",
    );
    held_report.inventory_complete = false;
    held_report.held_windows = vec![crate::world_report::HeldWindowRow {
        window: WindowId("peer1".to_owned()),
        ordinal: 0,
        output: Some(OutputId("out-a".to_owned())),
        has_native_workspace: false,
        diagnostic: None,
        kind: crate::world_report::RowDiagnosticKind::Unreadable,
    }];
    let retained = accepted(&mut h.engine, &held_report);
    h.seq += 1;
    assert_suppressed_rows(&retained, &["peer1", "peer2", "peer3"]);
    // Retention is specifically suppressed-leaf retention (not the
    // user-minimise lane): both the missing-fact and held-fact peers
    // stay in `suppressed_leaves` with no minimise restore slot.
    let dest_key = crate::session::DomainKey {
        output: OutputId("out-a".to_owned()),
        workspace: WorkspaceId(h.dest.clone()),
    };
    for id in ["peer1", "peer2"] {
        let window = WindowId(id.to_owned());
        assert!(
            h.engine
                .world
                .layout()
                .has_suppressed_leaf(&dest_key, &window),
            "{id} retained as suppressed leaf"
        );
        assert!(
            !h.engine
                .world
                .layout()
                .has_minimized_slot(&dest_key, &window),
            "{id} not diverted to the minimise lane"
        );
    }
    let mut seen = report(h.seq, all_visible(), None, None, "mover");
    if let Some(transfer) = retained
        .transfers
        .iter()
        .find(|t| t.kind == crate::world_report::TransferKind::Window(WindowId("mover".to_owned())))
    {
        seen.member_attempts.push(proving_attempt(
            &transfer.operation_id,
            "mover",
            &h.source,
            &h.dest,
        ));
    }
    let reveal = accepted(&mut h.engine, &seen);
    h.seq += 1;
    // peer1/peer3 keep exact tiles; peer2 split its cell with the
    // arriving mover (shape-test geometry), proving retention
    // through the sweep rather than a minimise-lane restore.
    assert_eq!(
        row(&reveal, "peer1").effective_frame,
        Some(pre["peer1"]),
        "peer1 retained across missing fact"
    );
    assert_eq!(
        row(&reveal, "peer3").effective_frame,
        Some(pre["peer3"]),
        "peer3 retained"
    );
    let p2 = row(&reveal, "peer2").effective_frame.expect("peer2 tile");
    let _mv = row(&reveal, "mover").effective_frame.expect("mover tile");
    assert_eq!(
        p2.x, pre["peer2"].x,
        "peer2 keeps its cell origin after retention"
    );
    assert_eq!(
        p2.y, pre["peer2"].y,
        "peer2 keeps its cell row after retention"
    );

    // No entry without positive proof: visible tiles on an away
    // workspace stay visible tiles across absence and hold; they
    // never publish the suppressed null frame.
    let mut engine = engine_with_caps(caps_both());
    let boot = plain(&mut engine, 1, vec![sfact("w1", "out-a", 0)], "w1");
    let _ = boot;
    let boot2 = plain(
        &mut engine,
        2,
        vec![sfact("w1", "out-a", 0), sfact("w2", "out-a", 100)],
        "w1",
    );
    let _ = boot2;
    // Switch away with facts still visible (no suppression proof).
    accepted(
        &mut engine,
        &report(
            3,
            vec![sfact("w1", "out-a", 0), sfact("w2", "out-a", 100)],
            Some(3),
            Some(WorldCommand::SelectNumbered {
                output: Some(OutputId("out-a".to_owned())),
                index: 2,
            }),
            "",
        ),
    );
    let mut absent = report(4, vec![sfact("w2", "out-a", 100)], None, None, "");
    absent.inventory_complete = false;
    let _ = accepted(&mut engine, &absent);
    let back = plain(
        &mut engine,
        5,
        vec![sfact("w1", "out-a", 0), sfact("w2", "out-a", 100)],
        "",
    );
    assert!(
        row(&back, "w1").effective_frame.is_some(),
        "visible leaf never parks on absence: {back:?}"
    );
    assert!(row(&back, "w2").effective_frame.is_some());
}

#[test]
fn partial_reveal_visible_only_consumers_ignore_still_hidden_tiles() {
    let mut h = build_hidden_dest();
    // Select destination with only peer1 revealed; peer2/peer3 stay
    // suppression-hidden.
    let mut windows = dest_hidden();
    windows[2] = sfact("peer1", "out-a", 200);
    let selected = accepted(
        &mut h.engine,
        &report(
            h.seq,
            windows.clone(),
            Some(h.seq),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: WorkspaceId(h.dest.clone()),
            }),
            "peer1",
        ),
    );
    h.seq += 1;
    assert_suppressed_rows(&selected, &["peer2", "peer3"]);
    assert!(
        row(&selected, "peer1").effective_frame.is_some(),
        "revealed peer publishes its tile"
    );
    let shown = selected
        .focus_request
        .as_ref()
        .expect("partial-reveal select issues a frozen arrival")
        .after_shown
        .as_ref()
        .expect("frozen arrival present");
    for peer in ["peer2", "peer3"] {
        assert!(
            shown.members.iter().any(|member| member.win.0 == peer),
            "{peer} still freezes while suppressed"
        );
    }
    // Directional focus from the revealed tile must not land on a
    // still-hidden tile, and a directional command naming a hidden
    // subject grants nothing.
    for (subject, direction) in [
        ("peer1", crate::directional::Direction::Right),
        ("peer2", crate::directional::Direction::Right),
        ("peer1", crate::directional::Direction::Down),
    ] {
        let reply = accepted(
            &mut h.engine,
            &report(
                h.seq,
                windows.clone(),
                Some(h.seq),
                Some(WorldCommand::FocusDirectional {
                    window: crate::world_report::FocusDirectionalSubject::Window(WindowId(
                        subject.to_owned(),
                    )),
                    direction,
                }),
                "peer1",
            ),
        );
        h.seq += 1;
        let target = focus_target(&reply);
        assert_ne!(
            target.as_deref(),
            Some("peer2"),
            "{subject} directional must not target hidden peer2"
        );
        assert_ne!(
            target.as_deref(),
            Some("peer3"),
            "{subject} directional must not target hidden peer3"
        );
    }
    // Directional move of the revealed tile must not swap/move a
    // hidden tile either.
    let moved = accepted(
        &mut h.engine,
        &report(
            h.seq,
            windows.clone(),
            Some(h.seq),
            Some(WorldCommand::MoveDirectional {
                window: crate::directional::WindowSubject::Window(WindowId("peer1".to_owned())),
                direction: crate::directional::Direction::Right,
                same_axis: crate::directional::SameAxisMove::SwapWithNeighbor,
            }),
            "peer1",
        ),
    );
    h.seq += 1;
    assert!(
        moved
            .transfers
            .iter()
            .all(|t| !format!("{:?}", t.kind).contains("peer2")
                && !format!("{:?}", t.kind).contains("peer3")),
        "move must not act on hidden tiles: {:?}",
        moved.transfers
    );
    assert_suppressed_rows(&moved, &["peer2", "peer3"]);
}

fn two_screens(r: &mut WorldReportV4) {
    r.screens = vec![screen("out-a", 0), screen("out-b", 800)];
}

#[test]
fn unplug_and_return_carry_mixed_hidden_tiled_and_float() {
    let float_frame = rect(900, 100, 200, 150);
    let mut engine = engine_with_caps(caps_both());
    let visible_b = |float_rect: Rect| {
        vec![
            sfact("peer1", "out-b", 800),
            sfact("peer2", "out-b", 900),
            {
                let mut f = sfact("floater", "out-b", 900);
                f.rect = Some(float_rect);
                f
            },
        ]
    };
    let mut boot = report(1, visible_b(float_frame), None, None, "peer1");
    two_screens(&mut boot);
    accepted(&mut engine, &boot);
    let mut float_report = report(
        2,
        visible_b(float_frame),
        Some(2),
        Some(WorldCommand::Operation(
            crate::boundary::CoreCommand::ToggleFloat {
                window: crate::directional::WindowSubject::Window(WindowId("floater".to_owned())),
                float_rect: Some(float_frame),
            },
        )),
        "peer1",
    );
    two_screens(&mut float_report);
    accepted(&mut engine, &float_report);
    let mut settle = report(3, visible_b(float_frame), None, None, "peer1");
    two_screens(&mut settle);
    let settled = accepted(&mut engine, &settle);
    let pre1 = row(&settled, "peer1").effective_frame.expect("peer1 tile");
    let pre2 = row(&settled, "peer2").effective_frame.expect("peer2 tile");
    assert_eq!(row(&settled, "floater").effective_frame, Some(float_frame));

    // Switch the out-b view away and hide its tiles + float.
    let mut away = report(
        4,
        visible_b(float_frame),
        Some(4),
        Some(WorldCommand::SelectNumbered {
            output: Some(OutputId("out-b".to_owned())),
            index: 2,
        }),
        "",
    );
    two_screens(&mut away);
    accepted(&mut engine, &away);
    let hidden_b = {
        let mut v = visible_b(float_frame);
        for f in &mut v {
            f.visibility.visible = Some(false);
            f.visibility.suppression_owned = Some(true);
            f.host_hidden = Some(true);
        }
        v
    };
    let mut parked = report(5, hidden_b.clone(), None, None, "");
    two_screens(&mut parked);
    let parked_reply = accepted(&mut engine, &parked);
    assert_suppressed_rows(&parked_reply, &["peer1", "peer2"]);
    assert_eq!(
        row(&parked_reply, "floater").effective_frame,
        None,
        "float suppressed too"
    );

    // Unplug out-b: tiles and float land on out-a with geometry
    // carried (tiles rebased to the survivor origin, float exact).
    let mut unplugged = report(
        6,
        vec![sfact("peer1", "out-a", 0), sfact("peer2", "out-a", 100), {
            let mut f = sfact("floater", "out-a", 500);
            f.rect = Some(rect(500, 200, 111, 77));
            f
        }],
        None,
        None,
        "peer1",
    );
    unplugged.screens = vec![screen("out-a", 0)];
    let unplugged_reply = accepted(&mut engine, &unplugged);
    let shifted = |r: Rect| Rect { x: r.x - 800, ..r };
    assert_eq!(
        row(&unplugged_reply, "peer1").effective_frame,
        Some(shifted(pre1)),
        "peer1 tile carried to survivor"
    );
    assert_eq!(
        row(&unplugged_reply, "peer2").effective_frame,
        Some(shifted(pre2)),
        "peer2 tile carried to survivor"
    );
    assert!(row(&unplugged_reply, "floater").floating);
    assert_eq!(
        row(&unplugged_reply, "floater").effective_frame,
        Some(float_frame),
        "float geometry exact across unplug"
    );

    // Return out-b: both sets survive with geometry intact.
    let mut returned = report(7, visible_b(float_frame), None, None, "peer1");
    two_screens(&mut returned);
    let returned_reply = accepted(&mut engine, &returned);
    assert!(row(&returned_reply, "floater").floating);
    assert_eq!(
        row(&returned_reply, "floater").effective_frame,
        Some(float_frame),
        "float exact after return"
    );
    assert!(
        row(&returned_reply, "peer1").effective_frame.is_some(),
        "tiled peer alive after return"
    );
    assert!(
        row(&returned_reply, "peer2").effective_frame.is_some(),
        "tiled peer alive after return"
    );
}

#[test]
fn workspace_migration_carries_suppressed_tiled_leaves() {
    // Whole-workspace migration of the hidden destination to out-b.
    let mut h = build_hidden_dest();
    let pre = h.pre_hide.clone();
    let mut migrate = report(
        h.seq,
        dest_hidden(),
        Some(h.seq),
        Some(WorldCommand::MigrateWorkspace {
            source_output: OutputId("out-a".to_owned()),
            target_output: OutputId("out-b".to_owned()),
            workspace: WorkspaceId(h.dest.clone()),
        }),
        "mover",
    );
    two_screens(&mut migrate);
    let (outcome, dispositions) = h.engine.handle_report(&migrate, &[]);
    let migrated = match outcome {
        WorldOutcome::Accepted(reply) => reply,
        other => panic!("migration must accept, got {other:?}"),
    };
    assert!(
        dispositions.iter().any(|d| matches!(
            d.disposition,
            crate::world_report::CommandDisposition::Executed(_)
        )),
        "migration of a suppressed-tiled workspace must execute, got {dispositions:?}"
    );
    h.seq += 1;
    assert!(
        migrated.workspaces.iter().any(|w| w.id == h.dest),
        "migrated hidden workspace still exists"
    );
    let mut settle_windows = dest_hidden();
    for f in &mut settle_windows[2..] {
        f.output = Some(OutputId("out-b".to_owned()));
    }
    let migration_op = migrated
        .transfers
        .iter()
        .find(|t| matches!(t.kind, crate::world_report::TransferKind::Migration))
        .map(|t| t.operation_id.clone());
    let post_ws = row(&migrated, "peer1").workspace.clone();
    let proving = |window: &str| -> Option<crate::world_report::MemberAttempt> {
        let op = migration_op.as_ref()?;
        Some(crate::world_report::MemberAttempt {
            operation_id: op.clone(),
            window: WindowId(window.to_owned()),
            target_output: OutputId("out-b".to_owned()),
            target_workspace: post_ws.clone(),
            disposition: crate::world_report::FrameSetter::Accepted.into(),
            pre: Some(crate::world_report::WorkspaceRef::Logical {
                output: OutputId("out-a".to_owned()),
                workspace: WorkspaceId(h.dest.clone()),
            }),
            post: Some(crate::world_report::WorkspaceRef::Logical {
                output: OutputId("out-b".to_owned()),
                workspace: WorkspaceId(post_ws.clone()),
            }),
            attempt_ms: 7,
        })
    };
    let mut settle = report(h.seq, settle_windows.clone(), None, None, "mover");
    two_screens(&mut settle);
    settle.member_attempts = ["peer1", "peer2", "peer3"]
        .iter()
        .filter_map(|w| proving(w))
        .collect();
    let settled_reply = accepted(&mut h.engine, &settle);
    h.seq += 1;
    assert_suppressed_rows(&settled_reply, &["peer1", "peer2", "peer3"]);
    let mut reveal_windows = settle_windows;
    for (i, f) in reveal_windows.iter_mut().enumerate() {
        if i >= 2 {
            *f = sfact(&f.window.0.clone(), "out-b", 800);
        }
    }
    let mut reveal = report(h.seq, reveal_windows, None, None, "peer1");
    two_screens(&mut reveal);
    reveal.member_attempts = ["peer1", "peer2", "peer3"]
        .iter()
        .filter_map(|w| proving(w))
        .collect();
    let revealed = accepted(&mut h.engine, &reveal);
    h.seq += 1;
    assert_tiles_rebased_to_out_b(&revealed, &pre, &["peer1", "peer2", "peer3"], "migration");
}

#[test]
fn workspace_swap_carries_suppressed_tiled_leaves() {
    // From-boot two-output scenario: out-a's hidden destination is
    // its current view (peers still suppressed) when out-b's view is
    // selected on out-a, exchanging the scopes.
    let mut engine = WorldEngine::new_test_bound_with_initial_settings(
        "gen-1",
        "adapter-1",
        HostCapabilities {
            native_sticky: true,
            ..caps_both()
        },
        vec![(
            "mode".to_owned(),
            crate::connection::RawSettingValue::String("global-unique".to_owned()),
        )],
    )
    .expect("generation");
    let mut seq = 1u64;
    let report2 =
        |seq: u64, windows: Vec<WindowFact>, command: Option<WorldCommand>, focused: &str| {
            let mut r = report(
                seq,
                windows,
                command.as_ref().map(|_| seq),
                command,
                focused,
            );
            two_screens(&mut r);
            r
        };
    let view_of = |reply: &crate::world_report::WorldReplyV4, out: &str| {
        reply
            .outputs
            .iter()
            .find(|o| o.output.0 == out)
            .and_then(|o| o.logical_view.clone())
    };
    let all = |hidden_peers: bool| {
        let mut v = all_visible();
        v.push(sfact("b1", "out-b", 800));
        v.push(sfact("b2", "out-b", 900));
        for f in &mut v {
            f.sticky = Some(false);
        }
        if hidden_peers {
            for f in &mut v[2..5] {
                let id = f.window.0.clone();
                *f = hidden_fact(&id, "out-a", 200);
                // Same windows, proven non-sticky above: hiding them
                // must not downgrade sticky to unknown on this
                // native-sticky host.
                f.sticky = Some(false);
            }
        }
        v
    };
    accepted(&mut engine, &report2(seq, all(false), None, ""));
    seq += 1;
    let boot = accepted(&mut engine, &report2(seq, all(false), None, "mover"));
    seq += 1;
    let source = row(&boot, "mover").workspace.clone();
    let dest = ring_ids(&boot, "out-a")[1].clone();
    for id in ["peer1", "peer2", "peer3"] {
        let sent = accepted(
            &mut engine,
            &report2(seq, all(false), Some(send_numbered(id, false)), id),
        );
        assert_eq!(row(&sent, id).workspace, dest, "send {id} to dest");
        seq += 1;
        let mut seen = report2(seq, all(false), None, "mover");
        if let Some(transfer) = sent
            .transfers
            .iter()
            .find(|t| t.kind == crate::world_report::TransferKind::Window(WindowId(id.to_owned())))
        {
            seen.member_attempts
                .push(proving_attempt(&transfer.operation_id, id, &source, &dest));
        }
        accepted(&mut engine, &seen);
        seq += 1;
    }
    accepted(
        &mut engine,
        &report2(
            seq,
            all(false),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: WorkspaceId(dest.clone()),
            }),
            "peer2",
        ),
    );
    seq += 1;
    for _ in 0..2 {
        accepted(&mut engine, &report2(seq, all(false), None, "peer2"));
        seq += 1;
    }
    let oriented = accepted(
        &mut engine,
        &report2(
            seq,
            all(false),
            Some(WorldCommand::Operation(
                crate::boundary::CoreCommand::ToggleOrientation {
                    window: crate::directional::WindowSubject::Window(WindowId("peer2".to_owned())),
                },
            )),
            "peer2",
        ),
    );
    seq += 1;
    let pre: std::collections::BTreeMap<String, Rect> = ["peer1", "peer2", "peer3"]
        .iter()
        .map(|id| {
            (
                id.to_string(),
                row(&oriented, id).effective_frame.expect("tile"),
            )
        })
        .collect();
    accepted(
        &mut engine,
        &report2(
            seq,
            all(false),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: WorkspaceId(source.clone()),
            }),
            "mover",
        ),
    );
    seq += 1;
    for _ in 0..2 {
        accepted(&mut engine, &report2(seq, all(true), None, "mover"));
        seq += 1;
    }
    // View the hidden destination on out-a (peers still suppressed).
    accepted(
        &mut engine,
        &report2(
            seq,
            all(true),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: WorkspaceId(dest.clone()),
            }),
            "mover",
        ),
    );
    seq += 1;
    let b_view = {
        let r = accepted(&mut engine, &report2(seq, all(true), None, "b1"));
        seq += 1;
        row(&r, "b1").workspace.clone()
    };
    // Swap: select out-b's current workspace on out-a.
    let (outcome, dispositions) = engine.handle_report(
        &report2(
            seq,
            all(true),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: WorkspaceId(b_view.clone()),
            }),
            "",
        ),
        &[],
    );
    let swapped = match outcome {
        WorldOutcome::Accepted(reply) => reply,
        other => panic!("swap must accept, got {other:?}"),
    };
    seq += 1;
    assert!(
        dispositions.iter().any(|d| matches!(
            d.disposition,
            crate::world_report::CommandDisposition::Executed(_)
        )),
        "swap must execute, got {dispositions:?}"
    );
    let _ = &swapped;
    // Reveal the peers at their new output with swap proving attempts.
    let mut reveal_windows = all(false);
    for f in &mut reveal_windows[2..5] {
        f.output = Some(OutputId("out-b".to_owned()));
    }
    reveal_windows[5].output = Some(OutputId("out-a".to_owned()));
    reveal_windows[6].output = Some(OutputId("out-a".to_owned()));
    let mut reveal = report2(seq, reveal_windows, None, "peer1");
    for transfer in swapped
        .transfers
        .iter()
        .filter(|t| matches!(t.kind, crate::world_report::TransferKind::Migration))
    {
        for id in ["peer1", "peer2", "peer3"] {
            reveal
                .member_attempts
                .push(crate::world_report::MemberAttempt {
                    operation_id: transfer.operation_id.clone(),
                    window: WindowId(id.to_owned()),
                    target_output: OutputId(transfer.target_output.0.clone()),
                    target_workspace: transfer.target_workspace.clone(),
                    disposition: crate::world_report::FrameSetter::Accepted.into(),
                    pre: Some(crate::world_report::WorkspaceRef::Logical {
                        output: OutputId("out-a".to_owned()),
                        workspace: WorkspaceId(dest.clone()),
                    }),
                    post: Some(crate::world_report::WorkspaceRef::Logical {
                        output: OutputId(transfer.target_output.0.clone()),
                        workspace: WorkspaceId(transfer.target_workspace.clone()),
                    }),
                    attempt_ms: 7,
                });
        }
    }
    let revealed = accepted(&mut engine, &reveal);
    assert_eq!(
        view_of(&revealed, "out-a").as_deref(),
        Some(b_view.as_str()),
        "out-a views the swapped-in workspace after reveal"
    );
    assert_eq!(
        view_of(&revealed, "out-b").as_deref(),
        Some(dest.as_str()),
        "out-b views the hidden destination after reveal"
    );
    assert_tiles_rebased_to_out_b(&revealed, &pre, &["peer1", "peer2", "peer3"], "swap");
}

#[test]
fn host_owned_and_windows_shapes_are_untouched_by_suppressed_leaves() {
    // Windows parity: windowSuppression without state-neutral /
    // level-triggered lanes. Ordinary SW_HIDE facts never park
    // tiles, and a send-stay already freezes the correct tile.
    let mut engine = engine_with_caps(caps_plain());
    let boot = plain(
        &mut engine,
        1,
        vec![sfact("mover", "out-a", 0), sfact("peer1", "out-a", 100)],
        "mover",
    );
    let source = row(&boot, "mover").workspace.clone();
    let dest = ring_ids(&boot, "out-a")[1].clone();
    let sent = accepted(
        &mut engine,
        &report(
            2,
            vec![sfact("mover", "out-a", 0), sfact("peer1", "out-a", 100)],
            Some(2),
            Some(send_numbered("peer1", false)),
            "peer1",
        ),
    );
    assert_eq!(row(&sent, "peer1").workspace, dest);
    let mut seen = report(
        3,
        vec![sfact("mover", "out-a", 0), sfact("peer1", "out-a", 100)],
        None,
        None,
        "mover",
    );
    if let Some(transfer) = sent
        .transfers
        .iter()
        .find(|t| t.kind == crate::world_report::TransferKind::Window(WindowId("peer1".to_owned())))
    {
        seen.member_attempts.push(proving_attempt(
            &transfer.operation_id,
            "peer1",
            &source,
            &dest,
        ));
    }
    accepted(&mut engine, &seen);
    let mut hidden_windows = vec![
        sfact("mover", "out-a", 0),
        windows_hidden_fact("peer1", "out-a", 100),
    ];
    let hidden_reply = plain(&mut engine, 4, hidden_windows.clone(), "mover");
    assert!(
        row(&hidden_reply, "peer1").effective_frame.is_some(),
        "Windows shape never publishes the suppressed null frame"
    );
    assert_eq!(
        row(&hidden_reply, "peer1").frame_authority,
        ScopeAuthority::Controlled
    );
    let issue = accepted(
        &mut engine,
        &report(
            5,
            hidden_windows.clone(),
            Some(5),
            Some(send_numbered("mover", false)),
            "mover",
        ),
    );
    let mut reveal_seen = report(
        6,
        vec![sfact("mover", "out-a", 0), sfact("peer1", "out-a", 100)],
        None,
        None,
        "mover",
    );
    if let Some(transfer) = issue
        .transfers
        .iter()
        .find(|t| t.kind == crate::world_report::TransferKind::Window(WindowId("mover".to_owned())))
    {
        reveal_seen.member_attempts.push(proving_attempt(
            &transfer.operation_id,
            "mover",
            &source,
            &dest,
        ));
    }
    let reveal = accepted(&mut engine, &reveal_seen);
    assert_eq!(
        row(&issue, "mover").effective_frame,
        row(&reveal, "mover").effective_frame,
        "Windows parity: issuing tile already accounts for the peer"
    );
    let _ = &mut hidden_windows;

    // Host-owned parity gate: a host-owned declaration can never
    // validly enable the level-triggered/state-neutral lanes that
    // `suppressed_for` requires, so suppressed leaves can never be
    // populated there and wire behaviour stays unchanged.
    let invalid = HostCapabilities {
        host_owned: true,
        window_suppression: true,
        state_neutral_suppression: true,
        level_triggered_visibility: true,
        ..Default::default()
    };
    assert!(!invalid.state_neutral_suppression_valid());
    assert!(!invalid.level_triggered_visibility_valid());
    let valid_host_owned = HostCapabilities {
        host_owned: true,
        window_suppression: true,
        maximize: true,
        ..Default::default()
    };
    assert!(valid_host_owned.state_neutral_suppression_valid());
    assert!(valid_host_owned.level_triggered_visibility_valid());

    // Behavioural half: drive the report entry point through the
    // established host-owned fixture. Suppression-owned hidden facts
    // never park a tile there; the away peer keeps publishing its
    // frame Controlled.
    let (mut host_engine, facts, _home, away) = host_owned_root_and_dialog();
    let visible = accepted(
        &mut host_engine,
        &ho_report(2, facts.clone(), None, None, "w1", "native-1"),
    );
    let visible_frame = row(&visible, "w2").effective_frame;
    let visible_authority = row(&visible, "w2").frame_authority;
    let mut hidden = facts.clone();
    {
        let w2 = hidden.iter_mut().find(|f| f.window.0 == "w2").unwrap();
        w2.visibility.visible = Some(false);
        w2.visibility.suppression_owned = Some(true);
        w2.host_hidden = Some(true);
    }
    let hhidden = accepted(
        &mut host_engine,
        &ho_report(3, hidden, None, None, "w1", "native-1"),
    );
    assert_eq!(
        row(&hhidden, "w2").effective_frame,
        visible_frame,
        "host-owned shape: suppression-owned hidden facts change no published frame"
    );
    // Host-hidden facts take the ordinary held/minimized lane there
    // (never a suppressed-leaf park): authority stays non-Controlled.
    assert_ne!(
        row(&hhidden, "w2").frame_authority,
        ScopeAuthority::Controlled
    );
    let _ = visible_authority;
    assert_eq!(
        row(&hhidden, "w2").allocation,
        row(&visible, "w2").allocation,
        "host-owned shape: hidden facts change no allocation"
    );
    let hdest_key = crate::session::DomainKey {
        output: OutputId("out-a".to_owned()),
        workspace: WorkspaceId(away),
    };
    assert!(
        !host_engine
            .world
            .layout()
            .has_suppressed_leaf(&hdest_key, &WindowId("w2".to_owned())),
        "host-owned shape never parks a suppressed leaf"
    );
}

#[test]
fn fully_absent_suppressed_peer_retains_under_incomplete_inventory() {
    // A suppressed peer with no fact and no held row at all: under an
    // incomplete inventory its absence proves nothing (narrow hold),
    // so the suppressed-leaf record must retain through a sweep that
    // converges its domain, never diverting to a minimise slot. Under
    // a complete inventory the same absence is a proven departure.
    for complete in [false, true] {
        let mut h = build_hidden_dest();
        let pre = h.pre_hide.clone();
        let mut windows = dest_hidden();
        windows.retain(|f| f.window.0 != "peer1");
        let mut absent_report = report(
            h.seq,
            windows,
            Some(h.seq),
            Some(send_numbered("mover", false)),
            "mover",
        );
        absent_report.inventory_complete = complete;
        let reply = accepted(&mut h.engine, &absent_report);
        h.seq += 1;
        let dest_key = crate::session::DomainKey {
            output: OutputId("out-a".to_owned()),
            workspace: WorkspaceId(h.dest.clone()),
        };
        let peer1 = WindowId("peer1".to_owned());
        if complete {
            assert!(
                !h.engine
                    .world
                    .layout()
                    .has_suppressed_leaf(&dest_key, &peer1),
                "complete inventory: absent suppressed peer departs, reply={reply:?}"
            );
        } else {
            assert!(
                h.engine
                    .world
                    .layout()
                    .has_suppressed_leaf(&dest_key, &peer1),
                "incomplete inventory: absent suppressed peer retained as suppressed leaf"
            );
            assert!(
                !h.engine
                    .world
                    .layout()
                    .has_minimized_slot(&dest_key, &peer1),
                "incomplete inventory: absent suppressed peer not in minimise lane"
            );
            assert_suppressed_rows(&reply, &["peer1", "peer2", "peer3"]);
            let mut seen = report(h.seq, all_visible(), None, None, "mover");
            if let Some(transfer) = reply.transfers.iter().find(|t| {
                t.kind == crate::world_report::TransferKind::Window(WindowId("mover".to_owned()))
            }) {
                seen.member_attempts.push(proving_attempt(
                    &transfer.operation_id,
                    "mover",
                    &h.source,
                    &h.dest,
                ));
            }
            let reveal = accepted(&mut h.engine, &seen);
            h.seq += 1;
            assert_eq!(
                row(&reveal, "peer1").effective_frame,
                Some(pre["peer1"]),
                "peer1 exact tile after absent retention"
            );
        }
    }
}

#[test]
fn suppressed_reports_do_not_mutate_burst_clamp_or_clear_memory() {
    let mut h = build_hidden_dest();
    let pre = h.pre_hide.clone();
    let peer1 = WindowId("peer1".to_owned());
    // Seed settlement memory the publish loop would otherwise consume:
    // a burst whose recorded desired no longer matches the tile (the
    // gate drops it on mismatch) and clamp memory whose observed frame
    // exactly equals the tile (the exact-match clear drops it). Suppressed
    // publication must touch neither.
    let burst = crate::world_frames::FrameBurst {
        desired: rect(-999, -999, 1, 1),
        attempts: 1,
        observed: pre["peer1"],
        last_change_ms: 0,
    };
    let memory = crate::world_frames::FrameMemory {
        desired: pre["peer1"],
        observed: pre["peer1"],
        failures: 1,
        last_ms: 0,
        clamped: true,
    };
    h.engine
        .world
        .settlement
        .frame_bursts
        .insert(peer1.clone(), burst);
    h.engine
        .world
        .settlement
        .frames
        .insert(peer1.clone(), memory.clone());
    // Hidden report whose peer1 fact rect exactly equals its tile.
    let mut windows = dest_hidden();
    windows[2].rect = Some(pre["peer1"]);
    for _ in 0..2 {
        let reply = plain(&mut h.engine, h.seq, windows.clone(), "mover");
        h.seq += 1;
        assert_suppressed_rows(&reply, &["peer1", "peer2", "peer3"]);
        assert_eq!(
            h.engine.world.settlement.frame_bursts.get(&peer1),
            Some(&burst),
            "suppressed publish must not run the burst gate over peer1"
        );
        assert_eq!(
            h.engine.world.settlement.frames.get(&peer1),
            Some(&memory),
            "suppressed publish must not clear peer1 clamp memory"
        );
    }
}

#[test]
fn retained_suppressed_subject_refuses_explicit_operations() {
    // peer2 is retained suppressed with no fact this report; naming it
    // explicitly (orientation, keyboard resize, directional move/focus)
    // must not act on the hidden tile. Reveal afterwards proves the
    // tree shape is untouched.
    let mut h = build_hidden_dest();
    let pre = h.pre_hide.clone();
    let mut windows = dest_hidden();
    windows.retain(|f| f.window.0 != "peer2");
    windows[2] = sfact("peer1", "out-a", 200);
    let subject = |id: &str| crate::directional::WindowSubject::Window(WindowId(id.to_owned()));
    for command in [
        WorldCommand::Operation(crate::boundary::CoreCommand::ToggleOrientation {
            window: subject("peer2"),
        }),
        WorldCommand::Operation(crate::boundary::CoreCommand::Resize {
            window: subject("peer2"),
            direction: crate::directional::Direction::Right,
            mode: crate::directional::ResizeSelector::Outwards,
            press_index: 0,
        }),
        WorldCommand::MoveDirectional {
            window: crate::directional::WindowSubject::Window(WindowId("peer2".to_owned())),
            direction: crate::directional::Direction::Right,
            same_axis: crate::directional::SameAxisMove::SwapWithNeighbor,
        },
        WorldCommand::FocusDirectional {
            window: crate::world_report::FocusDirectionalSubject::Window(WindowId(
                "peer2".to_owned(),
            )),
            direction: crate::directional::Direction::Right,
        },
    ] {
        let mut retained_report =
            report(h.seq, windows.clone(), Some(h.seq), Some(command), "peer1");
        retained_report.inventory_complete = false;
        let reply = accepted(&mut h.engine, &retained_report);
        h.seq += 1;
        assert_suppressed_rows(&reply, &["peer2", "peer3"]);
        assert_ne!(
            focus_target(&reply).as_deref(),
            Some("peer2"),
            "explicit retained-suppressed subject must not be acted on or focused"
        );
    }
    let reveal = plain(&mut h.engine, h.seq, all_visible(), "peer1");
    h.seq += 1;
    for id in ["peer1", "peer2", "peer3"] {
        assert_eq!(
            row(&reveal, id).effective_frame,
            Some(pre[id]),
            "{id} shape untouched by refused retained-suppressed operations"
        );
    }
}

#[test]
fn suppressed_tile_publishes_no_automatic_clear() {
    // Seed a real retained maximized clear binding on maxpeer with a
    // visible directional move (the established mint), prove the
    // visible row carries an automatic_clear target, then hide
    // maxpeer under owned suppression. The suppressed tile lane
    // must not decorate a Controlled automatic clear onto its row
    // (a generic post-pass Hold diagnostic is the baseline).
    let mut engine = engine_with_caps(caps_both());
    let maxfact = |id: &str, x: i32| {
        let mut f = sfact(id, "out-a", x);
        f.maximized = Some(true);
        f
    };
    let visible = || vec![maxfact("maxpeer", 0), sfact("other", "out-a", 100)];
    let boot = plain(&mut engine, 1, visible(), "maxpeer");
    let home = row(&boot, "maxpeer").workspace.clone();
    let dest = ring_ids(&boot, "out-a")[1].clone();
    let minted = accepted(
        &mut engine,
        &report(
            2,
            visible(),
            Some(2),
            Some(WorldCommand::MoveDirectional {
                window: crate::directional::WindowSubject::Window(WindowId("maxpeer".to_owned())),
                direction: crate::directional::Direction::Left,
                same_axis: crate::directional::SameAxisMove::default(),
            }),
            "maxpeer",
        ),
    );
    assert!(
        row(&minted, "maxpeer")
            .state
            .iter()
            .any(|t| t.automatic_clear),
        "visible directional move mints a real automatic-clear binding: {:?}",
        row(&minted, "maxpeer").state
    );
    // Clone the real minted binding: the publishes below spend the
    // live one, and there is no user-level way to re-mint a clear
    // for a suppressed tile. Reinserting the cloned binding before
    // the settled hidden reports is the settlement-seed pattern
    // already used for burst/memory above.
    let binding_key = (
        WindowId("maxpeer".to_owned()),
        crate::world_report::StateProperty::Maximized,
    );
    let binding = engine
        .world
        .settlement
        .retained_states
        .get(&binding_key)
        .expect("real minted maximized binding")
        .clone();
    assert!(binding.clear_meta().is_some(), "binding is a clear binding");
    let mut hidden = visible();
    hidden[0] = hidden_fact("maxpeer", "out-a", 0);
    hidden[0].maximized = Some(false);
    let home_key = crate::session::DomainKey {
        output: OutputId("out-a".to_owned()),
        workspace: WorkspaceId(home.clone()),
    };
    // Park maxpeer suppressed while its workspace is away (the
    // established build_hidden_dest shape), then arrive by selecting
    // home with maxpeer still hidden (the partial-reveal shape): the
    // settled suppressed tile lane publishes no frame, no
    // allocation, and no automatic-clear decoration.
    accepted(
        &mut engine,
        &report(
            3,
            visible(),
            Some(3),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: WorkspaceId(dest),
            }),
            "other",
        ),
    );
    plain(&mut engine, 4, hidden.clone(), "other");
    assert!(
        engine
            .world
            .layout()
            .has_suppressed_leaf(&home_key, &WindowId("maxpeer".to_owned())),
        "maxpeer parked as suppressed leaf while away"
    );
    engine
        .world
        .settlement
        .retained_states
        .insert(binding_key, binding);
    let selected = accepted(
        &mut engine,
        &report(
            5,
            hidden.clone(),
            Some(5),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: WorkspaceId(home),
            }),
            "other",
        ),
    );
    // The tile lane must not decorate a Controlled automatic clear
    // onto the suppressed row. (The generic post-pass may still add
    // a Hold diagnostic clear for the retained binding; that is the
    // unguarded baseline this assertion distinguishes from.)
    let assert_no_controlled_clear = |reply: &crate::world_report::WorldReplyV4| {
        let r = row(reply, "maxpeer");
        assert_eq!(
            r.effective_frame, None,
            "suppressed maxpeer publishes no frame"
        );
        assert_eq!(
            r.allocation, None,
            "suppressed maxpeer publishes no allocation"
        );
        assert!(
            r.state
                .iter()
                .all(|t| !(t.automatic_clear && t.authority == ScopeAuthority::Controlled)),
            "suppressed maxpeer must not publish a Controlled automatic clear: {:?}",
            r.state
        );
    };
    assert_no_controlled_clear(&selected);
    let reply = plain(&mut engine, 6, hidden.clone(), "other");
    assert_no_controlled_clear(&reply);
    assert!(
        engine
            .world
            .layout()
            .has_suppressed_leaf(&home_key, &WindowId("maxpeer".to_owned())),
        "maxpeer retained as suppressed leaf after select arrival"
    );
}

#[test]
fn send_to_fully_absent_suppressed_dest_retains_records_and_lands() {
    // Every destination peer is fact-less under an incomplete
    // inventory: the retained target domain holds only suppressed
    // leaves and contributes no observed window. The send must still
    // land and retain those records (occupied fence, exact-set skip
    // for suppressed leaves), and reveal must restore exact tiles
    // with the suppressed marks removed.
    let mut h = build_hidden_dest();
    let mut absent = report(
        h.seq,
        vec![
            sfact("mover", "out-a", 0),
            sfact("source-peer", "out-a", 100),
        ],
        Some(h.seq),
        Some(send_numbered("mover", false)),
        "mover",
    );
    absent.inventory_complete = false;
    let reply = accepted(&mut h.engine, &absent);
    h.seq += 1;
    assert_eq!(
        row(&reply, "mover").workspace,
        h.dest.clone(),
        "send lands in the fully-absent suppressed destination"
    );
    let dest_key = crate::session::DomainKey {
        output: OutputId("out-a".to_owned()),
        workspace: WorkspaceId(h.dest.clone()),
    };
    for id in ["peer1", "peer2", "peer3"] {
        assert!(
            h.engine
                .world
                .layout()
                .has_suppressed_leaf(&dest_key, &WindowId(id.to_owned())),
            "{id} suppressed record retained through the send"
        );
    }
    let reveal = accepted(
        &mut h.engine,
        &report(
            h.seq,
            all_visible(),
            Some(h.seq),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: WorkspaceId(h.dest.clone()),
            }),
            "peer2",
        ),
    );
    h.seq += 1;
    // The mover now shares the destination, so peer tiles reflow to
    // the four-tile layout instead of their three-tile pre-hide
    // frames; what must hold is a published frame and no mark.
    for id in ["peer1", "peer2", "peer3"] {
        assert!(
            row(&reveal, id).effective_frame.is_some(),
            "{id} publishes a frame again on reveal: {reveal:?}"
        );
        assert!(
            !h.engine
                .world
                .layout()
                .has_suppressed_leaf(&dest_key, &WindowId(id.to_owned())),
            "{id} suppressed mark removed on reveal"
        );
    }
}

#[test]
fn suppressed_capacity_victims_stay_parked_until_reveal() {
    use crate::world_report::FloatOrigin;

    let small_screen = |w: i32, ht: i32| crate::world_report::ScreenReport {
        output: OutputId("out-a".to_owned()),
        full_rect: Some(rect(0, 0, w, ht)),
        work_area: Some(rect(0, 0, w, ht)),
        complete: true,
        scale: 1.0,
        identity: crate::world_report::OutputIdentity::unknown(),
    };
    // Destination peers hidden; only peer1 partially reveals onto a
    // shrunk display the three-tile tree cannot project. Capacity
    // repair must evict the still-hidden peers into parked
    // (suppressed) capacity floats, never visible floats.
    let mut h = build_hidden_dest();
    let mut partial = dest_hidden();
    partial[2] = sfact("peer1", "out-a", 200);
    let mut select_report = report(
        h.seq,
        partial.clone(),
        Some(h.seq),
        Some(WorldCommand::SelectWorkspace {
            output: OutputId("out-a".to_owned()),
            workspace: WorkspaceId(h.dest.clone()),
        }),
        "peer1",
    );
    select_report.screens = vec![small_screen(24, 24)];
    let selected = accepted(&mut h.engine, &select_report);
    h.seq += 1;
    assert_suppressed_rows(&selected, &["peer2", "peer3"]);
    for id in ["peer2", "peer3"] {
        let r = row(&selected, id);
        assert!(
            !r.floating,
            "{id} hidden victim publishes no visible float: {r:?}"
        );
        assert_eq!(
            r.float_origin, None,
            "{id} publishes no capacity origin while hidden"
        );
    }
    assert!(row(&selected, "peer1").effective_frame.is_some());

    // Sending the source tile survivor into the same workspace (at
    // full size, where pair admission can land) exercises the pair
    // convergence path carrying the parked victims; they stay parked.
    // (At the shrunk size the source repair has already
    // capacity-floated mover in the source, so source-peer is the
    // tiled window that can be sent.)
    let send_report = report(
        h.seq,
        partial.clone(),
        Some(h.seq),
        Some(send_numbered("source-peer", false)),
        "source-peer",
    );
    let sent = accepted(&mut h.engine, &send_report);
    h.seq += 1;
    assert_eq!(row(&sent, "source-peer").workspace, h.dest);
    assert_suppressed_rows(&sent, &["peer2", "peer3"]);
    for id in ["peer2", "peer3"] {
        let r = row(&sent, id);
        assert!(
            !r.floating,
            "{id} still publishes no visible float after send: {r:?}"
        );
        assert_eq!(
            r.float_origin, None,
            "{id} publishes no capacity origin while hidden"
        );
    }

    // Full reveal while the display is still shrunk: the parked victims
    // restore as visible capacity floats (the same published shape an
    // ordinary capacity float carries).
    let mut revealed = partial.clone();
    revealed[3] = sfact("peer2", "out-a", 300);
    revealed[4] = sfact("peer3", "out-a", 400);
    let mut reveal_report = report(h.seq, revealed.clone(), None, None, "peer1");
    reveal_report.screens = vec![small_screen(24, 24)];
    let reveal = accepted(&mut h.engine, &reveal_report);
    h.seq += 1;
    for id in ["peer2", "peer3"] {
        let r = row(&reveal, id);
        assert!(
            r.floating,
            "{id} reveals as a visible capacity float: {r:?}"
        );
        assert_eq!(
            r.float_origin,
            Some(FloatOrigin::Capacity),
            "{id} capacity origin on reveal"
        );
        assert_eq!(r.allocation, None, "{id} takes no tile slot");
        assert_eq!(r.frame_authority, ScopeAuthority::Untouched, "{id}");
        assert_eq!(r.frame_operation, None, "{id} publishes no frame write");
    }
    assert!(row(&reveal, "peer1").effective_frame.is_some());

    // Ordinary retile when room permits: the display grows back and an
    // explicit unfloat (ToggleFloat on the floating exception) tiles
    // peer3 again.
    let mut roomy = revealed.clone();
    roomy[4].transient = Some(true);
    let retiled = accepted(
        &mut h.engine,
        &report(
            h.seq,
            roomy,
            Some(h.seq),
            Some(WorldCommand::Operation(
                crate::boundary::CoreCommand::ToggleFloat {
                    window: crate::directional::WindowSubject::Window(WindowId("peer3".to_owned())),
                    float_rect: None,
                },
            )),
            "peer1",
        ),
    );
    h.seq += 1;
    let r = row(&retiled, "peer3");
    assert!(!r.floating, "peer3 retiled once room permits: {r:?}");
    assert_eq!(
        r.float_origin, None,
        "peer3 capacity origin spent on retile"
    );
    assert!(
        r.allocation.is_some(),
        "peer3 holds a tile slot again: {r:?}"
    );
    assert!(
        r.effective_frame.is_some(),
        "peer3 publishes a tile frame: {r:?}"
    );
}

// --- Matched live hints (2026-12-30 witness, hidden-tiles-live) ---
// Live minima: Files peers 360x294, Calendar 360x600, on a 1280x800
// output (work area inset 8 => domain 8,40,1264,752). Sending Calendar
// to the hidden Files destination must plan the tile it will have on
// reveal (live reveal: 360x372); the live issuing plan gave 360x600
// because suppressed peers' hints did not reach the projection.
fn matched_hints(window: &str) -> WindowSizeHints {
    let (min_w, min_h) = match window {
        "cal" => (360, 600),
        "files1" | "files2" | "files3" => (360, 294),
        _ => return WindowSizeHints::none(),
    };
    WindowSizeHints {
        min_w: Some(min_w),
        min_h: Some(min_h),
        max_w: None,
        max_h: None,
    }
}

fn matched_fact(window: &str, hidden: bool) -> WindowFact {
    let mut fact = sfact(window, "out-a", 0);
    fact.hints = Some(matched_hints(window));
    // Live native frames (witness inputs), replacing the bogus 40x90
    // synthetic rects; retained-tree sends do not refit to them.
    fact.rect = Some(match window {
        "cal" => rect(644, 200, 628, 600),
        "files1" => rect(8, 40, 628, 752),
        "files2" => rect(644, 40, 628, 372),
        "files3" => rect(644, 420, 628, 372),
        _ => rect(8, 40, 628, 752),
    });
    if hidden {
        fact.visibility.visible = Some(false);
        fact.visibility.suppression_owned = Some(true);
        fact.host_hidden = Some(true);
    }
    fact
}

fn matched_visible() -> Vec<WindowFact> {
    ["cal", "source-peer", "files1", "files2", "files3"]
        .into_iter()
        .map(|w| matched_fact(w, false))
        .collect()
}

fn matched_dest_hidden() -> Vec<WindowFact> {
    ["cal", "source-peer", "files1", "files2", "files3"]
        .into_iter()
        .map(|w| matched_fact(w, w.starts_with("files")))
        .collect()
}

fn matched_report(
    seq: u64,
    windows: Vec<WindowFact>,
    command_seq: Option<u64>,
    command: Option<WorldCommand>,
    focused: &str,
) -> WorldReportV4 {
    let mut r = report(seq, windows, command_seq, command, focused);
    r.screens[0].full_rect = Some(rect(0, 0, 1280, 800));
    r.screens[0].work_area = Some(rect(0, 32, 1280, 768));
    r
}

fn build_matched_hidden_dest() -> (WorldEngine, u64, String, String) {
    let mut engine = engine_with_caps(caps_both());
    let boot = accepted(
        &mut engine,
        &matched_report(1, matched_visible(), None, None, "cal"),
    );
    let source = row(&boot, "cal").workspace.clone();
    let dest = ring_ids(&boot, "out-a")[1].clone();
    let mut seq = 2u64;
    for id in ["files1", "files2", "files3"] {
        let sent = accepted(
            &mut engine,
            &matched_report(
                seq,
                matched_visible(),
                Some(seq),
                Some(send_numbered(id, false)),
                id,
            ),
        );
        assert_eq!(row(&sent, id).workspace, dest, "send {id} to dest");
        let mut seen = matched_report(seq + 1, matched_visible(), None, None, "cal");
        if let Some(transfer) = sent
            .transfers
            .iter()
            .find(|t| t.kind == crate::world_report::TransferKind::Window(WindowId(id.to_owned())))
        {
            seen.member_attempts
                .push(proving_attempt(&transfer.operation_id, id, &source, &dest));
        }
        accepted(&mut engine, &seen);
        seq += 2;
    }
    // View destination and settle with files3 focused (the anchor the
    // Calendar insertion will split), then switch home and hide it.
    let select = |ws: &str| WorldCommand::SelectWorkspace {
        output: OutputId("out-a".to_owned()),
        workspace: WorkspaceId(ws.to_owned()),
    };
    accepted(
        &mut engine,
        &matched_report(
            seq,
            matched_visible(),
            Some(seq),
            Some(select(&dest)),
            "files3",
        ),
    );
    seq += 1;
    for _ in 0..2 {
        accepted(
            &mut engine,
            &matched_report(seq, matched_visible(), None, None, "files3"),
        );
        seq += 1;
    }
    accepted(
        &mut engine,
        &matched_report(
            seq,
            matched_visible(),
            Some(seq),
            Some(select(&source)),
            "cal",
        ),
    );
    seq += 1;
    for _ in 0..2 {
        accepted(
            &mut engine,
            &matched_report(seq, matched_dest_hidden(), None, None, "cal"),
        );
        seq += 1;
    }
    (engine, seq, source, dest)
}

/// Reveal frames on the 8,40,1264,752 domain for this fixture's
/// send-built tree (three columns, the third split files3/cal). The
/// live tree was nested (files1 | files2 over files3/cal) with
/// 528/728 shares; send insertions never refit orientation/shares
/// from native rects, so exact live coordinates are not reachable
/// here without seeding topology. Cal's tile is live-shaped though:
/// 372 high, below its 600 minimum, at issue and on reveal.
fn matched_reveal_frames() -> [(&'static str, Rect); 4] {
    [
        ("files1", rect(8, 40, 360, 752)),
        ("files2", rect(376, 40, 360, 752)),
        ("files3", rect(744, 40, 528, 372)),
        ("cal", rect(744, 420, 528, 372)),
    ]
}

fn run_matched_send(
    follow: bool,
    issue_windows: Vec<WindowFact>,
    reveal_windows: Vec<WindowFact>,
) -> (
    crate::world_report::WorldReplyV4,
    crate::world_report::WorldReplyV4,
) {
    let (mut engine, seq, source, dest) = build_matched_hidden_dest();
    let issue = accepted(
        &mut engine,
        &matched_report(
            seq,
            issue_windows,
            Some(seq),
            Some(send_numbered("cal", follow)),
            "cal",
        ),
    );
    let mut seen = matched_report(seq + 1, reveal_windows, None, None, "cal");
    if let Some(transfer) = issue
        .transfers
        .iter()
        .find(|t| t.kind == crate::world_report::TransferKind::Window(WindowId("cal".to_owned())))
    {
        seen.member_attempts.push(proving_attempt(
            &transfer.operation_id,
            "cal",
            &source,
            &dest,
        ));
    }
    let reveal = accepted(&mut engine, &seen);
    (issue, reveal)
}

fn assert_matched_exact(
    issue: &crate::world_report::WorldReplyV4,
    reveal: &crate::world_report::WorldReplyV4,
    follow: bool,
) {
    let cal_frame = rect(744, 420, 528, 372);
    let issue_row = row(issue, "cal");
    let issue_frame = issue_row
        .effective_frame
        .or(issue_row.allocation)
        .expect("issuing cal plan frame");
    assert_eq!(
        issue_frame, cal_frame,
        "follow={follow}: issuing cal frame equals the reveal oracle (live witness issue was 360x600 at [912,192])"
    );
    assert!(
        !issue_row.floating,
        "follow={follow}: cal tiles at issue: {issue_row:?}"
    );
    assert_eq!(
        issue_row.float_origin, None,
        "follow={follow}: no capacity float at issue"
    );
    if follow {
        let frozen_members = &issue
            .focus_request
            .as_ref()
            .expect("follow focus")
            .after_shown
            .as_ref()
            .expect("frozen arrival")
            .members;
        assert!(
            frozen_members.iter().any(|m| m.win.0 == "cal"),
            "cal frozen"
        );
        assert_eq!(
            row(issue, "cal").effective_frame,
            Some(cal_frame),
            "follow: cal tile matches issuing reply"
        );
    }
    // Visible-tree oracle: exact live reveal frames for every tile.
    // Cal's 372 height is below its 600 minimum: with every peer
    // visible the minima are jointly infeasible and projection stays
    // proportional, never a capacity float.
    for (id, frame) in matched_reveal_frames() {
        let r = row(reveal, id);
        assert_eq!(
            r.effective_frame,
            Some(frame),
            "follow={follow}: reveal {id} frame"
        );
        assert!(
            !r.floating,
            "follow={follow}: reveal {id} tiles, not capacity-floated: {r:?}"
        );
        assert_eq!(r.float_origin, None, "follow={follow}: reveal {id} origin");
    }
}

#[test]
fn matched_live_hints_send_follow_plan_survives_reveal() {
    let (issue, reveal) = run_matched_send(true, matched_dest_hidden(), matched_visible());
    assert_matched_exact(&issue, &reveal, true);
}

#[test]
fn matched_live_hints_send_stay_plan_survives_reveal() {
    let (issue, reveal) = run_matched_send(false, matched_dest_hidden(), matched_visible());
    assert_matched_exact(&issue, &reveal, false);
}

/// No hints (`None`) on the hidden facts at issue: classification
/// holds an ordinary tiled window with unknown hints
/// (`window_classify`: `fact.hints.is_none()` holds absent a proven
/// float membership), so the held lane yields no supplemental entry
/// and the issuing plan falls back to the pre-fix shape (live:
/// 360x600-class tile at y=192) - class parity with the visible lane,
/// which also keeps held windows out of managed geometry. The reveal
/// oracle still applies its own hints once readable. Distinct from a
/// readable declared-empty fact (`Some(WindowSizeHints::none())`),
/// which is not held and merges learned minima; see
/// `learned_floor_from_production_report_moves_hidden_plan`.
#[test]
fn matched_missing_hidden_hints_fall_back_at_issue_only() {
    let mut issue_windows = matched_dest_hidden();
    for fact in &mut issue_windows {
        if fact.window.0.starts_with("files") {
            fact.hints = None;
        }
    }
    let (issue, reveal) = run_matched_send(true, issue_windows, matched_visible());
    let issue_frame = row(&issue, "cal")
        .effective_frame
        .or(row(&issue, "cal").allocation)
        .expect("issue cal");
    assert_eq!(
        issue_frame,
        rect(644, 192, 628, 600),
        "no-hints issue reproduces the live baseline shape"
    );
    assert_eq!(
        row(&reveal, "cal").effective_frame,
        Some(rect(744, 420, 528, 372)),
        "reveal oracle unchanged"
    );
    assert_suppressed_rows(&issue, &["files1", "files2", "files3"]);
}

/// Learned minima merge into hidden entries exactly like visible ones:
/// Production-path learned floor with a readable declared-empty fact:
/// files1 proves a 500px floor while visible (accepted frame attempt
/// growing past its 360px tile, learned by `settle_frames`), then the
/// destination hides and files1 reports declared-empty hints
/// (`Some(WindowSizeHints::none())`, not held). The learned floor must
/// merge into the hidden supplemental entry exactly like the visible
/// reveal, moving the issuing send plan. A `hints = None` hidden
/// report in between proves the held nuance: classification holds the
/// ordinary tiled leaf, so no entry is built for that report either.
#[test]
fn learned_floor_from_production_report_moves_hidden_plan() {
    let (mut engine, mut seq, source, dest) = build_matched_hidden_dest();
    let select = |ws: &str| WorldCommand::SelectWorkspace {
        output: OutputId("out-a".to_owned()),
        workspace: WorkspaceId(ws.to_owned()),
    };
    // View the destination so files1 is visible and eligible to learn.
    // Focus files3 there, matching the builder's dest anchor for the
    // later Calendar insertion.
    accepted(
        &mut engine,
        &matched_report(
            seq,
            matched_visible(),
            Some(seq),
            Some(select(&dest)),
            "files3",
        ),
    );
    seq += 1;
    // Prove growth: core asked for the 360px tile, the app held 500px.
    let grown = rect(8, 40, 500, 752);
    let mut learn_windows = matched_visible();
    for fact in &mut learn_windows {
        if fact.window.0 == "files1" {
            fact.rect = Some(grown);
        }
    }
    let mut learn_report = matched_report(seq, learn_windows, None, None, "files3");
    learn_report.monotonic_ms = 1000;
    learn_report.frames = vec![crate::world_report::FrameAttempt {
        window: WindowId("files1".to_owned()),
        target: rect(8, 40, 360, 752),
        disposition: crate::world_report::FrameSetter::Accepted,
        readback: Some(grown),
        dpi_before: None,
        dpi_after: None,
        attempt_id: 9000 + seq,
        attempt_ms: Some(1000),
        purpose: crate::world_report::FramePurpose::Layout,
    }];
    accepted(&mut engine, &learn_report);
    seq += 1;
    let learned = engine
        .world
        .settlement
        .learned_mins
        .get(&WindowId("files1".to_owned()))
        .copied()
        .expect("production settle_frames learned a floor for files1");
    assert_eq!(learned.min_w, Some(500), "learned from the visible report");
    // Switch home and hide the destination; from here files1 reports
    // readable declared-empty hints (no declared floor of its own).
    let declared_empty = |hidden: bool| {
        let mut facts = if hidden {
            matched_dest_hidden()
        } else {
            matched_visible()
        };
        for fact in &mut facts {
            if fact.window.0 == "files1" {
                fact.hints = Some(WindowSizeHints::none());
            }
        }
        facts
    };
    accepted(
        &mut engine,
        &matched_report(
            seq,
            declared_empty(false),
            Some(seq),
            Some(select(&source)),
            "cal",
        ),
    );
    seq += 1;
    for _ in 0..2 {
        accepted(
            &mut engine,
            &matched_report(seq, declared_empty(true), None, None, "cal"),
        );
        seq += 1;
    }
    // Held nuance: hints=None on the hidden ordinary tiled leaf is
    // held by classification, so it builds no supplemental entry.
    let mut held_windows = declared_empty(true);
    for fact in &mut held_windows {
        if fact.window.0 == "files1" {
            fact.hints = None;
        }
    }
    accepted(
        &mut engine,
        &matched_report(seq, held_windows, None, None, "cal"),
    );
    seq += 1;
    let held = engine
        .world
        .staged
        .derived
        .get(&WindowId("files1".to_owned()))
        .copied()
        .expect("files1 classified in the held report");
    assert!(
        held.hold,
        "hints=None holds an ordinary tiled leaf: {held:?}"
    );
    assert!(
        engine
            .world
            .settlement
            .learned_mins
            .contains_key(&WindowId("files1".to_owned())),
        "hidden reports cannot disprove the learned floor"
    );
    // Issue the send with the readable declared-empty hidden fact.
    let issue = accepted(
        &mut engine,
        &matched_report(
            seq,
            declared_empty(true),
            Some(seq),
            Some(send_numbered("cal", true)),
            "cal",
        ),
    );
    let issue_frame = row(&issue, "cal").effective_frame.expect("issue cal");
    assert_eq!(
        issue_frame,
        rect(884, 420, 388, 372),
        "production-learned 500px floor squeezes the cal column at issue"
    );
    assert_suppressed_rows(&issue, &["files1", "files2", "files3"]);
    let mut seen = matched_report(seq + 1, declared_empty(false), None, None, "cal");
    if let Some(transfer) = issue
        .transfers
        .iter()
        .find(|t| t.kind == crate::world_report::TransferKind::Window(WindowId("cal".to_owned())))
    {
        seen.member_attempts.push(proving_attempt(
            &transfer.operation_id,
            "cal",
            &source,
            &dest,
        ));
    }
    let reveal = accepted(&mut engine, &seen);
    assert_eq!(
        row(&reveal, "cal").effective_frame,
        Some(issue_frame),
        "learned-floor issue frame must survive reveal"
    );
}

fn matched_with_files1_min(min_w: i32, hidden_dest: bool) -> Vec<WindowFact> {
    let mut facts = if hidden_dest {
        matched_dest_hidden()
    } else {
        matched_visible()
    };
    for fact in &mut facts {
        if fact.window.0 == "files1" {
            fact.hints = Some(WindowSizeHints {
                min_w: Some(min_w),
                min_h: Some(294),
                max_w: None,
                max_h: None,
            });
        }
    }
    facts
}

/// Changed hidden hints are picked up by the NEXT plan (a second
/// stay-send into the still-hidden destination) with no frame write
/// to any hidden row, and the new plan is the reveal oracle.
fn second_send_frame(files1_min_w: i32) -> Rect {
    let (mut engine, seq, source, dest) = build_matched_hidden_dest();
    let first = accepted(
        &mut engine,
        &matched_report(
            seq,
            matched_dest_hidden(),
            Some(seq),
            Some(send_numbered("cal", false)),
            "cal",
        ),
    );
    let mut second_windows = matched_with_files1_min(files1_min_w, true);
    for fact in &mut second_windows {
        if fact.window.0 == "cal" {
            fact.visibility.visible = Some(false);
            fact.visibility.suppression_owned = Some(true);
            fact.host_hidden = Some(true);
        }
    }
    let mut second_report = matched_report(
        seq + 1,
        second_windows,
        Some(seq + 1),
        Some(send_numbered("source-peer", false)),
        "source-peer",
    );
    if let Some(transfer) = first
        .transfers
        .iter()
        .find(|t| t.kind == crate::world_report::TransferKind::Window(WindowId("cal".to_owned())))
    {
        second_report.member_attempts.push(proving_attempt(
            &transfer.operation_id,
            "cal",
            &source,
            &dest,
        ));
    }
    let issue = accepted(&mut engine, &second_report);
    assert_suppressed_rows(&issue, &["files1", "files2", "files3", "cal"]);
    let issue_frame = row(&issue, "source-peer")
        .effective_frame
        .or(row(&issue, "source-peer").allocation)
        .expect("second issue frame");
    let mut reveal_report = matched_report(
        seq + 2,
        matched_with_files1_min(files1_min_w, false),
        None,
        None,
        "source-peer",
    );
    if let Some(transfer) = issue.transfers.iter().find(|t| {
        t.kind == crate::world_report::TransferKind::Window(WindowId("source-peer".to_owned()))
    }) {
        reveal_report.member_attempts.push(proving_attempt(
            &transfer.operation_id,
            "source-peer",
            &source,
            &dest,
        ));
    }
    let reveal = accepted(&mut engine, &reveal_report);
    assert_eq!(
        row(&reveal, "source-peer").effective_frame,
        Some(issue_frame),
        "second-send plan survives reveal at min_w={files1_min_w}"
    );
    issue_frame
}

#[test]
fn matched_changed_hidden_hints_replan_next_send_without_hidden_writes() {
    let baseline = second_send_frame(360);
    let changed = second_send_frame(500);
    assert_ne!(
        baseline, changed,
        "changed hidden hint must move the next hidden-endpoint plan"
    );
}

/// Display reproject while the destination stays hidden: the send is
/// issued at a shrunk display and the issuing tile must equal the
/// reveal oracle at the new bounds (and differ from the old bounds).
#[test]
fn matched_display_shrink_reprojects_hidden_dest_plan() {
    let (mut engine, seq, source, dest) = build_matched_hidden_dest();
    let small =
        |s: u64, windows: Vec<WindowFact>, cmd_seq: Option<u64>, command: Option<WorldCommand>| {
            let mut r = matched_report(s, windows, cmd_seq, command, "cal");
            r.screens[0].full_rect = Some(rect(0, 0, 800, 600));
            r.screens[0].work_area = Some(rect(0, 32, 800, 568));
            r
        };
    let issue = accepted(
        &mut engine,
        &small(
            seq,
            matched_dest_hidden(),
            Some(seq),
            Some(send_numbered("cal", true)),
        ),
    );
    let issue_frame = row(&issue, "cal").effective_frame.expect("issue cal");
    assert_suppressed_rows(&issue, &["files1", "files2", "files3"]);
    let mut seen = small(seq + 1, matched_visible(), None, None);
    if let Some(transfer) = issue
        .transfers
        .iter()
        .find(|t| t.kind == crate::world_report::TransferKind::Window(WindowId("cal".to_owned())))
    {
        seen.member_attempts.push(proving_attempt(
            &transfer.operation_id,
            "cal",
            &source,
            &dest,
        ));
    }
    let reveal = accepted(&mut engine, &seen);
    assert_eq!(
        row(&reveal, "cal").effective_frame,
        Some(issue_frame),
        "shrunk-display issue survives reveal"
    );
    assert_ne!(
        issue_frame,
        rect(744, 420, 528, 372),
        "new bounds must reproject the tile"
    );
}

/// Bounds-driven capacity parity: at a display too small for the plain
/// three-tile tree, hidden limited peers park as suppressed capacity
/// floats at issue and restore as visible capacity floats at reveal -
/// the same victim set as the no-hints visible reveal. This parity is
/// driven by the tiny bounds, not by hints: minimum overconstraint
/// alone never selects victims (B6, the plain-project failure does,
/// and the hinted allocator keeps base sizes when minima are
/// infeasible), so hints neither cause nor prevent eviction here.
fn tiny_capacity_victims(
    limited: bool,
) -> (
    std::collections::BTreeSet<String>,
    std::collections::BTreeSet<String>,
) {
    use crate::world_report::FloatOrigin;
    let (mut engine, seq, _, dest) = build_matched_hidden_dest();
    let dest_key = crate::session::DomainKey {
        output: OutputId("out-a".to_owned()),
        workspace: WorkspaceId(dest.clone()),
    };
    let tint = |facts: &mut Vec<WindowFact>| {
        if !limited {
            for fact in facts.iter_mut() {
                if fact.window.0.starts_with("files") {
                    fact.hints = Some(WindowSizeHints::none());
                }
            }
        }
    };
    let mut partial = matched_dest_hidden();
    partial[2].visibility.visible = Some(true);
    partial[2].visibility.suppression_owned = Some(false);
    partial[2].host_hidden = Some(false);
    tint(&mut partial);
    let mut select_report = matched_report(
        seq,
        partial.clone(),
        Some(seq),
        Some(WorldCommand::SelectWorkspace {
            output: OutputId("out-a".to_owned()),
            workspace: WorkspaceId(dest.clone()),
        }),
        "files1",
    );
    select_report.screens[0].full_rect = Some(rect(0, 0, 24, 24));
    select_report.screens[0].work_area = Some(rect(0, 0, 24, 24));
    let selected = accepted(&mut engine, &select_report);
    assert_suppressed_rows(&selected, &["files2", "files3"]);
    let mut parked = std::collections::BTreeSet::new();
    for id in ["files1", "files2", "files3"] {
        if engine
            .world
            .layout()
            .is_capacity_float(&dest_key, &WindowId(id.to_owned()))
        {
            parked.insert(id.to_owned());
        }
    }
    let mut revealed = matched_visible();
    tint(&mut revealed);
    let mut reveal_report = matched_report(seq + 1, revealed, None, None, "files1");
    reveal_report.screens[0].full_rect = Some(rect(0, 0, 24, 24));
    reveal_report.screens[0].work_area = Some(rect(0, 0, 24, 24));
    let reveal = accepted(&mut engine, &reveal_report);
    let mut victims = std::collections::BTreeSet::new();
    for id in ["files1", "files2", "files3"] {
        let r = row(&reveal, id);
        if r.floating {
            assert_eq!(
                r.float_origin,
                Some(FloatOrigin::Capacity),
                "{id} capacity origin at reveal (limited={limited})"
            );
            assert_eq!(r.allocation, None, "{id} takes no tile slot at reveal");
            victims.insert(id.to_owned());
        }
    }
    (parked, victims)
}

#[test]
fn matched_capacity_victims_bounds_driven_parity_hidden_vs_visible() {
    let (parked_limited, victims_limited) = tiny_capacity_victims(true);
    let (parked_plain, victims_plain) = tiny_capacity_victims(false);
    assert!(!victims_limited.is_empty(), "tiny tree must evict someone");
    assert_eq!(
        parked_limited, parked_plain,
        "parked capacity set at issue: limited vs no-hints"
    );
    assert_eq!(
        victims_limited, victims_plain,
        "reveal capacity victims: limited vs no-hints visible oracle"
    );
    assert_eq!(
        parked_limited, victims_limited,
        "parked victims restore as the same visible capacity floats"
    );
}

/// Cross-output migration flight must keep planning the visible tile
/// with its still-hidden limited peers' hints: the frame issued in
/// the migration command's own reply (destination layout, while the
/// native facts still report the stale source output) must equal the
/// frame on every later in-flight report, the settled arrival with
/// the peers still hidden, and the final all-visible reveal. The
/// all-visible pre-migration frames are the oracle, so a hint drop
/// during flight (visible tile widened to a plain third) fails at
/// issue even though arrival/reveal would re-plan correctly.
#[test]
fn migration_flight_hidden_hints_plan_matches_settled_and_reveal() {
    // Two matched 1280x800 outputs: out-b at x=1280, same work area
    // shape, so destination tiles are the source tiles rebased +1280.
    fn mig_report(
        seq: u64,
        windows: Vec<WindowFact>,
        command_seq: Option<u64>,
        command: Option<WorldCommand>,
        focused: &str,
    ) -> WorldReportV4 {
        let mut r = matched_report(seq, windows, command_seq, command, focused);
        let mut b = screen("out-b", 1280);
        b.full_rect = Some(rect(1280, 0, 1280, 800));
        b.work_area = Some(rect(1280, 32, 1280, 768));
        r.screens.push(b);
        r
    }
    // files3 stays visible; files1/files2 are the hidden limited peers.
    // files3 is the unpinned remainder of the tree (528px beside the two
    // 360px-pinned peers), so dropping either hidden lane widens it
    // observably instead of being masked by the visible tile's own floor.
    let files_state = |hidden_peers: bool, on_b: bool| {
        let mut facts = matched_visible();
        for f in &mut facts {
            let id = f.window.0.clone();
            if hidden_peers && (id == "files1" || id == "files2") {
                f.visibility.visible = Some(false);
                f.visibility.suppression_owned = Some(true);
                f.host_hidden = Some(true);
            }
            if on_b && id.starts_with("files") {
                f.output = Some(OutputId("out-b".to_owned()));
                if let Some(r) = &mut f.rect {
                    r.x += 1280;
                }
            }
        }
        facts
    };
    let mut engine = engine_with_caps(caps_both());
    let boot = accepted(
        &mut engine,
        &mig_report(1, matched_visible(), None, None, "cal"),
    );
    let source = row(&boot, "cal").workspace.clone();
    let dest = ring_ids(&boot, "out-a")[1].clone();
    let mut seq = 2u64;
    for id in ["files1", "files2", "files3"] {
        let sent = accepted(
            &mut engine,
            &mig_report(
                seq,
                matched_visible(),
                Some(seq),
                Some(send_numbered(id, false)),
                id,
            ),
        );
        assert_eq!(row(&sent, id).workspace, dest, "send {id} to dest");
        let mut seen = mig_report(seq + 1, matched_visible(), None, None, "cal");
        if let Some(transfer) = sent
            .transfers
            .iter()
            .find(|t| t.kind == crate::world_report::TransferKind::Window(WindowId(id.to_owned())))
        {
            seen.member_attempts
                .push(proving_attempt(&transfer.operation_id, id, &source, &dest));
        }
        accepted(&mut engine, &seen);
        seq += 2;
    }
    let select = |ws: &str| WorldCommand::SelectWorkspace {
        output: OutputId("out-a".to_owned()),
        workspace: WorkspaceId(ws.to_owned()),
    };
    accepted(
        &mut engine,
        &mig_report(
            seq,
            matched_visible(),
            Some(seq),
            Some(select(&dest)),
            "files3",
        ),
    );
    seq += 1;
    let mut settled_visible = None;
    for _ in 0..2 {
        settled_visible = Some(accepted(
            &mut engine,
            &mig_report(seq, matched_visible(), None, None, "files3"),
        ));
        seq += 1;
    }
    // Same-topology all-visible oracle on out-a.
    let settled_visible = settled_visible.expect("settled visible reports");
    let pre: std::collections::BTreeMap<String, Rect> = ["files1", "files2", "files3"]
        .iter()
        .map(|id| {
            (
                id.to_string(),
                row(&settled_visible, id)
                    .effective_frame
                    .expect("oracle tile"),
            )
        })
        .collect();
    assert_eq!(
        pre["files3"].w, 528,
        "visible oracle leaves files3 the 528px remainder beside the two 360px-pinned peers"
    );
    let rebased = |id: &str| Rect {
        x: pre[id].x + 1280,
        ..pre[id]
    };
    // Hide the limited peers; the visible tile must already plan with
    // their hints pre-migration (same topology, source output). Each
    // publish plans afresh from the current hints - no issued frame is
    // reused - so a dropped hidden hint widens files3 on this report.
    for _ in 0..2 {
        let hidden_reply = accepted(
            &mut engine,
            &mig_report(seq, files_state(true, false), None, None, "files3"),
        );
        seq += 1;
        assert_eq!(
            row(&hidden_reply, "files3").effective_frame,
            Some(pre["files3"]),
            "pre-migration hidden-hint plan equals the visible oracle"
        );
        assert_suppressed_rows(&hidden_reply, &["files1", "files2"]);
    }
    // Issue the cross-output migration. The reply must carry the
    // actual Migration flight and the visible tile's target frame on
    // the destination output. This publish also plans afresh.
    let (outcome, dispositions) = engine.handle_report(
        &mig_report(
            seq,
            files_state(true, false),
            Some(seq),
            Some(WorldCommand::MigrateWorkspace {
                source_output: OutputId("out-a".to_owned()),
                target_output: OutputId("out-b".to_owned()),
                workspace: WorkspaceId(dest.clone()),
            }),
            "files3",
        ),
        &[],
    );
    let issued = match outcome {
        WorldOutcome::Accepted(reply) => reply,
        other => panic!("migration must accept, got {other:?}"),
    };
    assert!(
        dispositions.iter().any(|d| matches!(
            d.disposition,
            crate::world_report::CommandDisposition::Executed(_)
        )),
        "migration must execute, got {dispositions:?}"
    );
    seq += 1;
    let migration = issued
        .transfers
        .iter()
        .find(|t| matches!(t.kind, crate::world_report::TransferKind::Migration))
        .expect("issuing reply retains the migration flight");
    assert_eq!(migration.target_output, OutputId("out-b".to_owned()));
    let issue_frame = row(&issued, "files3")
        .effective_frame
        .expect("visible tile gets a migration target frame");
    assert_eq!(
        row(&issued, "files3").output,
        OutputId("out-b".to_owned()),
        "issued frame is on the destination output, not the stale source"
    );
    assert_eq!(
        row(&issued, "files3").workspace,
        migration.target_workspace,
        "visible tile homes on the migration target workspace at issue"
    );
    assert_eq!(
        issue_frame,
        rebased("files3"),
        "issued migration target frame equals the hinted reveal oracle rebased to out-b"
    );
    assert_suppressed_rows(&issued, &["files1", "files2"]);
    let proving = |window: &str| crate::world_report::MemberAttempt {
        operation_id: migration.operation_id.clone(),
        window: WindowId(window.to_owned()),
        target_output: OutputId("out-b".to_owned()),
        target_workspace: migration.target_workspace.clone(),
        disposition: crate::world_report::FrameSetter::Accepted.into(),
        pre: Some(crate::world_report::WorkspaceRef::Logical {
            output: OutputId("out-a".to_owned()),
            workspace: WorkspaceId(dest.clone()),
        }),
        post: Some(crate::world_report::WorkspaceRef::Logical {
            output: OutputId("out-b".to_owned()),
            workspace: WorkspaceId(migration.target_workspace.clone()),
        }),
        attempt_ms: 7,
    };
    // In flight: native facts still report the stale source output
    // (files_state(true, false)) while peers stay hidden. The flight
    // and the hinted target frame must survive unchanged; each publish
    // plans afresh, so a dropped hint or dropped suppressed peer
    // widens files3 here rather than reusing the issued frame.
    for _ in 0..2 {
        let inflight = accepted(
            &mut engine,
            &mig_report(seq, files_state(true, false), None, None, "files3"),
        );
        seq += 1;
        assert!(
            inflight.transfers.iter().any(|t| {
                matches!(t.kind, crate::world_report::TransferKind::Migration)
                    && t.operation_id == migration.operation_id
                    && t.target_output == OutputId("out-b".to_owned())
            }),
            "migration flight retained in flight: {:?}",
            inflight.transfers
        );
        assert_eq!(
            row(&inflight, "files3").output,
            OutputId("out-b".to_owned()),
            "in-flight row still targets the destination output despite stale source facts"
        );
        assert_eq!(
            row(&inflight, "files3").effective_frame,
            Some(issue_frame),
            "in-flight frame equals the issued migration target frame"
        );
        assert_suppressed_rows(&inflight, &["files1", "files2"]);
    }
    // Settled arrival: facts now report out-b, peers still hidden,
    // with proving attempts for every migrating member.
    let mut arrival = mig_report(seq, files_state(true, true), None, None, "files3");
    arrival.member_attempts = ["files1", "files2", "files3"]
        .iter()
        .map(|w| proving(w))
        .collect();
    let arrived = accepted(&mut engine, &arrival);
    seq += 1;
    assert_eq!(
        row(&arrived, "files3").effective_frame,
        Some(issue_frame),
        "settled arrival (peers hidden) equals the issued migration frame"
    );
    assert_suppressed_rows(&arrived, &["files1", "files2"]);
    // Reveal: same topology, all visible on out-b. Every tile must
    // land on its rebased all-visible oracle, the visible tile
    // included - no replan on reveal.
    let mut reveal = mig_report(seq, files_state(false, true), None, None, "files3");
    reveal.member_attempts = ["files1", "files2", "files3"]
        .iter()
        .map(|w| proving(w))
        .collect();
    let revealed = accepted(&mut engine, &reveal);
    for id in ["files1", "files2", "files3"] {
        assert_eq!(
            row(&revealed, id).effective_frame,
            Some(rebased(id)),
            "reveal {id} frame equals its rebased oracle (same topology)"
        );
        assert!(
            !row(&revealed, id).floating,
            "reveal {id} tiles, not capacity-floated"
        );
    }
    assert_eq!(
        row(&revealed, "files3").effective_frame,
        Some(issue_frame),
        "reveal frame equals the issued migration frame: no hint-drop replan"
    );
}
