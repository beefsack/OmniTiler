//! Staged workspace switches and sticky focus returns.

use super::*;

// --- staged workspace switch prototype (explicit-selection arrival-ready) ---

fn staged_apply(
    diff: &mut HostDiff,
    reply: &WorldReplyV4,
    fresh: &FreshHost,
    native: &mut FakeNative,
) -> (
    ApplyStats,
    Vec<tiler_core::world_report::MemberAttempt>,
    Vec<LogicalViewWrite>,
) {
    apply(diff, reply, fresh, native)
}

/// Full staged order: reveal arrivals -> arrival-ready focus while the
/// departure is still visible -> proven foreground -> hide departures.
#[test]
fn staged_switch_reveals_focuses_then_hides() {
    let (rig, fresh, mut native, staged) = staged_shapes();
    let mut diff = diff_at(7);
    let (stats, _, views) = staged_apply(&mut diff, &staged.reply, &fresh, &mut native);
    assert_eq!(native.reveal_calls, vec!["w2"], "arrivals reveal first");
    assert_eq!(stats.focus_dispatch.len(), 1);
    let row = &stats.focus_dispatch[0];
    assert!(row.dispatched, "arrival-ready focus dispatches");
    assert!(row.foreground, "foreground proves before departures hide");
    assert_eq!(
        native.hide_calls,
        vec!["w1"],
        "departures hide only after proven foreground"
    );
    assert!(
        native.windows.get("w1").expect("w1").hidden,
        "departure hidden at the end"
    );
    assert!(
        !native.windows.get("w2").expect("w2").hidden,
        "arrival visible at the end"
    );
    assert!(
        views.is_empty(),
        "the reveal/hide lane writes no view transfer attempt"
    );
    assert_eq!(
        native.views.get(&staged.out),
        Some(&rig.ws),
        "view untouched"
    );
    assert_eq!(stats.staged_reveals, 1);
    assert_eq!(stats.staged_focus, 1);
    assert_eq!(stats.staged_hides, 1);
    // The focused request's bracket carries the observed live affinity and
    // frame, never a copy of the frozen desired home.
    let feedback = diff.take_focus_feedback();
    assert_eq!(feedback.len(), 1);
    let bracket = feedback[0]
        .arrival
        .first()
        .expect("arrival bracket for the shown member");
    assert_eq!(bracket.window.0, "w2");
    assert_eq!(bracket.frame, Some(rect(0, 0, 800, 600)));
    match &bracket.location {
        tiler_core::world_report::ArrivalLocation::Output { out } => assert_eq!(
            out.as_ref().map(|out| out.0.as_str()),
            Some(staged.out.as_str()),
            "bracket carries the observed live affinity"
        ),
        other => panic!("expected the output arm: {other:?}"),
    }
    // Settled: a second pass issues no new native work.
    let (restats, _, _) = staged_apply(&mut diff, &staged.reply, &fresh, &mut native);
    assert_eq!(native.reveal_calls.len(), 1, "no reveal replay");
    assert_eq!(native.hide_calls.len(), 1, "no hide replay");
    assert_eq!(restats.staged_reveals, 0);
    assert_eq!(restats.staged_hides, 0);
}

#[test]
fn staged_switch_hides_when_arrival_is_already_foreground() {
    let (_rig, fresh, mut native, staged) = staged_shapes();
    let arrival = native.windows.get_mut("w2").expect("arrival");
    arrival.hidden = false;
    arrival.facts.as_mut().expect("arrival facts").visible = true;
    native.foreground = Some("w2".to_owned());
    let mut diff = diff_at(7);

    let (stats, _, _) = staged_apply(&mut diff, &staged.reply, &fresh, &mut native);
    let feedback = diff.take_focus_feedback();
    assert_eq!(feedback.len(), 1, "{stats:?}");
    assert_eq!(
        feedback[0].disposition,
        FocusDisposition::NotCalled {
            reason: FocusNoCallReason::NoReason
        }
    );
    assert!(feedback[0].foreground_proven);
    assert_eq!(native.hide_calls, ["w1"]);
    assert!(native.hide_release_foreground.is_empty());
    let attempts = diff.take_visibility_attempts();
    let hide = attempts
        .iter()
        .find(|attempt| attempt.window.0 == "w1")
        .unwrap();
    assert_eq!(hide.path, tiler_core::world_report::LastWritePath::Staged);
    assert_eq!(hide.post.unwrap().visibility.visible, Some(false));
}

#[test]
fn staged_ungated_departure_can_release_its_foreground() {
    let (_rig, fresh, mut native, mut staged) = staged_shapes();
    // The first combined apply lost its continuation to a visibility edge.
    // This publication carries the still-controlled departing hide but no
    // transfer or focus grant (an empty destination).
    staged.reply.focus_request = None;
    staged.reply.transfers.clear();
    staged.reply.windows.truncate(1);
    let mut diff = diff_at(7);
    let (stats, _, _) = staged_apply(&mut diff, &staged.reply, &fresh, &mut native);
    assert_eq!(stats.staged_hides, 1);
    assert_eq!(native.hide_release_foreground, ["w1"]);
    let attempts = diff.take_visibility_attempts();
    assert_eq!(
        attempts[0].path,
        tiler_core::world_report::LastWritePath::Staged
    );
    assert_eq!(attempts[0].post.unwrap().visibility.visible, Some(false));
}

#[test]
fn staged_foreground_departure_resolves_both_scope_shapes() {
    for collapsed in [false, true] {
        let (rig, fresh, mut native, mut staged) = staged_shapes();
        if collapsed {
            staged.reply.scopes = vec![ScopeStatus {
                scope: AuthorityScope::Output(OutputId(rig.out.clone())),
                authority: Auth::Controlled,
            }];
        } else {
            staged.reply.scopes[0].authority = Auth::Untouched;
        }
        let arrival = native.windows.get_mut("w2").expect("arrival");
        arrival.hidden = false;
        arrival.facts.as_mut().expect("arrival facts").visible = true;
        native.foreground = Some("w2".to_owned());

        let mut diff = diff_at(7);
        let (stats, _, views) = staged_apply(&mut diff, &staged.reply, &fresh, &mut native);
        assert!(
            views.is_empty(),
            "{collapsed}: combined view write: {views:?}"
        );
        assert_eq!(stats.staged_hides, 1, "{collapsed}: {stats:?}");
        let feedback = diff.take_focus_feedback();
        assert_eq!(feedback.len(), 1);
        assert_eq!(
            feedback[0].disposition,
            FocusDisposition::NotCalled {
                reason: FocusNoCallReason::NoReason
            },
        );
        assert!(feedback[0].foreground_proven);
        assert_eq!(native.hide_calls, ["w1"]);
    }
}

#[test]
fn floating_visibility_yields_under_both_scope_shapes() {
    for collapsed in [false, true] {
        let (rig, fresh, mut native, mut staged) = staged_shapes();
        if collapsed {
            staged.reply.scopes = vec![ScopeStatus {
                scope: AuthorityScope::Output(OutputId(rig.out.clone())),
                authority: Auth::Untouched,
            }];
        } else {
            staged.reply.scopes[1].authority = Auth::Untouched;
        }
        staged.reply.focus_request = None;
        let arrival = &mut staged.reply.windows[1];
        arrival.floating = true;
        arrival.frame_authority = Auth::Untouched;
        arrival.allocation = None;
        arrival.effective_frame = None;
        staged
            .reply
            .outputs
            .push(output_row(&rig.out, &staged.ws2, None));

        let (stats, _, views) = staged_apply(&mut diff_at(7), &staged.reply, &fresh, &mut native);
        assert!(
            views.is_empty(),
            "{collapsed}: combined view write: {views:?}"
        );
        assert_eq!(stats.staged_reveals, 1, "{collapsed}: {stats:?}");
        assert_eq!(native.reveal_calls, ["w2"]);
    }
}

/// Without the frozen after-shown scope the combined single-shot path
/// runs: the view still switches only under its own full proof, and the
/// visibility lane performs no staged reveal/hide.
#[test]
fn staged_switch_without_frozen_arrival_keeps_legacy_path() {
    let (_rig, fresh, mut native, staged) = staged_shapes();
    let mut reply = staged.reply.clone();
    reply.focus_request.as_mut().expect("focus").after_shown = None;
    // The combined single-shot switch reveals synchronously in production;
    // the offline stand-in scripts that live visibility directly. Live
    // facts are authoritative, so the landing clears the committed hide
    // claim and the observed invisibility together.
    let landed = native.windows.get_mut("w2").expect("live w2");
    landed.hidden = false;
    landed.facts.as_mut().expect("live facts").visible = true;
    let mut diff = diff_at(7);
    let (stats, _, _) = staged_apply(&mut diff, &reply, &fresh, &mut native);
    assert!(native.reveal_calls.is_empty(), "no staged reveal");
    assert!(native.hide_calls.is_empty(), "no staged hide");
    assert_eq!(stats.staged_reveals, 0);
    assert_eq!(stats.staged_hides, 0);
    assert_eq!(native.views.get(&staged.out), Some(&staged.ws2));
    assert_eq!(stats.focus_dispatch.len(), 1);
    assert!(stats.focus_dispatch[0].dispatched);
}

/// A stuck arrival never declares ready: focus holds unspent with no
/// hide, and the healed pass converges without re-dispatching reveal.
#[test]
fn staged_switch_partial_arrival_holds_focus_without_hide() {
    let (_rig, fresh, mut native, staged) = staged_shapes();
    native.skip_reveal.insert("w2".to_owned());
    let mut diff = diff_at(7);
    let (stats, _, views) = staged_apply(&mut diff, &staged.reply, &fresh, &mut native);
    assert_eq!(native.reveal_calls.len(), 1);
    assert_eq!(stats.focus_dispatch.len(), 1);
    let row = &stats.focus_dispatch[0];
    assert!(!row.dispatched);
    assert_eq!(row.hold, Some("arrival-pending"));
    assert!(
        native.hide_calls.is_empty(),
        "no departure hide without arrival proof"
    );
    assert!(views.is_empty());
    assert!(
        !native.windows.get("w1").expect("w1").hidden,
        "departure stays visible while arrival is pending"
    );
    // Healed: no reveal replay, focus dispatches, departures hide.
    native.skip_reveal.clear();
    // The spent reveal's show lands through the host: the next pass
    // re-proves arrival-ready from live reads without re-actuating. Live
    // visibility facts are the truth, so the landing clears the committed
    // hide claim and the observed invisibility together.
    let healed = native.windows.get_mut("w2").expect("live w2");
    healed.hidden = false;
    healed.facts.as_mut().expect("live facts").visible = true;
    let (restats, _, _) = staged_apply(&mut diff, &staged.reply, &fresh, &mut native);
    assert_eq!(
        native.reveal_calls.len(),
        1,
        "possibly-executed reveal never repeats"
    );
    assert_eq!(restats.focus_dispatch.len(), 1);
    assert!(restats.focus_dispatch[0].dispatched);
    assert!(restats.focus_dispatch[0].foreground);
    assert_eq!(native.hide_calls, vec!["w1"]);
    assert!(native.windows.get("w1").expect("w1").hidden);
}

/// Arrival readiness uses the observed live output affinity: an unreadable
/// or mismatched affinity never proves, and an unreadable read yields no
/// bracket at all (no fabricated null-output evidence).
#[test]
fn staged_arrival_requires_observed_affinity() {
    let (_rig, fresh, mut native, staged) = staged_shapes();
    native.areas.clear();
    let mut diff = diff_at(7);
    let (stats, _, _) = staged_apply(&mut diff, &staged.reply, &fresh, &mut native);
    assert_eq!(native.reveal_calls, vec!["w2"]);
    assert!(!stats.focus_dispatch[0].dispatched);
    assert_eq!(stats.focus_dispatch[0].hold, Some("arrival-pending"));
    assert!(
        diff.take_focus_feedback().is_empty(),
        "unreadable affinity yields no bracket and defers with no row"
    );
    // A readable affinity on another output is still not the frozen home.
    native.areas = vec![MonitorArea {
        device: "out-other".to_owned(),
        work: rect(0, 0, 1920, 1080),
        full: rect(0, 0, 1920, 1080),
        dpi: 96,
    }];
    let (stats, _, _) = staged_apply(&mut diff, &staged.reply, &fresh, &mut native);
    assert!(!stats.focus_dispatch[0].dispatched);
    assert_eq!(stats.focus_dispatch[0].hold, Some("arrival-pending"));
    assert!(
        diff.take_focus_feedback().is_empty(),
        "a mismatched observed affinity never proves readiness"
    );
}

/// Two-arrival staged rig: a healthy focus target `w2` plus a second
/// required arrival `w3` on the same target view. The focus effect still
/// targets only `w2`, so the effect-target pre-gates pass while the
/// second arrival exercises the arrival-ready bracket alone.
fn staged_shapes_two_arrivals() -> (FreshHost, FakeNative, StagedRig) {
    let (_rig, mut fresh, mut native, mut staged) = staged_shapes();
    let key3 = win_key(1003, 2003, "proc-3");
    let frame = rect(0, 0, 800, 600);
    fresh.baseline.insert(
        "w3".to_owned(),
        FreshWindow {
            key: key3,
            token: "w3".to_owned(),
            frame: Some(frame),
            // A hidden arrival carries hidden host facts: live visibility
            // facts are authoritative, so the committed hide claim alone
            // never reads as "already shown".
            facts: Some(WindowFacts {
                visible: false,
                ..plain_facts()
            }),
            output: staged.out.clone(),
            workspace: staged.ws2.clone(),
            iconic: false,
            hidden: true,
            sticky: false,
            floating: false,
            live_tag: Some("member-tag-1".to_owned()),
        },
    );
    fresh
        .stored_tags
        .insert("w3".to_owned(), "member-tag-1".to_owned());
    native.windows.insert(
        "w3".to_owned(),
        fresh.baseline.get("w3").expect("baseline w3").clone(),
    );
    let out = staged.out.clone();
    let ws2 = staged.ws2.clone();
    let mut arrival = tiled_row(&out, &ws2, "w3", frame);
    arrival.visibility = Some(VisibilityTarget {
        shown: true,
        revision: 1,
        fallback: false,
    });
    arrival.visibility_authority = Auth::Controlled;
    staged.reply.windows.push(arrival);
    staged
        .reply
        .focus_request
        .as_mut()
        .expect("focus")
        .after_shown
        .as_mut()
        .expect("frozen arrival")
        .members
        .push(AfterShownMember {
            win: WindowId("w3".to_owned()),
            out: OutputId(out),
            ws: ws2,
            frame: Some(frame),
        });
    (fresh, native, staged)
}

/// A cloaked second arrival never proves ready: the healthy focus target
/// still holds unspent with no departure hide while any required arrival
/// reads cloaked.
#[test]
fn staged_switch_second_arrival_cloaked_holds_all() {
    let (fresh, mut native, staged) = staged_shapes_two_arrivals();
    // Cloak only the second arrival: the reveal clears hidden but its
    // live facts still name a cloaked window.
    let live = native.windows.get_mut("w3").expect("live w3");
    let mut cloaked = live.facts.expect("live facts");
    cloaked.cloaked = true;
    live.facts = Some(cloaked);
    let mut diff = diff_at(7);
    let (cstats, _, views) = staged_apply(&mut diff, &staged.reply, &fresh, &mut native);
    assert_eq!(native.reveal_calls, vec!["w2", "w3"]);
    assert_eq!(cstats.focus_dispatch.len(), 1);
    assert!(!cstats.focus_dispatch[0].dispatched);
    assert_eq!(cstats.focus_dispatch[0].hold, Some("arrival-pending"));
    assert!(
        native.hide_calls.is_empty(),
        "no departure hide while the arrival reads cloaked"
    );
    assert!(views.is_empty());
    assert!(
        !native.windows.get("w1").expect("w1").hidden,
        "departure stays visible while the arrival is cloaked"
    );
}

/// A readable live frame that differs from the frozen requested frame
/// still proves ready: the second arrival's client-clamped live frame
/// (400x300) never equals its frozen member frame (800x600), yet the
/// healthy focus dispatches and departures hide. The arrival bracket
/// rides the observed live frame, not the requested one.
#[test]
fn staged_switch_second_arrival_mismatched_live_frame_dispatches() {
    let (fresh, mut native, staged) = staged_shapes_two_arrivals();
    native.windows.get_mut("w3").expect("live w3").frame = Some(rect(0, 0, 400, 300));
    let mut diff = diff_at(7);
    let (stats, _, views) = staged_apply(&mut diff, &staged.reply, &fresh, &mut native);
    assert_eq!(native.reveal_calls, vec!["w2", "w3"]);
    assert_eq!(stats.focus_dispatch.len(), 1);
    assert!(
        stats.focus_dispatch[0].dispatched,
        "mismatched live frame still dispatches"
    );
    assert!(stats.focus_dispatch[0].foreground);
    assert_eq!(native.hide_calls, vec!["w1"]);
    assert!(views.is_empty());
    let feedback = diff.take_focus_feedback();
    let bracket = feedback[0]
        .arrival
        .iter()
        .find(|bracket| bracket.window.0 == "w3")
        .expect("w3 bracket");
    assert_eq!(
        bracket.frame,
        Some(rect(0, 0, 400, 300)),
        "bracket rides the live frame"
    );
}

/// A recycled second-arrival identity never proves ready: a live key
/// that no longer equals its baseline key holds the whole target view
/// with no focus and no departure hide.
#[test]
fn staged_switch_second_arrival_recycled_key_holds_all() {
    let (fresh, mut native, staged) = staged_shapes_two_arrivals();
    // Recycled HWND behind the second arrival token.
    native.windows.get_mut("w3").expect("live w3").key = win_key(9003, 2003, "proc-3b");
    let mut diff = diff_at(7);
    let (stats, _, views) = staged_apply(&mut diff, &staged.reply, &fresh, &mut native);
    assert_eq!(native.reveal_calls, vec!["w2"]);
    assert_eq!(stats.focus_dispatch.len(), 1);
    assert!(!stats.focus_dispatch[0].dispatched);
    assert_eq!(stats.focus_dispatch[0].hold, Some("show-blocked"));
    assert!(
        native.hide_calls.is_empty(),
        "no departure hide on a recycled arrival identity"
    );
    assert!(views.is_empty());
    assert!(
        !native.windows.get("w1").expect("w1").hidden,
        "departure stays visible"
    );
}

/// A rotated second-arrival lifetime tag never proves ready: the live
/// tag no longer matches the stored tag, so the whole target view holds
/// with no focus and no departure hide.
#[test]
fn staged_switch_second_arrival_rotated_tag_holds_all() {
    let (fresh, mut native, staged) = staged_shapes_two_arrivals();
    native.windows.get_mut("w3").expect("live w3").live_tag = Some("rotated-tag".to_owned());
    let mut diff = diff_at(7);
    let (stats, _, views) = staged_apply(&mut diff, &staged.reply, &fresh, &mut native);
    assert_eq!(native.reveal_calls, vec!["w2"]);
    assert_eq!(stats.focus_dispatch.len(), 1);
    assert!(!stats.focus_dispatch[0].dispatched);
    assert_eq!(stats.focus_dispatch[0].hold, Some("show-blocked"));
    assert!(
        native.hide_calls.is_empty(),
        "no departure hide on a rotated arrival tag"
    );
    assert!(views.is_empty());
    assert!(
        !native.windows.get("w1").expect("w1").hidden,
        "departure stays visible"
    );
}

/// A factless second arrival never proves ready: a missing live read
/// fails the whole target view closed with no focus and no hide.
#[test]
fn staged_switch_second_arrival_factless_holds_all() {
    let (fresh, mut native, staged) = staged_shapes_two_arrivals();
    native.windows.get_mut("w3").expect("live w3").facts = None;
    let mut diff = diff_at(7);
    let (stats, _, views) = staged_apply(&mut diff, &staged.reply, &fresh, &mut native);
    assert_eq!(native.reveal_calls, vec!["w2", "w3"]);
    assert_eq!(stats.focus_dispatch.len(), 1);
    assert!(!stats.focus_dispatch[0].dispatched);
    assert_eq!(stats.focus_dispatch[0].hold, Some("arrival-pending"));
    assert!(
        native.hide_calls.is_empty(),
        "no departure hide without arrival facts"
    );
    assert!(views.is_empty());
    assert!(
        !native.windows.get("w1").expect("w1").hidden,
        "departure stays visible"
    );
}

/// An unproven foreground never hides departures: the refused focus
/// holds truthfully and no later pass re-dispatches or invents proof.
#[test]
fn staged_switch_unproven_foreground_never_hides() {
    let (_rig, fresh, mut native, staged) = staged_shapes();
    native.fail_focus.insert("w2".to_owned());
    let mut diff = diff_at(7);
    let (stats, _, _) = staged_apply(&mut diff, &staged.reply, &fresh, &mut native);
    assert_eq!(native.reveal_calls.len(), 1);
    assert_eq!(stats.focus_dispatch.len(), 1);
    assert!(stats.focus_dispatch[0].dispatched, "setter ran but refused");
    assert!(!stats.focus_dispatch[0].foreground);
    assert!(
        native.hide_calls.is_empty(),
        "no hide without proven foreground"
    );
    assert!(
        !native.windows.get("w1").expect("w1").hidden,
        "departure stays visible while pending"
    );
    // A later pass still hides nothing and re-dispatches nothing: the
    // spent effect never steals focus and proof is never fabricated.
    let (restats, _, reviews) = staged_apply(&mut diff, &staged.reply, &fresh, &mut native);
    assert!(native.hide_calls.is_empty());
    assert_eq!(native.reveal_calls.len(), 1);
    assert_eq!(native.foreground.as_deref(), Some("w1"));
    assert_eq!(restats.focus_dispatch.len(), 1);
    assert_eq!(restats.focus_dispatch[0].hold, Some("already-spent"));
    assert!(reviews.is_empty());
}

/// P1 paired hide path: a refused departure hide keeps the transfer
/// pending with the phase spent, so no pass repeats a possibly-executed
/// hide and none drops the outstanding operation.
#[test]
fn staged_switch_refused_hide_stays_pending_without_replay() {
    let (_rig, fresh, mut native, staged) = staged_shapes();
    native.fail_hide.insert("w1".to_owned());
    let mut diff = diff_at(7);
    let (stats, _, views) = staged_apply(&mut diff, &staged.reply, &fresh, &mut native);
    assert!(stats.focus_dispatch[0].dispatched);
    assert!(stats.focus_dispatch[0].foreground);
    assert_eq!(native.hide_calls, vec!["w1"]);
    assert!(
        !native.windows.get("w1").expect("w1").hidden,
        "refused hide leaves the departure visible"
    );
    assert!(views.is_empty(), "no view attempt leaves the pass");
    let (restats, _, reviews) = staged_apply(&mut diff, &staged.reply, &fresh, &mut native);
    assert_eq!(
        native.hide_calls,
        vec!["w1"],
        "possibly-executed hide never repeats"
    );
    assert_eq!(native.reveal_calls.len(), 1, "reveal never repeats either");
    assert!(reviews.is_empty(), "still no proven view");
    let _ = restats;
}

// --- sticky focus return: actual home may differ from the shown view ---
//
// The core remembers the canonical last-active window per effective domain
// (tile/float/sticky, most recent wins) and may return focus to a sticky
// window whose native actual home differs from the selected shown
// workspace on the same output. The gate under test is the narrow
// platform classifier for exactly that shape: same output, shown view
// under Controlled authority, and a fresh live read proving the sticky
// lane, the exact lifetime key, the stored tag, visibility, and rideable
// facts. `read_homing` stays truthful (never normalized) and membership
// is untouched. The competing-foreground/NA guard still routes on the
// shown view, so a mismatch never skips it.

/// Sticky return rig: `w1` sticky homed on `(out, ws1)` while the live
/// view on the same output shows `ws2`. The stock reply controls both
/// scopes; per-test mutations diverge the live [`FakeNative`] facts.
fn sticky_return_shapes() -> (HostDiff, FreshHost, FakeNative, String, String, String) {
    let rig = rig();
    let home = rig.ws.clone();
    let shown = "ws2".to_owned();
    let (diff, mut fresh, mut native) = converted(&rig);
    if let Some(base) = fresh.baseline.get_mut("w1") {
        base.sticky = true;
    }
    if let Some(live) = native.windows.get_mut("w1") {
        live.sticky = true;
    }
    native.views.insert(rig.out.clone(), shown.clone());
    native.foreground = Some("w2".to_owned());
    (diff, fresh, native, rig.out, home, shown)
}

/// Focus-only reply controlling both the actual home and the shown view.
fn sticky_return_reply(out: &str, home: &str, shown: &str) -> WorldReplyV4 {
    let mut reply = reply_shell(7, 1, &[(out, home), (out, shown)]);
    reply.focus_request = Some(focus_request("fx-9", "w1"));
    reply
}

/// Positive: a freshly proven sticky lifetime focuses onto the shown view
/// of the same output even though its actual home names a different
/// workspace. The one-shot spends exactly once: a duplicate delivery
/// holds already-spent with no new dispatch.
#[test]
fn sticky_focus_return_dispatches_when_home_differs_from_shown() {
    let (mut diff, fresh, mut native, out, home, shown) = sticky_return_shapes();
    let reply = sticky_return_reply(&out, &home, &shown);
    let (stats, _, _) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(stats.view_writes, 0, "no switch: the view already shows");
    assert_eq!(stats.effects, 1);
    assert!(native.is_foreground("w1"));
    assert_eq!(stats.staged_focus, 0, "never the staged lane");
    assert_eq!(stats.focus_dispatch.len(), 1);
    let row = &stats.focus_dispatch[0];
    assert!(row.dispatched);
    assert_eq!(row.setter, "accepted");
    assert!(row.foreground);
    assert_eq!(row.hold, None);
    assert!(!diff.effects.mark_focus_spent("fx-9"), "spent exactly once");
    let (restats, _, _) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(restats.view_writes, 0);
    assert_eq!(restats.effects, 0);
    assert_eq!(restats.focus_dispatch.len(), 1);
    assert_eq!(restats.focus_dispatch[0].hold, Some("already-spent"));
}

/// Narrowness: an ordinary (non-sticky) window with the same home/shown
/// mismatch still holds for the view, unspent.
#[test]
fn sticky_focus_return_holds_for_ordinary_window_mismatch() {
    let (mut diff, mut fresh, mut native, out, home, shown) = sticky_return_shapes();
    // Ordinary lane only: clear the sticky flag on both reads.
    if let Some(base) = fresh.baseline.get_mut("w1") {
        base.sticky = false;
    }
    if let Some(live) = native.windows.get_mut("w1") {
        live.sticky = false;
    }
    let reply = sticky_return_reply(&out, &home, &shown);
    let (stats, _, _) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(stats.effects, 0);
    assert!(!native.is_foreground("w1"));
    assert_eq!(stats.focus_dispatch.len(), 1);
    let row = &stats.focus_dispatch[0];
    assert!(!row.dispatched);
    assert_eq!(row.hold, Some("view-not-shown"));
    assert!(diff.effects.mark_focus_spent("fx-9"), "stays unspent");
}

/// Effective authority: the shown view without Controlled scope holds the
/// sticky focus for the view, unspent.
#[test]
fn sticky_focus_return_holds_when_shown_scope_uncontrolled() {
    let (mut diff, fresh, mut native, out, home, _shown) = sticky_return_shapes();
    let mut reply = reply_shell(7, 1, &[(out.as_str(), home.as_str())]);
    reply.focus_request = Some(focus_request("fx-9", "w1"));
    let (stats, _, _) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(stats.effects, 0);
    assert!(!native.is_foreground("w1"));
    assert_eq!(stats.focus_dispatch.len(), 1);
    let row = &stats.focus_dispatch[0];
    assert!(!row.dispatched);
    assert_eq!(row.hold, Some("view-not-shown"));
    assert!(diff.effects.mark_focus_spent("fx-9"), "stays unspent");
}

/// Wrong output: a live home on an uncontrolled output holds on the home
/// scope, unspent. `read_homing` stays truthful: nothing is normalized.
#[test]
fn sticky_focus_return_holds_when_home_output_not_controlled() {
    let (mut diff, fresh, mut native, out, home, shown) = sticky_return_shapes();
    if let Some(live) = native.windows.get_mut("w1") {
        live.output = "out-ghost".to_owned();
    }
    let reply = sticky_return_reply(&out, &home, &shown);
    let (stats, _, _) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(stats.effects, 0);
    assert!(!native.is_foreground("w1"));
    assert_eq!(stats.focus_dispatch.len(), 1);
    let row = &stats.focus_dispatch[0];
    assert!(!row.dispatched);
    assert_eq!(row.hold, Some("held-scope"));
    assert!(diff.effects.mark_focus_spent("fx-9"), "stays unspent");
}

/// Not shown: no live view on the home output holds the sticky focus for
/// the view, unspent.
#[test]
fn sticky_focus_return_holds_when_view_unknown() {
    let (mut diff, fresh, mut native, out, home, shown) = sticky_return_shapes();
    native.views.remove(&out);
    let reply = sticky_return_reply(&out, &home, &shown);
    let (stats, _, _) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(stats.effects, 0);
    assert!(!native.is_foreground("w1"));
    assert_eq!(stats.focus_dispatch.len(), 1);
    let row = &stats.focus_dispatch[0];
    assert!(!row.dispatched);
    assert_eq!(row.hold, Some("view-not-shown"));
    assert!(diff.effects.mark_focus_spent("fx-9"), "stays unspent");
}

/// Stale identity: a recycled HWND behind the sticky token stops at the
/// pre-setter fence before the sticky lane, unspent.
#[test]
fn sticky_focus_return_holds_on_recycled_hwnd() {
    let (mut diff, fresh, mut native, out, home, shown) = sticky_return_shapes();
    native.windows.get_mut("w1").expect("live w1").key = win_key(9999, 2001, "proc-1");
    let reply = sticky_return_reply(&out, &home, &shown);
    let (stats, _, _) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(stats.effects, 0);
    assert!(!native.is_foreground("w1"));
    assert_eq!(stats.focus_dispatch.len(), 1);
    let row = &stats.focus_dispatch[0];
    assert!(!row.dispatched);
    assert_eq!(row.hold, Some("pre-setter-stop"));
    assert!(stats.stopped_mid_apply);
    assert!(diff.effects.mark_focus_spent("fx-9"), "stays unspent");
}

/// Stale lifetime: a rotated tag behind the same HWND stops at the
/// pre-setter fence before the sticky lane, unspent.
#[test]
fn sticky_focus_return_holds_on_rotated_tag() {
    let (mut diff, fresh, mut native, out, home, shown) = sticky_return_shapes();
    native.windows.get_mut("w1").expect("live w1").live_tag = Some("rotated-tag".to_owned());
    let reply = sticky_return_reply(&out, &home, &shown);
    let (stats, _, _) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(stats.effects, 0);
    assert!(!native.is_foreground("w1"));
    assert_eq!(stats.focus_dispatch.len(), 1);
    let row = &stats.focus_dispatch[0];
    assert!(!row.dispatched);
    assert_eq!(row.hold, Some("pre-setter-stop"));
    assert!(stats.stopped_mid_apply);
    assert!(diff.effects.mark_focus_spent("fx-9"), "stays unspent");
}

/// Hidden target: a live-hidden sticky window holds without dispatch,
/// unspent. The stale visible preimage never overrides the fresh read.
#[test]
fn sticky_focus_return_holds_when_live_hidden() {
    let (mut diff, fresh, mut native, out, home, shown) = sticky_return_shapes();
    native.windows.get_mut("w1").expect("live w1").hidden = true;
    let reply = sticky_return_reply(&out, &home, &shown);
    let (stats, _, _) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(stats.effects, 0);
    assert!(!native.is_foreground("w1"));
    assert_eq!(stats.focus_dispatch.len(), 1);
    let row = &stats.focus_dispatch[0];
    assert!(!row.dispatched);
    assert_eq!(row.hold, Some("pre-setter-hold"));
    assert!(diff.effects.mark_focus_spent("fx-9"), "stays unspent");
}

/// Iconic target: a live-minimized sticky window holds without dispatch,
/// unspent. Membership pre-setter eligibility no longer rejects iconic
/// readings by itself, so the hold lands at the sticky lane's own
/// non-iconic visibility proof.
#[test]
fn sticky_focus_return_holds_when_live_iconic() {
    let (mut diff, fresh, mut native, out, home, shown) = sticky_return_shapes();
    native.windows.get_mut("w1").expect("live w1").iconic = true;
    let reply = sticky_return_reply(&out, &home, &shown);
    let (stats, _, _) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(stats.effects, 0);
    assert!(!native.is_foreground("w1"));
    assert_eq!(stats.focus_dispatch.len(), 1);
    let row = &stats.focus_dispatch[0];
    assert!(!row.dispatched);
    assert_eq!(row.hold, Some("view-not-shown"));
    assert!(diff.effects.mark_focus_spent("fx-9"), "stays unspent");
}

/// Dead target: an unreadable sticky lifetime holds without dispatch,
/// unspent.
#[test]
fn sticky_focus_return_holds_when_target_dead() {
    let (mut diff, fresh, mut native, out, home, shown) = sticky_return_shapes();
    native.windows.remove("w1");
    let reply = sticky_return_reply(&out, &home, &shown);
    let (stats, _, _) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(stats.effects, 0);
    assert!(!native.is_foreground("w1"));
    assert_eq!(stats.focus_dispatch.len(), 1);
    let row = &stats.focus_dispatch[0];
    assert!(!row.dispatched);
    assert_eq!(row.hold, Some("pre-setter-hold"));
    assert!(diff.effects.mark_focus_spent("fx-9"), "stays unspent");
}

/// Fake batch ordering mirrors production: bystanders post first and
/// the entry-foreground release last, with results indexed to input
/// order even when the foreground item is first.
#[test]
fn fake_hide_batch_posts_bystanders_before_entry_foreground() {
    let mut native = FakeNative {
        foreground: Some("w1".to_owned()),
        ..Default::default()
    };
    let items = vec![
        HideBatchItem {
            token: "w1".to_owned(),
            release_foreground: true,
            fallback: false,
        },
        HideBatchItem {
            token: "w2".to_owned(),
            release_foreground: true,
            fallback: false,
        },
        HideBatchItem {
            token: "w3".to_owned(),
            release_foreground: false,
            fallback: false,
        },
    ];
    let results = native.hide_windows_batch(&items);
    assert_eq!(results, vec![Ok(true), Ok(true), Ok(true)]);
    assert_eq!(
        native.hide_calls,
        vec!["w2".to_owned(), "w3".to_owned(), "w1".to_owned()],
        "entry foreground posts last inside the one phase"
    );
}
