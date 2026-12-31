//! Iconic membership, async hide, show and focus, and state-target and intent reconciliation.

use super::*;

// --- iconic membership lane (world-contract: minimized subjects carry no
// frame or facts; membership proves through the lifetime alone) ---

/// Iconic subject: the observation carries no frame or facts (minimize
/// omission), the live window reports the adapter's iconic classification,
/// and a retained window transfer targets `ws2`.
fn iconic_shapes() -> (Rig, HostDiff, FreshHost, FakeNative, String) {
    let rig = rig();
    let target = "ws2".to_owned();
    let (diff, mut fresh, mut native) = converted(&rig);
    if let Some(base) = fresh.baseline.get_mut("w1") {
        base.frame = None;
        base.facts = None;
        base.iconic = true;
    }
    if let Some(live) = native.windows.get_mut("w1") {
        live.frame = None;
        live.facts = None;
        live.iconic = true;
    }
    (rig, diff, fresh, native, target)
}

fn iconic_reply(rig: &Rig, target: &str, op: &str) -> WorldReplyV4 {
    let mut reply = reply_shell(
        7,
        1,
        &[
            (rig.out.as_str(), rig.ws.as_str()),
            (rig.out.as_str(), target),
        ],
    );
    reply.windows.push(member_row(&rig.out, &rig.ws, "w1"));
    reply
        .transfers
        .push(window_transfer(op, "w1", &rig.out, target, false, false));
    reply
}

#[test]
fn iconic_transfer_already_at_target_reports_no_call_receipt() {
    let (rig, mut diff, fresh, mut native, target) = iconic_shapes();
    native.windows.get_mut("w1").expect("live w1").workspace = target.clone();
    let reply = iconic_reply(&rig, &target, "op-iconic-at");
    let (stats, members, views) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(members.len(), 1, "{members:?}");
    let attempt = &members[0];
    assert_eq!(attempt.window.0, "w1");
    assert_eq!(attempt.disposition, MemberDisposition::AlreadyAtTarget);
    assert_eq!(attempt.pre, Some(workspace_ref(&rig.out, &target)));
    assert_eq!(attempt.pre, attempt.post);
    assert!(diff.effects.is_member_attempted("op-iconic-at", "w1"));
    assert_eq!(
        native.membership_writes, 0,
        "no setter for a proven arrival"
    );
    assert_eq!(stats.membership_writes, 0);
    assert!(views.is_empty());
}

#[test]
fn iconic_transfer_moves_membership_without_frame_or_facts() {
    let (rig, mut diff, fresh, mut native, target) = iconic_shapes();
    let reply = iconic_reply(&rig, &target, "op-iconic-move");
    let (stats, members, views) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(members.len(), 1, "{members:?}");
    let attempt = &members[0];
    assert_eq!(
        attempt.disposition,
        MemberDisposition::Called(FrameSetter::Accepted)
    );
    assert_eq!(attempt.pre, Some(workspace_ref(&rig.out, &rig.ws)));
    assert_eq!(attempt.post, Some(workspace_ref(&rig.out, &target)));
    assert_eq!(native.membership_writes, 1);
    assert_eq!(native.membership_frames, vec![None], "never a frame write");
    assert_eq!(
        native.frame_writes, 0,
        "no geometry write for an iconic row"
    );
    assert_eq!(stats.membership_writes, 1);
    assert!(views.is_empty());
}

// --- visibility staging: no transient latch, async settle ---

#[test]
fn hide_waits_for_controlled_authority_without_latching() {
    let rig = rig();
    let (mut diff, fresh, mut native) = converted(&rig);
    let mut reply = reply_shell(7, 1, &[(rig.out.as_str(), rig.ws.as_str())]);
    let mut row = member_row(&rig.out, &rig.ws, "w1");
    row.visibility = Some(VisibilityTarget {
        shown: false,
        revision: 1,
        fallback: false,
    });
    reply.windows.push(row.clone());
    let (stats, _, _) = apply(&mut diff, &reply, &fresh, &mut native);
    assert!(native.hide_calls.is_empty());
    assert!(stats.held >= 1);
    assert!(
        diff.take_visibility_attempts().is_empty(),
        "a transient held authority must not latch a row"
    );

    // The authority clears; the same tuple now hides.
    reply.windows[0].visibility_authority = Auth::Controlled;
    let (stats, _, _) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(native.hide_calls, vec!["w1".to_owned()]);
    assert!(stats.staged_hides >= 1);
    let attempts = diff.take_visibility_attempts();
    assert_eq!(attempts.len(), 1, "{attempts:?}");
    let attempt = &attempts[0];
    assert_eq!(attempt.window.0, "w1");
    assert!(!attempt.target);
    assert!(matches!(
        attempt.disposition,
        VisibilityDisposition::Called {
            setter: FrameSetter::Accepted,
            ..
        }
    ));
    let post = attempt.post.expect("post read");
    assert_eq!(post.visibility.visible, Some(false));
    assert_eq!(post.visibility.suppression_owned, Some(true));
    assert_eq!(post.host_hidden, Some(false));
}

/// A pre-post hook interruption latches no hide record and emits no
/// attempt: the pass stops, and the same tuple hides once a later
/// pass runs without the interruption.
#[test]
fn hook_interrupted_hide_emits_no_row_and_later_pass_hides() {
    let rig = rig();
    let (mut diff, fresh, mut native) = converted(&rig);
    native.hook_interrupt_hide.insert("w1".to_owned());
    let mut reply = reply_shell(7, 1, &[(rig.out.as_str(), rig.ws.as_str())]);
    let mut row = member_row(&rig.out, &rig.ws, "w1");
    row.visibility = Some(VisibilityTarget {
        shown: false,
        revision: 1,
        fallback: false,
    });
    row.visibility_authority = Auth::Controlled;
    reply.windows.push(row);
    let (stats, _, _) = apply(&mut diff, &reply, &fresh, &mut native);
    assert!(stats.stopped_mid_apply, "{stats:?}");
    assert!(native.hide_calls.is_empty(), "no setter ran");
    assert!(
        diff.take_visibility_attempts().is_empty(),
        "hook interruption emits no attempt, never a terminal Threw"
    );

    native.hook_interrupt_hide.clear();
    let (stats, _, _) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(native.hide_calls, vec!["w1".to_owned()]);
    assert!(stats.staged_hides >= 1);
    let attempts = diff.take_visibility_attempts();
    assert_eq!(attempts.len(), 1, "{attempts:?}");
    assert!(matches!(
        attempts[0].disposition,
        VisibilityDisposition::Called {
            setter: FrameSetter::Accepted,
            ..
        }
    ));
}

/// Partial batch: a hook-interrupted peer latches nothing while the
/// cleanly posted peer's real Accepted outcome settles in the same
/// pass; the interrupted tuple hides on the next pass.
#[test]
fn hook_interrupted_hide_peer_preserves_posted_result() {
    let rig = rig();
    let (mut diff, fresh, mut native) = converted(&rig);
    native.hook_interrupt_hide.insert("w2".to_owned());
    let mut reply = reply_shell(7, 1, &[(rig.out.as_str(), rig.ws.as_str())]);
    for token in ["w1", "w2"] {
        let mut row = member_row(&rig.out, &rig.ws, token);
        row.visibility = Some(VisibilityTarget {
            shown: false,
            revision: 1,
            fallback: false,
        });
        row.visibility_authority = Auth::Controlled;
        reply.windows.push(row);
    }
    let (stats, _, _) = apply(&mut diff, &reply, &fresh, &mut native);
    assert!(stats.stopped_mid_apply, "{stats:?}");
    assert_eq!(native.hide_calls, vec!["w1".to_owned()]);
    let attempts = diff.take_visibility_attempts();
    assert_eq!(attempts.len(), 1, "{attempts:?}");
    assert_eq!(attempts[0].window.0, "w1");
    assert!(matches!(
        attempts[0].disposition,
        VisibilityDisposition::Called {
            setter: FrameSetter::Accepted,
            ..
        }
    ));

    native.hook_interrupt_hide.clear();
    let _ = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(
        native.hide_calls,
        vec!["w1".to_owned(), "w2".to_owned()],
        "the settled peer never reposts; the interrupted peer hides now"
    );
    let attempts = diff.take_visibility_attempts();
    assert!(
        attempts.iter().any(|attempt| attempt.window.0 == "w2"
            && matches!(
                attempt.disposition,
                VisibilityDisposition::Called {
                    setter: FrameSetter::Accepted,
                    ..
                }
            )),
        "the later pass settles the interrupted tuple: {attempts:?}"
    );
}

/// A pre-post hook interruption latches no show record and emits no
/// attempt; the same tuple reveals on a later uninterrupted pass.
#[test]
fn hook_interrupted_show_emits_no_row_and_later_pass_reveals() {
    let rig = rig();
    let (mut diff, fresh, mut native) = converted(&rig);
    // Commit the hide claim first (landed): the show lane's subject.
    let mut hide_reply = reply_shell(7, 1, &[(rig.out.as_str(), rig.ws.as_str())]);
    let mut hide_row = member_row(&rig.out, &rig.ws, "w1");
    hide_row.visibility = Some(VisibilityTarget {
        shown: false,
        revision: 1,
        fallback: false,
    });
    hide_row.visibility_authority = Auth::Controlled;
    hide_reply.windows.push(hide_row);
    let _ = apply(&mut diff, &hide_reply, &fresh, &mut native);
    assert_eq!(native.hide_calls, ["w1"]);
    let _ = diff.take_visibility_attempts();

    native.hook_interrupt_reveal.insert("w1".to_owned());
    let mut show_reply = reply_shell(7, 2, &[(rig.out.as_str(), rig.ws.as_str())]);
    let mut show_row = member_row(&rig.out, &rig.ws, "w1");
    show_row.visibility = Some(VisibilityTarget {
        shown: true,
        revision: 2,
        fallback: false,
    });
    show_row.visibility_authority = Auth::Controlled;
    show_reply.windows.push(show_row);
    let (stats, _, _) = apply(&mut diff, &show_reply, &fresh, &mut native);
    assert!(stats.stopped_mid_apply, "{stats:?}");
    assert!(native.reveal_calls.is_empty(), "no setter ran");
    assert!(
        diff.take_visibility_attempts().is_empty(),
        "hook interruption emits no attempt, never a terminal Threw"
    );

    native.hook_interrupt_reveal.clear();
    let _ = apply(&mut diff, &show_reply, &fresh, &mut native);
    assert_eq!(native.reveal_calls, ["w1"]);
    let attempts = diff.take_visibility_attempts();
    assert_eq!(attempts.len(), 1, "{attempts:?}");
    assert!(attempts[0].target);
    assert!(matches!(
        attempts[0].disposition,
        VisibilityDisposition::Called {
            setter: FrameSetter::Accepted,
            ..
        }
    ));
}

#[test]
fn async_hide_holds_visible_or_unreadable_until_a_later_proven_sample() {
    let rig = rig();
    let (mut diff, fresh, mut native) = converted(&rig);
    native.pending_hide.insert("w1".to_owned());
    let mut reply = reply_shell(7, 1, &[(rig.out.as_str(), rig.ws.as_str())]);
    let mut row = member_row(&rig.out, &rig.ws, "w1");
    row.visibility = Some(VisibilityTarget {
        shown: false,
        revision: 1,
        fallback: false,
    });
    row.visibility_authority = Auth::Controlled;
    reply.windows.push(row);

    let (stats, _, _) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(stats.staged_hides, 1);
    assert!(stats.departures_hidden_mono_ms.is_none());
    assert!(native.windows["w1"].hidden);
    assert!(
        native.windows["w1"].facts.unwrap().visible,
        "the setter has not landed"
    );
    assert!(diff.take_visibility_attempts().is_empty());

    let live = native.windows.get_mut("w1").unwrap();
    live.facts = None;
    let _ = apply(&mut diff, &reply, &fresh, &mut native);
    assert!(diff.take_visibility_attempts().is_empty());

    native.windows.get_mut("w1").unwrap().facts = Some(WindowFacts {
        visible: false,
        ..plain_facts()
    });
    let (stats, _, _) = apply(&mut diff, &reply, &fresh, &mut native);
    assert!(stats.departures_hidden_mono_ms.is_some());
    assert_eq!(native.hide_calls, ["w1"]);
    let attempts = diff.take_visibility_attempts();
    assert_eq!(attempts.len(), 1);
    let post = attempts[0].post.unwrap();
    assert_eq!(post.visibility.visible, Some(false));
    assert_eq!(post.visibility.suppression_owned, Some(true));
    assert_eq!(post.minimized, Some(false));
}

/// Hung-hide recovery, in-session: a hide that timed out unconfirmed
/// retains its claim while the window still reads visible. A switch-back
/// (per-window show target, no View transfer in this reply) must hold
/// without spending the show tuple or calling reveal; when the late hide
/// finally lands, the same show target reveals exactly once and settles
/// as our own suppression, never as an unsupported external close.
#[test]
fn uncertain_hide_switch_back_holds_while_visible_then_reveals_once_after_late_landing() {
    let rig = rig();
    let (mut diff, fresh, mut native) = converted(&rig);
    native.uncertain_hide.insert("w1".to_owned());
    let mut hide_reply = reply_shell(7, 1, &[(rig.out.as_str(), rig.ws.as_str())]);
    let mut hide_row = member_row(&rig.out, &rig.ws, "w1");
    hide_row.visibility = Some(VisibilityTarget {
        shown: false,
        revision: 1,
        fallback: false,
    });
    hide_row.visibility_authority = Auth::Controlled;
    hide_reply.windows.push(hide_row);

    let (stats, _, _) = apply(&mut diff, &hide_reply, &fresh, &mut native);
    assert_eq!(stats.staged_hides, 1);
    assert_eq!(native.hide_calls, ["w1"]);
    assert!(native.windows["w1"].hidden, "the claim is committed");
    assert!(
        native.windows["w1"].facts.unwrap().visible,
        "the timed-out post has not landed"
    );
    assert!(
        diff.take_visibility_attempts().is_empty(),
        "an unconfirmed hide stays pending, never a verdict"
    );

    // Switch back while the window still reads visible: the show target
    // holds unspent (no row, no reveal), however often it is redelivered.
    let mut show_reply = reply_shell(7, 2, &[(rig.out.as_str(), rig.ws.as_str())]);
    let mut show_row = member_row(&rig.out, &rig.ws, "w1");
    show_row.visibility = Some(VisibilityTarget {
        shown: true,
        revision: 2,
        fallback: false,
    });
    show_row.visibility_authority = Auth::Controlled;
    show_reply.windows.push(show_row);
    for _ in 0..2 {
        let (stats, _, _) = apply(&mut diff, &show_reply, &fresh, &mut native);
        assert!(
            native.reveal_calls.is_empty(),
            "no reveal while the hide claim is unconfirmed and visible"
        );
        assert!(
            diff.take_visibility_attempts().is_empty(),
            "the show tuple stays unspent while the late hide is outstanding"
        );
        assert!(stats.held >= 1, "the switch-back holds, never settles");
    }

    // The late hide lands: the retained claim now reads as our own
    // suppression, so the held show target reveals (once, pending proof).
    native.skip_reveal.insert("w1".to_owned());
    native.land_deferred_hide("w1");
    assert!(!native.windows["w1"].facts.unwrap().visible);
    let _ = apply(&mut diff, &show_reply, &fresh, &mut native);
    assert_eq!(native.reveal_calls, ["w1"]);
    assert!(
        diff.take_visibility_attempts().is_empty(),
        "an accepted reveal that has not landed emits no row"
    );

    // Redelivery re-reads without re-actuating; the landed reveal settles
    // exactly one Called row for the held tuple.
    let _ = apply(&mut diff, &show_reply, &fresh, &mut native);
    assert_eq!(native.reveal_calls.len(), 1, "never re-actuate the reveal");
    native.skip_reveal.clear();
    let live = native.windows.get_mut("w1").expect("live w1");
    live.hidden = false;
    live.facts.as_mut().expect("facts").visible = true;
    let _ = apply(&mut diff, &show_reply, &fresh, &mut native);
    assert_eq!(native.reveal_calls.len(), 1);
    let attempts = diff.take_visibility_attempts();
    assert_eq!(attempts.len(), 1, "{attempts:?}");
    let attempt = &attempts[0];
    assert!(attempt.target);
    assert!(matches!(
        attempt.disposition,
        VisibilityDisposition::Called {
            setter: FrameSetter::Accepted,
            ..
        }
    ));
    let post = attempt.post.expect("proven post");
    assert_eq!(post.visibility.visible, Some(true));
    assert_eq!(post.visibility.suppression_owned, Some(false));
}

/// Combined-route twin of the hung-hide recovery above: an ordinary
/// (non-yielding) View transfer must hold before its op is spent while an
/// entering shown target's committed hide is unconfirmed and still reads
/// visible. Once the late hide lands, the retained switch runs exactly
/// once as the single reveal authority - the per-window lane never
/// duplicates it with its own reveal.
#[test]
fn uncertain_hide_combined_view_holds_before_spending_then_switches_once_after_landing() {
    let rig = rig();
    let (mut diff, fresh, mut native) = converted(&rig);
    native.uncertain_hide.insert("w1".to_owned());
    let mut hide_reply = reply_shell(7, 1, &[(rig.out.as_str(), rig.ws.as_str())]);
    let mut hide_row = member_row(&rig.out, &rig.ws, "w1");
    hide_row.visibility = Some(VisibilityTarget {
        shown: false,
        revision: 1,
        fallback: false,
    });
    hide_row.visibility_authority = Auth::Controlled;
    hide_reply.windows.push(hide_row);
    let _ = apply(&mut diff, &hide_reply, &fresh, &mut native);
    assert!(native.windows["w1"].hidden, "the claim is committed");
    assert!(
        native.windows["w1"].facts.unwrap().visible,
        "the timed-out post has not landed"
    );
    assert!(diff.take_visibility_attempts().is_empty());

    // Entering shown target on ws2 under an ordinary combined View.
    let ws2 = "ws2".to_owned();
    native.windows.get_mut("w1").unwrap().workspace = ws2.clone();
    native.views.insert(rig.out.clone(), rig.ws.clone());
    let mut reply = reply_shell(
        7,
        2,
        &[
            (rig.out.as_str(), rig.ws.as_str()),
            (rig.out.as_str(), ws2.as_str()),
        ],
    );
    let mut row = member_row(&rig.out, &ws2, "w1");
    row.visibility = Some(VisibilityTarget {
        shown: true,
        revision: 2,
        fallback: false,
    });
    row.visibility_authority = Auth::Controlled;
    reply.windows.push(row);
    reply
        .transfers
        .push(view_transfer("op-view-combined", &rig.out, &ws2));

    let (stats, _, views) = apply(&mut diff, &reply, &fresh, &mut native);
    assert!(
        views.is_empty(),
        "no view result while the hide is unconfirmed: {views:?}"
    );
    assert!(
        !diff.effects.is_view_spent("op-view-combined"),
        "the view op stays unspent"
    );
    assert_eq!(
        native.views.get(&rig.out).map(String::as_str),
        Some(rig.ws.as_str())
    );
    assert!(
        native.reveal_calls.is_empty(),
        "no per-window reveal either"
    );
    assert!(diff.take_visibility_attempts().is_empty());
    assert!(stats.held >= 1, "the combined switch holds, never settles");

    native.land_deferred_hide("w1");
    assert!(!native.windows["w1"].facts.unwrap().visible);
    let (stats, _, views) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(views.len(), 1, "the retained switch runs once: {views:?}");
    assert_eq!(views[0].operation_id, "op-view-combined");
    assert!(diff.effects.is_view_spent("op-view-combined"));
    assert_eq!(stats.view_writes, 1);
    assert!(
        native.windows["w1"].facts.unwrap().visible,
        "the switch reveals the entering target"
    );
    assert!(!native.windows["w1"].hidden);
    assert!(
        native.reveal_calls.is_empty(),
        "the combined switch is the one reveal authority"
    );

    // Redelivery: the view already shows, so no second switch and no
    // duplicate per-window reveal; only the read-only receipt settles.
    let (_, _, views) = apply(&mut diff, &reply, &fresh, &mut native);
    assert!(views.is_empty());
    assert!(native.reveal_calls.is_empty());
    let attempts = diff.take_visibility_attempts();
    assert_eq!(attempts.len(), 1, "{attempts:?}");
    assert!(attempts[0].target);
}

/// Unreadable twin of the combined-route guard above: the entering
/// target's window cannot be read at all (`read_window` returns `None`,
/// not merely missing visibility facts), but its committed hide claim is
/// still marked unconfirmed. The marker alone must hold the combined
/// view unspent: an unreadable window proves nothing either way.
#[test]
fn uncertain_hide_marked_unreadable_combined_view_holds_unspent_until_landed() {
    let rig = rig();
    let (mut diff, fresh, mut native) = converted(&rig);
    native.uncertain_hide.insert("w1".to_owned());
    let mut hide_reply = reply_shell(7, 1, &[(rig.out.as_str(), rig.ws.as_str())]);
    let mut hide_row = member_row(&rig.out, &rig.ws, "w1");
    hide_row.visibility = Some(VisibilityTarget {
        shown: false,
        revision: 1,
        fallback: false,
    });
    hide_row.visibility_authority = Auth::Controlled;
    hide_reply.windows.push(hide_row);
    let _ = apply(&mut diff, &hide_reply, &fresh, &mut native);
    assert!(native.windows["w1"].hidden, "the claim is committed");
    assert!(
        native.windows["w1"].facts.unwrap().visible,
        "the timed-out post has not landed"
    );
    assert!(diff.take_visibility_attempts().is_empty());

    let ws2 = "ws2".to_owned();
    native.windows.get_mut("w1").unwrap().workspace = ws2.clone();
    native.views.insert(rig.out.clone(), rig.ws.clone());
    let mut reply = reply_shell(
        7,
        2,
        &[
            (rig.out.as_str(), rig.ws.as_str()),
            (rig.out.as_str(), ws2.as_str()),
        ],
    );
    let mut row = member_row(&rig.out, &ws2, "w1");
    row.visibility = Some(VisibilityTarget {
        shown: true,
        revision: 2,
        fallback: false,
    });
    row.visibility_authority = Auth::Controlled;
    reply.windows.push(row);
    reply
        .transfers
        .push(view_transfer("op-view-combined-unreadable", &rig.out, &ws2));

    // The window itself becomes unreadable: no live row remains for
    // `read_window` to return, while the unconfirmed mark persists.
    let saved = native.windows.remove("w1").expect("live w1");
    assert!(
        native.hide_uncertain("w1"),
        "the mark is known without a read"
    );

    let (stats, _, views) = apply(&mut diff, &reply, &fresh, &mut native);
    assert!(
        views.is_empty(),
        "no combined view spends over a marked unreadable target: {views:?}"
    );
    assert!(
        !diff.effects.is_view_spent("op-view-combined-unreadable"),
        "the view op stays unspent"
    );
    assert_eq!(
        native.views.get(&rig.out).map(String::as_str),
        Some(rig.ws.as_str())
    );
    assert!(native.reveal_calls.is_empty());
    assert!(diff.take_visibility_attempts().is_empty());
    assert!(stats.held >= 1, "the combined switch holds, never settles");

    // Readable again and the late hide landed: the retained switch runs
    // exactly once as the single reveal authority.
    native.windows.insert("w1".to_owned(), saved);
    native.land_deferred_hide("w1");
    assert!(!native.windows["w1"].facts.unwrap().visible);
    let (_, _, views) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(views.len(), 1, "the retained switch runs once: {views:?}");
    assert_eq!(views[0].operation_id, "op-view-combined-unreadable");
    assert!(diff.effects.is_view_spent("op-view-combined-unreadable"));
    assert!(native.reveal_calls.is_empty());
}

/// Migration-route twin of the hung-hide recovery: the pass-3b migration
/// target view is the same combined reveal authority, so it must hold
/// before spending the migration op while an entering member's committed
/// hide is unconfirmed. Landing the hide lets the target view spend once
/// and the paired refill follow in the same pass, ordering unchanged.
#[test]
fn uncertain_hide_migration_target_view_holds_before_spending_until_landed() {
    let rig = rig();
    let (mut diff, fresh, mut native) = converted(&rig);
    native.uncertain_hide.insert("w1".to_owned());
    let mut hide_reply = reply_shell(7, 1, &[(rig.out.as_str(), rig.ws.as_str())]);
    let mut hide_row = member_row(&rig.out, &rig.ws, "w1");
    hide_row.visibility = Some(VisibilityTarget {
        shown: false,
        revision: 1,
        fallback: false,
    });
    hide_row.visibility_authority = Auth::Controlled;
    hide_reply.windows.push(hide_row);
    let _ = apply(&mut diff, &hide_reply, &fresh, &mut native);
    assert!(native.windows["w1"].hidden, "the claim is committed");
    assert!(
        native.windows["w1"].facts.unwrap().visible,
        "the timed-out post has not landed"
    );
    assert!(diff.take_visibility_attempts().is_empty());

    let ws2 = "ws2".to_owned();
    for token in ["w1", "w2"] {
        native.windows.get_mut(token).unwrap().workspace = ws2.clone();
    }
    native
        .views
        .insert(rig.out.clone(), "ws-elsewhere".to_owned());
    let mut reply = reply_shell(
        7,
        2,
        &[
            (rig.out.as_str(), rig.ws.as_str()),
            (rig.out.as_str(), ws2.as_str()),
        ],
    );
    for token in ["w1", "w2"] {
        reply.windows.push(member_row(&rig.out, &ws2, token));
    }
    reply.transfers.push(TransferTargetV4 {
        operation_id: "op-mig-uncertain".to_owned(),
        kind: TransferKind::Migration,
        target_output: OutputId(rig.out.clone()),
        target_workspace: ws2.clone(),
        follow: false,
        held: false,
        command_seq: None,
        parent: None,
        detached_destination: None,
    });
    let mut refill = view_transfer("op-mig-uncertain-refill", &rig.out, &rig.ws);
    refill.parent = Some("op-mig-uncertain".to_owned());
    reply.transfers.push(refill);

    let (_, _, views) = apply(&mut diff, &reply, &fresh, &mut native);
    assert!(
        views.is_empty(),
        "no migration view spends over an unconfirmed hide: {views:?}"
    );
    assert!(
        !diff.effects.is_view_spent("op-mig-uncertain"),
        "the migration view op stays unspent"
    );
    assert!(!diff.effects.is_view_spent("op-mig-uncertain-refill"));
    assert_eq!(
        native.views.get(&rig.out).map(String::as_str),
        Some("ws-elsewhere")
    );

    native.land_deferred_hide("w1");
    let (_, _, views) = apply(&mut diff, &reply, &fresh, &mut native);
    assert!(
        views.iter().any(|v| v.operation_id == "op-mig-uncertain"),
        "the target view spends once the hide has landed: {views:?}"
    );
    assert!(diff.effects.is_view_spent("op-mig-uncertain"));
    assert_eq!(
        native.views.get(&rig.out).map(String::as_str),
        Some(rig.ws.as_str()),
        "the paired refill follows the proven target in the same pass"
    );
}

/// Follow-route twin: a follow view is the same combined switch for the
/// transferred window, so it holds unspent while that window's committed
/// hide reads visible-unconfirmed, then switches exactly once on landing.
#[test]
fn uncertain_hide_follow_view_holds_before_spending_until_landed() {
    let rig = rig();
    let (mut diff, fresh, mut native) = converted(&rig);
    native.uncertain_hide.insert("w1".to_owned());
    let mut hide_reply = reply_shell(7, 1, &[(rig.out.as_str(), rig.ws.as_str())]);
    let mut hide_row = member_row(&rig.out, &rig.ws, "w1");
    hide_row.visibility = Some(VisibilityTarget {
        shown: false,
        revision: 1,
        fallback: false,
    });
    hide_row.visibility_authority = Auth::Controlled;
    hide_reply.windows.push(hide_row);
    let _ = apply(&mut diff, &hide_reply, &fresh, &mut native);
    assert!(native.windows["w1"].hidden, "the claim is committed");
    assert!(
        native.windows["w1"].facts.unwrap().visible,
        "the timed-out post has not landed"
    );
    assert!(diff.take_visibility_attempts().is_empty());

    let ws2 = "ws2".to_owned();
    native.windows.get_mut("w1").unwrap().workspace = ws2.clone();
    native.views.insert(rig.out.clone(), rig.ws.clone());
    let mut reply = reply_shell(
        7,
        2,
        &[
            (rig.out.as_str(), rig.ws.as_str()),
            (rig.out.as_str(), ws2.as_str()),
        ],
    );
    reply.windows.push(member_row(&rig.out, &rig.ws, "w1"));
    reply.transfers.push(window_transfer(
        "op-follow-uncertain",
        "w1",
        &rig.out,
        &ws2,
        false,
        true,
    ));

    let (_, _, views) = apply(&mut diff, &reply, &fresh, &mut native);
    assert!(
        views.is_empty(),
        "no follow view spends over an unconfirmed hide: {views:?}"
    );
    assert!(
        !diff.effects.is_view_spent("op-follow-uncertain"),
        "the follow view op stays unspent"
    );
    assert_eq!(
        native.views.get(&rig.out).map(String::as_str),
        Some(rig.ws.as_str())
    );
    assert!(native.reveal_calls.is_empty());

    native.land_deferred_hide("w1");
    let (_, _, views) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(views.len(), 1, "the follow view switches once: {views:?}");
    assert_eq!(views[0].operation_id, "op-follow-uncertain");
    assert!(diff.effects.is_view_spent("op-follow-uncertain"));
    assert_eq!(
        native.views.get(&rig.out).map(String::as_str),
        Some(ws2.as_str())
    );
    assert!(
        native.windows["w1"].facts.unwrap().visible,
        "the follow switch reveals the transferred window"
    );
    assert!(native.reveal_calls.is_empty(), "never the per-window lane");
}

/// Shared follow-sibling scenario: transfer `w1` with `follow: true`
/// into `ws2` while marked sibling `w2` also enters that scope. The
/// native switch reveals every window homed at the target, so the
/// sibling's visibility desire only parameterises the entering row -
/// a shown command or a commandless (`None`) row. Either way the
/// follow view must hold unspent while the sibling hide reads
/// visible-unconfirmed, then spend once on landing and really reveal
/// the sibling through the combined switch, never the per-window lane.
fn follow_sibling_holds_for_marked_sibling_until_landed(
    operation_id: &str,
    sibling_visibility: Option<VisibilityTarget>,
) {
    let rig = rig();
    let (mut diff, fresh, mut native) = converted(&rig);
    native.uncertain_hide.insert("w2".to_owned());
    let mut hide_reply = reply_shell(7, 1, &[(rig.out.as_str(), rig.ws.as_str())]);
    let mut hide_row = member_row(&rig.out, &rig.ws, "w2");
    hide_row.visibility = Some(VisibilityTarget {
        shown: false,
        revision: 1,
        fallback: false,
    });
    hide_row.visibility_authority = Auth::Controlled;
    hide_reply.windows.push(hide_row);
    let _ = apply(&mut diff, &hide_reply, &fresh, &mut native);
    assert!(native.windows["w2"].hidden, "the claim is committed");
    assert!(
        native.windows["w2"].facts.unwrap().visible,
        "the timed-out post has not landed"
    );

    let ws2 = "ws2".to_owned();
    for token in ["w1", "w2"] {
        native.windows.get_mut(token).unwrap().workspace = ws2.clone();
    }
    native.views.insert(rig.out.clone(), rig.ws.clone());
    let mut reply = reply_shell(
        7,
        2,
        &[
            (rig.out.as_str(), rig.ws.as_str()),
            (rig.out.as_str(), ws2.as_str()),
        ],
    );
    reply.windows.push(member_row(&rig.out, &rig.ws, "w1"));
    let mut sibling = member_row(&rig.out, &ws2, "w2");
    sibling.visibility = sibling_visibility;
    if sibling.visibility.is_some() {
        sibling.visibility_authority = Auth::Controlled;
    }
    reply.windows.push(sibling);
    reply.transfers.push(window_transfer(
        operation_id,
        "w1",
        &rig.out,
        &ws2,
        false,
        true,
    ));

    let (_, _, views) = apply(&mut diff, &reply, &fresh, &mut native);
    assert!(
        views.is_empty(),
        "no follow view spends over a marked sibling: {views:?}"
    );
    assert!(
        !diff.effects.is_view_spent(operation_id),
        "the follow view op stays unspent"
    );
    assert_eq!(
        native.views.get(&rig.out).map(String::as_str),
        Some(rig.ws.as_str())
    );
    assert!(native.reveal_calls.is_empty());

    native.land_deferred_hide("w2");
    assert!(
        !native.windows["w2"].facts.unwrap().visible,
        "the landed hide is proven hidden before the switch"
    );
    let (_, _, views) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(views.len(), 1, "the follow view switches once: {views:?}");
    assert_eq!(views[0].operation_id, operation_id);
    assert!(diff.effects.is_view_spent(operation_id));
    assert_eq!(
        native.views.get(&rig.out).map(String::as_str),
        Some(ws2.as_str())
    );
    assert!(
        native.windows["w2"].facts.unwrap().visible,
        "the follow switch really reveals the marked sibling"
    );
    if sibling_visibility.is_none() {
        // A commandless sibling has no per-window show target at all, so
        // the combined follow switch is the only possible reveal authority.
        assert!(
            native.reveal_calls.is_empty(),
            "the combined follow switch is the reveal authority, never the per-window lane"
        );
    }
}

/// Sibling variant of the follow guard with an explicit shown sibling:
/// a marked sibling entering the same scope holds the follow view
/// unspent even when the transferred window itself is clean. Landing
/// the sibling hide lets the switch spend once.
#[test]
fn uncertain_hide_follow_view_holds_for_marked_sibling_until_landed() {
    follow_sibling_holds_for_marked_sibling_until_landed(
        "op-follow-sibling",
        Some(VisibilityTarget {
            shown: true,
            revision: 2,
            fallback: false,
        }),
    );
}

/// Standalone `None`-visibility twin of the combined-route guard: a
/// floating (Untouched) target whose only entering row is commandless
/// (`visibility: None`) has no shown desire, so the view does not yield
/// to the per-window lane and the combined switch owns the reveal. The
/// marked row must hold that switch unspent while its hide reads
/// visible-unconfirmed; landing lets the retained switch run once.
#[test]
fn uncertain_hide_none_visibility_combined_view_holds_before_spending_until_landed() {
    let rig = rig();
    let (mut diff, fresh, mut native) = converted(&rig);
    native.uncertain_hide.insert("w1".to_owned());
    let mut hide_reply = reply_shell(7, 1, &[(rig.out.as_str(), rig.ws.as_str())]);
    let mut hide_row = member_row(&rig.out, &rig.ws, "w1");
    hide_row.visibility = Some(VisibilityTarget {
        shown: false,
        revision: 1,
        fallback: false,
    });
    hide_row.visibility_authority = Auth::Controlled;
    hide_reply.windows.push(hide_row);
    let _ = apply(&mut diff, &hide_reply, &fresh, &mut native);
    assert!(native.windows["w1"].hidden, "the claim is committed");
    assert!(
        native.windows["w1"].facts.unwrap().visible,
        "the timed-out post has not landed"
    );
    assert!(diff.take_visibility_attempts().is_empty());

    let ws_float = "ws-float".to_owned();
    native.windows.get_mut("w1").unwrap().workspace = ws_float.clone();
    native.views.insert(rig.out.clone(), rig.ws.clone());
    let mut reply = reply_shell(
        7,
        2,
        &[
            (rig.out.as_str(), rig.ws.as_str()),
            (rig.out.as_str(), ws_float.as_str()),
        ],
    );
    for status in &mut reply.scopes {
        if status
            .scope
            .covers_workspace(&OutputId(rig.out.clone()), ws_float.as_str())
        {
            status.authority = Auth::Untouched;
        }
    }
    reply.outputs.push(output_row(&rig.out, &ws_float, None));
    // Commandless entering row: `member_row` stays `visibility: None`.
    reply.windows.push(member_row(&rig.out, &ws_float, "w1"));
    reply
        .transfers
        .push(view_transfer("op-view-none-combined", &rig.out, &ws_float));

    let (stats, _, views) = apply(&mut diff, &reply, &fresh, &mut native);
    assert!(
        views.is_empty(),
        "no combined view spends over a marked None row: {views:?}"
    );
    assert!(
        !diff.effects.is_view_spent("op-view-none-combined"),
        "the view op stays unspent"
    );
    assert_eq!(
        native.views.get(&rig.out).map(String::as_str),
        Some(rig.ws.as_str())
    );
    assert!(native.reveal_calls.is_empty());
    assert!(stats.held >= 1, "the combined switch holds, never settles");

    native.land_deferred_hide("w1");
    assert!(!native.windows["w1"].facts.unwrap().visible);
    let (_, _, views) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(views.len(), 1, "the retained switch runs once: {views:?}");
    assert_eq!(views[0].operation_id, "op-view-none-combined");
    assert!(diff.effects.is_view_spent("op-view-none-combined"));
    assert_eq!(
        native.views.get(&rig.out).map(String::as_str),
        Some(ws_float.as_str())
    );
    assert!(
        native.windows["w1"].facts.unwrap().visible,
        "the switch reveals the entering target"
    );
    assert!(native.reveal_calls.is_empty());
}

/// Follow-sibling `None`-visibility twin: the marked sibling entering
/// the follow scope carries no visibility command, yet the native
/// follow switch still reveals it, so it holds the follow view unspent
/// while its hide reads visible-unconfirmed. Landing spends once.
#[test]
fn uncertain_hide_none_visibility_follow_sibling_holds_before_spending_until_landed() {
    follow_sibling_holds_for_marked_sibling_until_landed("op-follow-sibling-none", None);
}

#[test]
fn async_show_holds_until_a_later_pass_proves() {
    let rig = rig();
    let (mut diff, mut fresh, mut native) = converted(&rig);
    let base = fresh.baseline.get_mut("w1").expect("base w1");
    base.hidden = true;
    let live = native.windows.get_mut("w1").expect("live w1");
    live.hidden = true;
    live.facts.as_mut().expect("facts").visible = false;
    native.skip_reveal.insert("w1".to_owned());
    let mut reply = reply_shell(7, 1, &[(rig.out.as_str(), rig.ws.as_str())]);
    let mut row = member_row(&rig.out, &rig.ws, "w1");
    row.visibility = Some(VisibilityTarget {
        shown: true,
        revision: 1,
        fallback: false,
    });
    row.visibility_authority = Auth::Controlled;
    row.state
        .push(state_target(StateProperty::Above, true, None, false));
    native
        .state
        .insert(("w1".to_owned(), StateProperty::Above), false);
    reply.windows.push(row);

    let (stats, _, _) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(native.reveal_calls, vec!["w1".to_owned()]);
    assert_eq!(stats.staged_reveals, 1);
    assert!(
        diff.take_visibility_attempts().is_empty(),
        "an accepted reveal that has not landed emits no row"
    );
    assert!(
        native.state_writes.is_empty(),
        "unproven show must not unlock state writes"
    );

    // The async show lands: the next pass re-reads without a setter.
    native.skip_reveal.clear();
    let live = native.windows.get_mut("w1").expect("live w1");
    live.hidden = false;
    live.facts.as_mut().expect("facts").visible = true;
    let (stats, _, _) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(
        native.reveal_calls.len(),
        1,
        "never re-actuate an accepted reveal"
    );
    let attempts = diff.take_visibility_attempts();
    assert_eq!(attempts.len(), 1, "{attempts:?}");
    let attempt = &attempts[0];
    assert!(attempt.target);
    assert!(matches!(
        attempt.disposition,
        VisibilityDisposition::Called {
            setter: FrameSetter::Accepted,
            ..
        }
    ));
    let post = attempt.post.expect("proven post");
    assert_eq!(post.visibility.visible, Some(true));
    assert_eq!(post.visibility.suppression_owned, Some(false));
    assert_eq!(post.minimized, Some(false));
    assert_eq!(post.host_hidden, Some(false));
    assert_eq!(stats.staged_reveals, 0, "settling is not another reveal");
    assert_eq!(
        native.state_writes,
        [("w1".to_owned(), StateProperty::Above, true)]
    );
}

/// Focus setter that accepts asynchronously: the primitive reports success
/// but the live foreground only lands on a later observation.
struct AsyncFocus {
    inner: FakeNative,
}

impl NativeOps for AsyncFocus {
    fn read_window(&mut self, token: &str) -> Option<FreshWindow> {
        self.inner.read_window(token)
    }
    fn read_frame(&mut self, token: &str) -> Option<Rect> {
        self.inner.read_frame(token)
    }
    fn read_output_affinity(&mut self, token: &str) -> Option<String> {
        self.inner.read_output_affinity(token)
    }
    fn read_homing(&mut self, token: &str) -> Option<(String, String)> {
        self.inner.read_homing(token)
    }
    fn read_view(&mut self, output: &str) -> Option<String> {
        self.inner.read_view(output)
    }
    fn is_foreground(&mut self, token: &str) -> bool {
        self.inner.is_foreground(token)
    }
    fn gesture_barrier(&mut self) -> bool {
        self.inner.gesture_barrier()
    }
    fn read_dpi(&mut self, token: &str) -> Option<u32> {
        self.inner.read_dpi(token)
    }
    fn write_frame(&mut self, token: &str, rect: Rect) -> Result<bool, ()> {
        self.inner.write_frame(token, rect)
    }
    fn move_membership(
        &mut self,
        token: &str,
        out: &str,
        ws: &str,
        frame: Option<Rect>,
    ) -> Result<bool, ()> {
        self.inner.move_membership(token, out, ws, frame)
    }
    fn switch_view(&mut self, output: &str, logical: &str) -> Result<bool, ()> {
        self.inner.switch_view(output, logical)
    }
    fn switch_view_nonactivating(&mut self, output: &str, logical: &str) -> Result<bool, ()> {
        self.inner.switch_view_nonactivating(output, logical)
    }
    fn reveal_windows_batch(&mut self, tokens: &[&str]) -> Vec<Result<bool, BatchVisibilityError>> {
        self.inner.reveal_windows_batch(tokens)
    }
    fn hide_windows_batch(
        &mut self,
        items: &[HideBatchItem],
    ) -> Vec<Result<bool, BatchVisibilityError>> {
        self.inner.hide_windows_batch(items)
    }
    fn foreground_managed(&mut self) -> Option<String> {
        self.inner.foreground_managed()
    }
    fn foreground_state(&mut self) -> ForegroundState {
        self.inner.foreground_state()
    }
    fn poll_external_invalidation(&mut self) -> bool {
        self.inner.poll_external_invalidation()
    }
    fn focus_window(&mut self, _token: &str) -> Result<bool, ()> {
        Ok(true)
    }
    fn read_cursor(&mut self) -> Option<(i32, i32)> {
        self.inner.read_cursor()
    }
    fn move_cursor(&mut self, x: i32, y: i32) -> Result<bool, ()> {
        self.inner.move_cursor(x, y)
    }
}

#[test]
fn async_focus_does_not_latch_focus_unproven_and_hides_later() {
    let (_rig, fresh, native, staged) = staged_shapes();
    let mut diff = diff_at(7);
    let mut probe = AsyncFocus { inner: native };
    let stats = apply_stats(&mut diff, &staged.reply, &fresh, &mut probe);
    assert_eq!(stats.staged_reveals, 1);
    assert_eq!(probe.inner.reveal_calls, vec!["w2".to_owned()]);
    assert!(
        probe.inner.hide_calls.is_empty(),
        "async focus must not authorize the departure hide"
    );
    let attempts = diff.take_visibility_attempts();
    assert!(
        attempts.iter().all(|attempt| attempt.window.0 != "w1"),
        "no hold-latch row for the departure: {attempts:?}"
    );
    assert!(
        !attempts.iter().any(|attempt| matches!(
            attempt.disposition,
            VisibilityDisposition::NotCalled {
                reason: VisibilityReason::FocusUnproven
            }
        )),
        "never a FocusUnproven latch for an async focus: {attempts:?}"
    );
    let feedback = diff.take_focus_feedback();
    assert_eq!(feedback.len(), 1, "{feedback:?}");
    assert!(matches!(
        feedback[0].disposition,
        FocusDisposition::Called {
            setter: FrameSetter::Accepted,
            ..
        }
    ));
    assert!(!feedback[0].foreground_proven, "accepted is never proof");
    assert_eq!(probe.inner.foreground.as_deref(), Some("w1"));

    // The async focus lands: a later pass hides under the proven foreground
    // without re-actuating the focus.
    probe.inner.foreground = Some("w2".to_owned());
    let stats = apply_stats(&mut diff, &staged.reply, &fresh, &mut probe);
    assert_eq!(probe.inner.hide_calls, vec!["w1".to_owned()]);
    assert!(stats.staged_hides >= 1);
    let attempts = diff.take_visibility_attempts();
    let hide = attempts
        .iter()
        .find(|attempt| attempt.window.0 == "w1")
        .expect("departure hide row");
    assert!(!hide.target);
    assert!(matches!(
        hide.disposition,
        VisibilityDisposition::Called {
            setter: FrameSetter::Accepted,
            ..
        }
    ));
}

#[test]
fn hide_with_unfrozen_focus_request_skips_the_focus_barrier() {
    let rig = rig();
    let (mut diff, fresh, native) = converted(&rig);
    let mut probe = AsyncFocus { inner: native };
    let mut reply = reply_shell(7, 1, &[(rig.out.as_str(), rig.ws.as_str())]);
    let mut row = member_row(&rig.out, &rig.ws, "w2");
    row.visibility = Some(VisibilityTarget {
        shown: false,
        revision: 1,
        fallback: false,
    });
    row.visibility_authority = Auth::Controlled;
    reply.windows.push(row);
    let mut request = focus_request("fx-none", "w1");
    request.after_shown = None;
    reply.focus_request = Some(request);
    let stats = apply_stats(&mut diff, &reply, &fresh, &mut probe);
    assert_eq!(probe.inner.hide_calls, vec!["w2".to_owned()]);
    assert!(stats.staged_hides >= 1);
    let attempts = diff.take_visibility_attempts();
    let hide = attempts
        .iter()
        .find(|attempt| attempt.window.0 == "w2")
        .expect("hide row");
    assert!(matches!(
        hide.disposition,
        VisibilityDisposition::Called {
            setter: FrameSetter::Accepted,
            ..
        }
    ));
}

#[test]
fn focus_already_foreground_reports_no_setter_call() {
    let rig = rig();
    let (mut diff, fresh, mut native) = converted(&rig);
    native.windows.get_mut("w1").expect("live w1").workspace = rig.ws.clone();
    native.views.insert(rig.out.clone(), rig.ws.clone());
    native.foreground = Some("w1".to_owned());
    let mut reply = reply_shell(7, 1, &[(rig.out.as_str(), rig.ws.as_str())]);
    reply.focus_request = Some(focus_request("fx-already", "w1"));
    let (stats, _, _) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(stats.effects, 0, "no setter dispatch");
    assert!(
        native.focus_calls.is_empty(),
        "already-foreground calls nothing"
    );
    assert_eq!(
        stats.focus_dispatch.len(),
        1,
        "one truthful no-call diagnostic row"
    );
    assert!(!stats.focus_dispatch[0].dispatched);
    assert_eq!(stats.focus_dispatch[0].hold, Some("already-foreground"));
    let feedback = diff.take_focus_feedback();
    assert_eq!(feedback.len(), 1, "{feedback:?}");
    assert!(matches!(
        feedback[0].disposition,
        FocusDisposition::NotCalled {
            reason: FocusNoCallReason::NoReason
        }
    ));
    assert!(feedback[0].foreground_proven);
    assert_eq!(feedback[0].pre.as_ref().map(|id| id.0.as_str()), Some("w1"));
    assert_eq!(
        feedback[0].post.as_ref().map(|id| id.0.as_str()),
        Some("w1")
    );
}

// --- R14 state-target lane: durable redelivery, pruning, phase-0 reveal ---

/// State-only desire row: both frame and membership authority are
/// untouched so a test isolates the state lane (scope rows still carry
/// Controlled workspace authority through `reply_shell`).
fn state_row(out: &str, ws: &str, token: &str, state: Vec<StateTarget>) -> WindowDesire {
    let mut row = member_row(out, ws, token);
    row.membership_authority = Auth::Untouched;
    row.state = state;
    row
}

fn state_target(
    property: StateProperty,
    value: bool,
    command_seq: Option<u64>,
    automatic_clear: bool,
) -> StateTarget {
    StateTarget {
        property,
        value,
        authority: Auth::Controlled,
        command_seq,
        automatic_clear,
    }
}

/// Reply shell carrying only intent-desire rows (no windows): the marker
/// reconcile lane runs before any dependent write.
fn intent_reply(obs: u64, rev: u64, rows: &[(&str, Option<IntentData>)]) -> WorldReplyV4 {
    let mut reply = reply_shell(obs, rev, &[]);
    reply.intent_desired = rows
        .iter()
        .map(|(token, data)| IntentDesire {
            win: WindowId((*token).to_owned()),
            data: data.clone(),
        })
        .collect();
    reply
}

#[test]
fn state_target_absent_then_reissued_higher_revision_writes_fresh() {
    let rig = rig();
    let (mut diff, fresh, mut native) = converted(&rig);
    native
        .state
        .insert(("w1".to_owned(), StateProperty::Above), false);
    let mut reply = reply_shell(7, 1, &[(rig.out.as_str(), rig.ws.as_str())]);
    reply.windows.push(state_row(
        &rig.out,
        &rig.ws,
        "w1",
        vec![state_target(StateProperty::Above, true, None, false)],
    ));
    let _ = apply(&mut diff, &reply, &fresh, &mut native);
    let first = diff.take_state_attempts();
    assert_eq!(first.len(), 1, "{first:?}");
    assert_eq!(first[0].revision, 1);
    assert_eq!(
        native.state_writes,
        vec![("w1".to_owned(), StateProperty::Above, true)]
    );

    // The next reply still lists the lifetime but publishes no state target
    // for the property: the durable record is pruned, no native call runs.
    let mut silent = reply_shell(7, 2, &[(rig.out.as_str(), rig.ws.as_str())]);
    silent
        .windows
        .push(state_row(&rig.out, &rig.ws, "w1", Vec::new()));
    let _ = apply(&mut diff, &silent, &fresh, &mut native);
    assert!(diff.take_state_attempts().is_empty());
    assert_eq!(native.state_writes.len(), 1, "pruning calls no setter");

    // Re-issued at a higher revision while the native value is back at
    // false: a fresh write and a fresh attempt at the new revision, never a
    // redelivery of the inert rev-1 record.
    native
        .state
        .insert(("w1".to_owned(), StateProperty::Above), false);
    let mut reissued = reply_shell(7, 3, &[(rig.out.as_str(), rig.ws.as_str())]);
    reissued.windows.push(state_row(
        &rig.out,
        &rig.ws,
        "w1",
        vec![state_target(StateProperty::Above, true, None, false)],
    ));
    let _ = apply(&mut diff, &reissued, &fresh, &mut native);
    let fresh_out = diff.take_state_attempts();
    assert_eq!(fresh_out.len(), 1, "{fresh_out:?}");
    assert_eq!(fresh_out[0].revision, 3);
    assert_eq!(fresh_out[0].pre, Some(false));
    assert_eq!(fresh_out[0].post, Some(true));
    assert_eq!(
        native.state_writes,
        vec![
            ("w1".to_owned(), StateProperty::Above, true),
            ("w1".to_owned(), StateProperty::Above, true),
        ]
    );
}

#[test]
fn state_write_record_for_departed_lifetime_is_pruned() {
    let rig = rig();
    let (mut diff, fresh, mut native) = converted(&rig);
    native
        .state
        .insert(("w1".to_owned(), StateProperty::Above), false);
    let mut reply = reply_shell(7, 1, &[(rig.out.as_str(), rig.ws.as_str())]);
    reply.windows.push(state_row(
        &rig.out,
        &rig.ws,
        "w1",
        vec![state_target(StateProperty::Above, true, None, false)],
    ));
    let _ = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(native.state_writes.len(), 1);

    // w1 departs: absent from the fresh baseline and from the reply rows.
    let mut gone_fresh = fresh.clone();
    gone_fresh.baseline.remove("w1");
    gone_fresh.stored_tags.remove("w1");
    let gone = reply_shell(7, 2, &[(rig.out.as_str(), rig.ws.as_str())]);
    let _ = apply(&mut diff, &gone, &gone_fresh, &mut native);
    assert_eq!(native.state_writes.len(), 1, "departure calls no setter");

    // w1 returns and the same target is requested while native reads false:
    // the departed record cannot redeliver, so a fresh write runs.
    native
        .state
        .insert(("w1".to_owned(), StateProperty::Above), false);
    let mut back = reply_shell(7, 3, &[(rig.out.as_str(), rig.ws.as_str())]);
    back.windows.push(state_row(
        &rig.out,
        &rig.ws,
        "w1",
        vec![state_target(StateProperty::Above, true, None, false)],
    ));
    let _ = apply(&mut diff, &back, &fresh, &mut native);
    let attempts = diff.take_state_attempts();
    assert_eq!(attempts.len(), 1, "{attempts:?}");
    assert_eq!(attempts[0].revision, 3);
    assert_eq!(native.state_writes.len(), 2);
}

#[test]
fn observation_only_reply_redelivers_original_state_attempt() {
    let rig = rig();
    let (mut diff, fresh, mut native) = converted(&rig);
    native
        .state
        .insert(("w1".to_owned(), StateProperty::Above), false);
    let mut reply = reply_shell(7, 1, &[(rig.out.as_str(), rig.ws.as_str())]);
    reply.windows.push(state_row(
        &rig.out,
        &rig.ws,
        "w1",
        vec![state_target(StateProperty::Above, true, None, false)],
    ));
    let _ = apply(&mut diff, &reply, &fresh, &mut native);
    let first = diff.take_state_attempts();
    assert_eq!(first.len(), 1, "{first:?}");
    assert_eq!(native.state_writes.len(), 1);

    // Lost acknowledgement: the live value is forced back to false while the
    // same reply is redelivered. The durable record must redeliver the
    // ORIGINAL attempt (revision and evidence included) with zero native
    // calls, never a second write.
    native
        .state
        .insert(("w1".to_owned(), StateProperty::Above), false);
    let mut redeliver = reply_shell(7, 1, &[(rig.out.as_str(), rig.ws.as_str())]);
    redeliver.windows.push(state_row(
        &rig.out,
        &rig.ws,
        "w1",
        vec![state_target(StateProperty::Above, true, None, false)],
    ));
    let _ = apply(&mut diff, &redeliver, &fresh, &mut native);
    let second = diff.take_state_attempts();
    assert_eq!(second.len(), 1, "{second:?}");
    assert_eq!(
        second[0], first[0],
        "original evidence is preserved exactly"
    );
    assert_eq!(
        native.state_writes.len(),
        1,
        "redelivery never touches native"
    );
    assert_eq!(
        native.state.get(&("w1".to_owned(), StateProperty::Above)),
        Some(&false),
        "the scripted live preimage was never overwritten"
    );
}

#[test]
fn automatic_clear_latch_pruned_when_target_disappears_reactuates() {
    let rig = rig();
    let (mut diff, fresh, mut native) = converted(&rig);
    native
        .state
        .insert(("w1".to_owned(), StateProperty::Maximized), true);
    let mut reply = reply_shell(7, 1, &[(rig.out.as_str(), rig.ws.as_str())]);
    reply.windows.push(state_row(
        &rig.out,
        &rig.ws,
        "w1",
        vec![state_target(StateProperty::Maximized, false, Some(7), true)],
    ));
    let _ = apply(&mut diff, &reply, &fresh, &mut native);
    let first = diff.take_state_attempts();
    assert_eq!(first.len(), 1, "{first:?}");
    assert_eq!(native.state_writes.len(), 1);

    // The reply stops publishing the automatic clear for this listed
    // lifetime: the one-shot latch retires with the record.
    let mut silent = reply_shell(7, 2, &[(rig.out.as_str(), rig.ws.as_str())]);
    silent
        .windows
        .push(state_row(&rig.out, &rig.ws, "w1", Vec::new()));
    let _ = apply(&mut diff, &silent, &fresh, &mut native);
    assert!(diff.take_state_attempts().is_empty());
    assert_eq!(native.state_writes.len(), 1);

    // A new automatic clear at a higher revision requests native
    // re-actuation instead of being suppressed by the stale latch.
    native
        .state
        .insert(("w1".to_owned(), StateProperty::Maximized), true);
    let mut reissued = reply_shell(7, 3, &[(rig.out.as_str(), rig.ws.as_str())]);
    reissued.windows.push(state_row(
        &rig.out,
        &rig.ws,
        "w1",
        vec![state_target(StateProperty::Maximized, false, Some(7), true)],
    ));
    let _ = apply(&mut diff, &reissued, &fresh, &mut native);
    let fresh_out = diff.take_state_attempts();
    assert_eq!(fresh_out.len(), 1, "{fresh_out:?}");
    assert_eq!(fresh_out[0].revision, 3);
    assert_eq!(fresh_out[0].disposition, FrameSetter::Accepted);
    assert_eq!(native.state_writes.len(), 2);
    assert_eq!(
        native
            .state
            .get(&("w1".to_owned(), StateProperty::Maximized)),
        Some(&false)
    );
}

#[test]
fn revealed_this_pass_takes_controlled_state_target() {
    let rig = rig();
    let (mut diff, mut fresh, mut native) = converted(&rig);
    fresh.baseline.get_mut("w1").expect("base w1").hidden = true;
    let live = native.windows.get_mut("w1").expect("live w1");
    live.hidden = true;
    live.facts.as_mut().expect("facts").visible = false;
    native
        .state
        .insert(("w1".to_owned(), StateProperty::Above), false);
    let mut reply = reply_shell(7, 1, &[(rig.out.as_str(), rig.ws.as_str())]);
    let mut row = state_row(
        &rig.out,
        &rig.ws,
        "w1",
        vec![state_target(StateProperty::Above, true, None, false)],
    );
    row.visibility = Some(VisibilityTarget {
        shown: true,
        revision: 1,
        fallback: false,
    });
    row.visibility_authority = Auth::Controlled;
    reply.windows.push(row);

    let (stats, _, _) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(native.reveal_calls, vec!["w1".to_owned()]);
    assert_eq!(stats.staged_reveals, 1, "{stats:?}");
    let attempts = diff.take_state_attempts();
    assert_eq!(
        attempts.len(),
        1,
        "the revealed window takes its state target: {stats:?} {attempts:?}"
    );
    assert_eq!(attempts[0].window.0, "w1");
    assert_eq!(attempts[0].property, StateProperty::Above);
    assert_eq!(attempts[0].revision, 1);
    assert_eq!(attempts[0].pre, Some(false));
    assert_eq!(attempts[0].post, Some(true));
    assert_eq!(
        native.state_writes,
        vec![("w1".to_owned(), StateProperty::Above, true)]
    );
}

// --- R14 intent reconcile: cache, atomic mirror, freshness ---

#[test]
fn intent_capture_and_baseline_preserve_independent_sticky_and_float() {
    let mut rig = rig();
    let sticky = IntentData::new(Some(false), Some(true));
    let floating = IntentData::new(Some(true), None);
    rig.state.intent_snapshot.insert(
        win_key(1001, 2001, "proc-1"),
        IntentStorage::from_data(Some(sticky.clone())),
    );
    rig.state.intent_snapshot.insert(
        win_key(1002, 2002, "proc-2"),
        IntentStorage::from_data(Some(floating.clone())),
    );
    let inputs = rig.state.inputs();
    let captured = capture_world(&inputs, Some(&rig.observed), &[], &rig.areas, 1001);
    let fresh = FreshHost::from_sources(&inputs, &rig.observed, &[], &captured);
    assert!(fresh.baseline["w1"].sticky && fresh.baseline["w1"].floating);
    assert!(!fresh.baseline["w2"].sticky && fresh.baseline["w2"].floating);
    for (token, wanted) in [("w1", sticky), ("w2", floating)] {
        let record = captured
            .intent_records
            .iter()
            .find(|row| row.win.0 == token)
            .unwrap();
        assert_eq!(
            tiler_core::intent_data::decode_intent_data(&record.data),
            Ok(wanted)
        );
    }
}

#[test]
fn intent_reconcile_absent_baseline_absorbs_cached_snapshot() {
    let rig = rig();
    let (mut diff, fresh, mut native) = converted(&rig);
    let data = IntentData::new(Some(true), None);
    let reply = intent_reply(7, 1, &[("w1", Some(data.clone()))]);
    let (stats, _, _) = apply(&mut diff, &reply, &fresh, &mut native);
    assert!(native.intent_writes.len() == 1, "{stats:?}");
    assert!(!stats.stopped_mid_apply, "{stats:?}");

    // The window leaves the fresh baseline; the same desired storage is
    // already proven persisted, so nothing is owed and nothing holds.
    let mut gone = fresh.clone();
    gone.baseline.remove("w1");
    let reply = intent_reply(7, 2, &[("w1", Some(data))]);
    let (stats, _, _) = apply(&mut diff, &reply, &gone, &mut native);
    assert!(!stats.stopped_mid_apply, "{stats:?}");
    assert_eq!(stats.held, 0, "{stats:?}");
    assert_eq!(
        native.intent_writes.len(),
        1,
        "the cached snapshot writes nothing"
    );
}

#[test]
fn intent_reconcile_caches_equal_read_and_prunes_departed_lifetime() {
    let rig = rig();
    let (mut diff, fresh, mut native) = converted(&rig);
    let data = Some(IntentData::new(Some(false), Some(true)));
    native
        .intent_storage
        .insert("w1".to_owned(), IntentStorage::from_data(data.clone()));
    let mut gap = fresh.clone();
    gap.baseline.remove("w1");

    let (stats, _, _) = apply(
        &mut diff,
        &intent_reply(7, 1, &[("w1", data.clone())]),
        &fresh,
        &mut native,
    );
    assert!(!stats.stopped_mid_apply, "{stats:?}");
    let (stats, _, _) = apply(
        &mut diff,
        &intent_reply(7, 2, &[("w1", data.clone())]),
        &gap,
        &mut native,
    );
    assert!(
        !stats.stopped_mid_apply,
        "a verified-equal read survives a gap: {stats:?}"
    );

    let _ = apply(&mut diff, &intent_reply(7, 3, &[]), &gap, &mut native);
    let (stats, _, _) = apply(
        &mut diff,
        &intent_reply(7, 4, &[("w1", data)]),
        &gap,
        &mut native,
    );
    assert!(
        stats.stopped_mid_apply,
        "a departed lifetime cannot reuse its cache: {stats:?}"
    );
    assert!(native.intent_writes.is_empty());
}

#[test]
fn intent_reconcile_absent_baseline_stale_cache_holds_reply() {
    let rig = rig();
    let (mut diff, fresh, mut native) = converted(&rig);
    let data = IntentData::new(Some(true), None);
    let reply = intent_reply(7, 1, &[("w1", Some(data.clone()))]);
    let _ = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(native.intent_writes.len(), 1);

    // The window is gone from the baseline while the desired storage differs
    // from the persisted snapshot: the whole reply holds.
    let mut gone = fresh.clone();
    gone.baseline.remove("w1");
    let changed = IntentData::new(Some(false), None);
    let reply = intent_reply(7, 2, &[("w1", Some(changed))]);
    let (stats, _, _) = apply(&mut diff, &reply, &gone, &mut native);
    assert!(stats.stopped_mid_apply, "{stats:?}");
    assert_eq!(stats.held, 1, "{stats:?}");
    assert_eq!(native.intent_writes.len(), 1);
}

#[test]
fn intent_reconcile_mid_list_failure_leaves_no_partial_publish() {
    let rig = rig();
    let (mut diff, fresh, mut native) = converted(&rig);
    native.fail_intent.insert("w2".to_owned());
    let reply = intent_reply(
        7,
        1,
        &[
            ("w1", Some(IntentData::new(Some(true), None))),
            ("w2", Some(IntentData::new(None, Some(true)))),
        ],
    );
    let (stats, _, _) = apply(&mut diff, &reply, &fresh, &mut native);
    assert!(stats.stopped_mid_apply, "{stats:?}");
    assert_eq!(stats.held, 1, "{stats:?}");
    assert_eq!(
        native.intent_writes.len(),
        1,
        "the first row really did publish before the failure"
    );
    assert_eq!(native.intent_writes[0].0, "w1");
    assert_eq!(
        native.intent_storage.get("w1"),
        Some(&IntentStorage {
            sticky_prior: None,
            float: Some(true),
        })
    );
}

#[test]
fn intent_reconcile_success_publishes_every_row() {
    let rig = rig();
    let (mut diff, fresh, mut native) = converted(&rig);
    let float = Some(IntentData::new(Some(true), None));
    let sticky = Some(IntentData::new(None, Some(true)));
    let reply = intent_reply(7, 1, &[("w1", float.clone()), ("w2", sticky.clone())]);
    let (stats, _, _) = apply(&mut diff, &reply, &fresh, &mut native);
    assert!(!stats.stopped_mid_apply, "{stats:?}");
    assert_eq!(stats.held, 0, "{stats:?}");
    assert_eq!(native.intent_writes.len(), 2);
    assert_eq!(
        native.intent_storage.get("w1"),
        Some(&IntentStorage::from_data(float))
    );
    assert_eq!(
        native.intent_storage.get("w2"),
        Some(&IntentStorage::from_data(sticky))
    );
}

#[test]
fn intent_reconcile_external_invalidation_holds_without_write() {
    let rig = rig();
    let (mut diff, fresh, mut native) = converted(&rig);
    native.pending_invalidation = true;
    let reply = intent_reply(7, 1, &[("w1", Some(IntentData::new(Some(true), None)))]);
    let (stats, _, _) = apply(&mut diff, &reply, &fresh, &mut native);
    assert!(stats.stopped_mid_apply, "{stats:?}");
    assert_eq!(stats.held, 1, "{stats:?}");
    assert!(
        native.intent_writes.is_empty(),
        "racing input before the write holds it"
    );
}
