//! Capture truthfulness, hidden claims, scope fences, and geometry-write gating.

use super::*;

// --- capture truthfulness ---

#[test]
fn failed_enumeration_holds_every_scope() {
    let rig = rig();
    let captured = capture_world(&rig.state.inputs(), None, &rig.retained, &rig.areas, 1001);
    assert!(!captured.inventory_complete);
    assert_eq!(captured.windows.len(), 2);
    for fact in &captured.windows {
        assert!(fact.rect.is_none() && fact.minimized.is_none());
    }
    assert!(captured.closed.is_empty());
    assert_eq!(captured.held_members.len(), 2);
}

#[test]
fn token_mismatch_holds_without_inheritance() {
    let mut rig = rig();
    rig.observed[0].token = "w1-recycled".to_owned();
    let captured = capture_world(
        &rig.state.inputs(),
        Some(&rig.observed),
        &rig.retained,
        &rig.areas,
        1001,
    );
    let w1 = captured
        .windows
        .iter()
        .find(|f| f.window.0 == "w1")
        .expect("w1 fact");
    assert!(w1.rect.is_none() && w1.minimized.is_none());
    assert!(!captured.inventory_complete);
}

#[test]
fn hidden_without_claim_holds() {
    let mut state = test_state();
    state.ensure_device(DEV1);
    let ws = "ws1".to_owned();
    admit(
        &mut state,
        &win_key(1001, 2001, "proc-1"),
        DEV1,
        &ws,
        "w1",
        true,
    );
    let captured = capture_world(&state.inputs(), Some(&[]), &[], &one_area(DEV1), 0);
    let fact = &captured.windows[0];
    assert!(fact.rect.is_none() && fact.minimized.is_none());
    assert!(!captured.inventory_complete);
}

#[test]
fn hidden_iconic_minimizes() {
    let mut state = test_state();
    state.ensure_device(DEV1);
    let ws = "ws1".to_owned();
    let key = win_key(1001, 2001, "proc-1");
    admit(&mut state, &key, DEV1, &ws, "w1", true);
    state.hidden_claims.insert(
        key.clone(),
        HiddenRecord {
            claim: WindowIdentity {
                hwnd: 1001,
                process: process_identity(&key),
                tag: "0123456789abcdef".to_owned(),
                kind: WindowClaimKind::Product,
                show: WindowShowState {
                    minimized: false,
                    maximized: false,
                },
                hide_uncertain: false,
            },
            iconic: true,
        },
    );
    let captured = capture_world(&state.inputs(), Some(&[]), &[], &one_area(DEV1), 0);
    let fact = &captured.windows[0];
    assert!(fact.minimized == Some(true) && fact.rect.is_none());
}

#[test]
fn hidden_snapshot_rides_slot_with_verified_fullscreen() {
    let mut state = test_state();
    state.ensure_device(DEV1);
    let ws = "ws1".to_owned();
    let key = win_key(1001, 2001, "proc-1");
    admit(&mut state, &key, DEV1, &ws, "w1", true);
    state.hidden_claims.insert(
        key.clone(),
        HiddenRecord {
            claim: WindowIdentity {
                hwnd: 1001,
                process: process_identity(&key),
                tag: "0123456789abcdef".to_owned(),
                kind: WindowClaimKind::Product,
                show: WindowShowState {
                    minimized: false,
                    maximized: false,
                },
                hide_uncertain: false,
            },
            iconic: false,
        },
    );
    let slot = rect(5, 5, 400, 300);
    state.member_rects.insert("w1".to_owned(), slot);
    state.born_fullscreen.insert(key.clone());
    // Fresh lightweight live read for the project-suppressed member (T4):
    // hidden by the project (`SW_HIDE`), not cloaked, unowned, ordinary.
    let reads = BTreeMap::from([(
        key.clone(),
        HiddenClaimRead {
            visible: false,
            cloaked: false,
            owned: false,
            tool_window: false,
            topmost: false,
            dialog: false,
        },
    )]);
    let mut inputs = state.inputs();
    inputs.hidden_reads = Some(&reads);
    let captured = capture_world(&inputs, Some(&[]), &[], &one_area(DEV1), 0);
    let fact = captured
        .windows
        .iter()
        .find(|f| f.window.0 == "w1")
        .expect("w1 fact");
    assert_eq!(fact.rect, Some(slot));
    assert!(fact.fullscreen == Some(true) && fact.minimized == Some(false));
    // Project suppression is never host hiding: the uncloaked live read
    // reports host_hidden=false, the shown state false, and the durable
    // claim's ownership. Owned/tool/type carry their real reads.
    assert_eq!(fact.host_hidden, Some(false), "{fact:?}");
    assert_eq!(fact.visibility.visible, Some(false), "{fact:?}");
    assert_eq!(fact.visibility.suppression_owned, Some(true), "{fact:?}");
    assert_eq!(fact.suppression_available, Some(true), "{fact:?}");
    assert_eq!(fact.owned, Some(false), "{fact:?}");
    assert_eq!(fact.tool_window, Some(false), "{fact:?}");
    assert_eq!(
        fact.window_type,
        Some(tiler_core::world_report::WindowType::Normal),
        "{fact:?}"
    );
}

/// A hidden claim without a fresh live read holds its scope: no snapshot
/// rectangle, no invented visibility/cloak/ownership verdict, and an
/// incomplete inventory.
#[test]
fn hidden_claim_without_live_read_holds() {
    let mut state = test_state();
    state.ensure_device(DEV1);
    let ws = "ws1".to_owned();
    let key = win_key(1001, 2001, "proc-1");
    admit(&mut state, &key, DEV1, &ws, "w1", true);
    state.hidden_claims.insert(
        key.clone(),
        HiddenRecord {
            claim: WindowIdentity {
                hwnd: 1001,
                process: process_identity(&key),
                tag: "0123456789abcdef".to_owned(),
                kind: WindowClaimKind::Product,
                show: WindowShowState {
                    minimized: false,
                    maximized: false,
                },
                hide_uncertain: false,
            },
            iconic: false,
        },
    );
    state
        .member_rects
        .insert("w1".to_owned(), rect(5, 5, 400, 300));
    let inputs = state.inputs();
    assert!(inputs.hidden_reads.is_none(), "fixtures supply reads");
    let captured = capture_world(&inputs, Some(&[]), &[], &one_area(DEV1), 0);
    let fact = &captured.windows[0];
    assert!(fact.rect.is_none(), "{fact:?}");
    assert!(fact.minimized.is_none(), "{fact:?}");
    assert!(fact.host_hidden.is_none(), "{fact:?}");
    assert!(fact.visibility.visible.is_none(), "{fact:?}");
    assert!(!captured.inventory_complete);
    assert_eq!(captured.held_members, vec!["w1".to_owned()]);
}

/// A cloaked, owned tool-window claim reports the native truth: the DWM
/// cloak is host hiding, and ownership/tool/dialog kind are the real reads,
/// never derived from the suppression claim.
#[test]
fn hidden_claim_live_read_carries_cloak_ownership_and_kind() {
    let mut state = test_state();
    state.ensure_device(DEV1);
    let ws = "ws1".to_owned();
    let cloaked_key = win_key(1001, 2001, "proc-1");
    let dialog_key = win_key(1002, 2002, "proc-2");
    admit(&mut state, &cloaked_key, DEV1, &ws, "w1", true);
    admit(&mut state, &dialog_key, DEV1, &ws, "w2", true);
    for (key, token) in [(&cloaked_key, "w1"), (&dialog_key, "w2")] {
        state.hidden_claims.insert(
            key.clone(),
            HiddenRecord {
                claim: WindowIdentity {
                    hwnd: key.hwnd,
                    process: process_identity(key),
                    tag: "0123456789abcdef".to_owned(),
                    kind: WindowClaimKind::Product,
                    show: WindowShowState {
                        minimized: false,
                        maximized: false,
                    },
                    hide_uncertain: false,
                },
                iconic: false,
            },
        );
        state
            .member_rects
            .insert(token.to_owned(), rect(5, 5, 400, 300));
    }
    let reads = BTreeMap::from([
        (
            cloaked_key.clone(),
            HiddenClaimRead {
                visible: false,
                cloaked: true,
                owned: true,
                tool_window: true,
                topmost: false,
                dialog: false,
            },
        ),
        (
            dialog_key.clone(),
            HiddenClaimRead {
                visible: false,
                cloaked: false,
                owned: false,
                tool_window: false,
                topmost: false,
                dialog: true,
            },
        ),
    ]);
    let mut inputs = state.inputs();
    inputs.hidden_reads = Some(&reads);
    let captured = capture_world(&inputs, Some(&[]), &[], &one_area(DEV1), 0);
    let cloaked = captured
        .windows
        .iter()
        .find(|f| f.window.0 == "w1")
        .expect("w1 fact");
    assert_eq!(cloaked.host_hidden, Some(true), "{cloaked:?}");
    assert_eq!(cloaked.visibility.visible, Some(false), "{cloaked:?}");
    assert_eq!(
        cloaked.visibility.suppression_owned,
        Some(true),
        "{cloaked:?}"
    );
    assert_eq!(cloaked.owned, Some(true), "{cloaked:?}");
    assert_eq!(cloaked.tool_window, Some(true), "{cloaked:?}");
    assert_eq!(
        cloaked.window_type,
        Some(tiler_core::world_report::WindowType::Normal),
        "{cloaked:?}"
    );
    let dialog = captured
        .windows
        .iter()
        .find(|f| f.window.0 == "w2")
        .expect("w2 fact");
    assert_eq!(
        dialog.window_type,
        Some(tiler_core::world_report::WindowType::Dialog)
    );
    assert_eq!(dialog.owned, Some(false), "{dialog:?}");
    assert_eq!(dialog.host_hidden, Some(false), "{dialog:?}");
}

#[test]
fn minimized_omission_minimizes_frameless_holds() {
    let mut state = test_state();
    state.ensure_device(DEV1);
    let ws = "ws1".to_owned();
    let k1 = win_key(1001, 2001, "proc-1");
    let k2 = win_key(1002, 2002, "proc-2");
    admit(&mut state, &k1, DEV1, &ws, "w1", false);
    admit(&mut state, &k2, DEV1, &ws, "w2", false);
    state.minimized_omitted.insert(k1.clone());
    let retained = vec![RetainedRow {
        key: k2.clone(),
        token: "w2".to_owned(),
        rect: None,
        maximized: false,
        fullscreen: false,
        facts: None,
    }];
    let captured = capture_world(&state.inputs(), Some(&[]), &retained, &one_area(DEV1), 0);
    let w1 = captured
        .windows
        .iter()
        .find(|f| f.window.0 == "w1")
        .expect("w1");
    let w2 = captured
        .windows
        .iter()
        .find(|f| f.window.0 == "w2")
        .expect("w2");
    assert!(w1.minimized == Some(true) && w1.rect.is_none());
    // A retained hold with no facts carries no invented visibility verdict:
    // v4 reports the frameless row with unknown minimized/fullscreen.
    assert!(
        w2.minimized.is_none() && w2.rect.is_none(),
        "w2 minimized={:?} rect={:?} fullscreen={:?}",
        w2.minimized,
        w2.rect,
        w2.fullscreen
    );
    assert!(!captured.inventory_complete);
}

#[test]
fn scope_excluded_holds_without_geometry() {
    let mut rig = rig();
    rig.state.scope = vec!["other.exe".to_owned()];
    let captured = capture_world(
        &rig.state.inputs(),
        Some(&rig.observed),
        &rig.retained,
        &rig.areas,
        1001,
    );
    for fact in &captured.windows {
        assert!(fact.rect.is_none() && fact.minimized.is_none());
    }
    assert!(!captured.inventory_complete);
}

#[test]
fn foreign_never_member_observed_does_not_fence_scoped_inventory() {
    // Scoped fixture-only inventory is complete over the scoped managed
    // set: a foreign (out-of-scope, never-member) observed window is
    // ignored, never ridden as unreadable and never clearing the flag.
    // A bound member that drifts out of scope still holds (covered by
    // `scope_excluded_holds_without_geometry` above).
    let mut rig = rig();
    rig.state.scope = vec!["app.exe".to_owned()];
    let foreign_key = win_key(9999, 2999, "proc-9");
    let foreign = ObservedWindow {
        hwnd: foreign_key.hwnd,
        token: "w9".to_owned(),
        outer: rect(0, 0, 800, 600),
        visible: rect(0, 0, 800, 600),
        insets: crate::tiling::FrameInsets::measure(rect(0, 0, 800, 600), rect(0, 0, 800, 600)),
        identity: ObservedTarget {
            hwnd: foreign_key.hwnd,
            pid: foreign_key.pid,
            process_creation: foreign_key.creation.clone(),
            exe_path: "C:\\Other\\foreign.exe".to_owned(),
            user_sid: "S-1-5-21-1000".to_owned(),
            session_id: 1,
        },
        facts: plain_facts(),
        member_tag: None,
    };
    let mut observed = rig.observed.clone();
    observed.push(foreign);
    let captured = capture_world(
        &rig.state.inputs(),
        Some(&observed),
        &rig.retained,
        &rig.areas,
        1001,
    );
    assert!(
        captured.inventory_complete,
        "foreign window must not fence scoped inventory: {:?}",
        captured.windows
    );
    assert_eq!(captured.windows.len(), 2);
    assert!(captured.windows.iter().all(|f| f.rect.is_some()));
    assert!(captured.held_members.is_empty());
}

#[test]
fn nonmember_retained_does_not_fence_scoped_inventory() {
    // Retained occupancy for a window that never became a member is not
    // managed inventory: it rides nothing and clears nothing. Member
    // frameless/unrideable rows keep every genuine hold.
    let mut rig = rig();
    rig.state.scope = vec!["app.exe".to_owned()];
    let foreign_key = win_key(9998, 2998, "proc-8");
    let retained = vec![RetainedRow {
        key: foreign_key,
        token: "w8".to_owned(),
        rect: Some(rect(0, 0, 800, 600)),
        maximized: false,
        fullscreen: false,
        facts: Some(plain_facts()),
    }];
    let captured = capture_world(
        &rig.state.inputs(),
        Some(&rig.observed),
        &retained,
        &rig.areas,
        1001,
    );
    assert!(
        captured.inventory_complete,
        "non-member retained must not fence scoped inventory"
    );
    assert_eq!(captured.windows.len(), 2);
}

#[test]
fn retained_overlay_publishes_live_frame_and_holds_tiled_write() {
    let mut state = test_state();
    state.ensure_device(DEV1);
    let ws = "ws1".to_owned();
    let out = state.output_token(DEV1);
    let key = win_key(1001, 2001, "proc-1");
    admit(&mut state, &key, DEV1, &ws, "w1", false);
    // A stale tiled slot must never be published for the overlay row.
    state
        .member_rects
        .insert("w1".to_owned(), rect(0, 0, 800, 600));
    let live = rect(0, 0, 1920, 1040);
    let mut overlay = plain_facts();
    overlay.maximized = true;
    let retained = vec![RetainedRow {
        key: key.clone(),
        token: "w1".to_owned(),
        rect: Some(live),
        maximized: true,
        fullscreen: false,
        facts: Some(overlay),
    }];
    let captured = capture_world(&state.inputs(), Some(&[]), &retained, &one_area(DEV1), 0);
    let fact = &captured.windows[0];
    // The overlay row publishes the live retained frame, never the stale
    // tiled slot (world-contract: overlay rows carry the observed frame).
    assert_eq!(fact.rect, Some(live));
    assert!(fact.maximized == Some(true));
    // The reserved lane never takes an automatic tiled write.
    let fresh = FreshHost::from_sources(&state.inputs(), &[], &retained, &captured);
    let mut native = FakeNative::seeded(&fresh);
    let mut diff = diff_at(7);
    let mut reply = reply_shell(7, 1, &[(out.as_str(), ws.as_str())]);
    reply.outputs.push(output_row(&out, &ws, None));
    reply
        .windows
        .push(tiled_row(&out, &ws, "w1", rect(10, 10, 400, 300)));
    let (stats, members, views) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(stats.geometry_writes, 0);
    assert_eq!(stats.held, 1);
    assert!(members.is_empty() && views.is_empty());
}

#[test]
fn cloaked_observation_holds_truthfully() {
    let mut rig = rig();
    rig.observed[0].facts.cloaked = true;
    let captured = capture_world(
        &rig.state.inputs(),
        Some(&rig.observed),
        &rig.retained,
        &rig.areas,
        1001,
    );
    let w1 = captured
        .windows
        .iter()
        .find(|f| f.window.0 == "w1")
        .expect("w1");
    // A cloaked row has no frame authority and carries no minimized claim:
    // the fact is unknown (`None`), never fabricated false.
    assert!(w1.rect.is_none() && w1.minimized.is_none());
    assert!(!captured.inventory_complete);
}

// --- diff geometry authority ---

#[test]
fn effective_frame_writes_allocation_never_does() {
    let rig = rig();
    let (mut diff, fresh, mut native) = converted(&rig);
    let mut reply = reply_shell(7, 1, &[(rig.out.as_str(), rig.ws.as_str())]);
    reply.outputs.push(output_row(&rig.out, &rig.ws, None));
    reply
        .windows
        .push(tiled_row(&rig.out, &rig.ws, "w1", rect(10, 10, 400, 300)));
    let (stats, members, views) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(stats.geometry_writes, 1);
    assert_eq!(stats.held, 0);
    assert!(members.is_empty() && views.is_empty());
    assert!(!stats.partial);

    let (mut diff, fresh, mut native) = converted(&rig);
    let mut reply = reply_shell(7, 1, &[(rig.out.as_str(), rig.ws.as_str())]);
    reply.outputs.push(output_row(&rig.out, &rig.ws, None));
    let mut row = tiled_row(&rig.out, &rig.ws, "w1", rect(10, 10, 400, 300));
    row.effective_frame = None;
    reply.windows.push(row);
    let (stats, members, views) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(stats.geometry_writes, 0);
    assert_eq!(stats.held, 1);
    assert!(members.is_empty() && views.is_empty());
}

#[test]
fn inactive_view_workspace_never_takes_frame_write() {
    // The core publishes the departing row while the native hide still lags
    // a view switch. The output row already names the new view, so the row
    // is logically hidden: no frame write, and the later reveal republishes.
    let rig = rig();
    let (mut diff, fresh, mut native) = converted(&rig);
    let mut reply = reply_shell(7, 1, &[(rig.out.as_str(), rig.ws.as_str())]);
    reply.outputs.push(output_row(&rig.out, "ws-away", None));
    reply
        .windows
        .push(tiled_row(&rig.out, &rig.ws, "w1", rect(10, 10, 400, 300)));
    let (stats, members, views) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(stats.geometry_writes, 0);
    assert_eq!(stats.held, 0);
    assert!(members.is_empty() && views.is_empty());
    assert!(!stats.partial);
}

#[test]
fn missing_output_row_withholds_frame_write_without_hold() {
    // A missing output row is not proof this workspace is current, so the
    // otherwise-authorized frame write withholds. Nothing is hold-counted:
    // the reveal republishes once the row proves the view.
    let rig = rig();
    let (mut diff, fresh, mut native) = converted(&rig);
    let mut reply = reply_shell(7, 1, &[(rig.out.as_str(), rig.ws.as_str())]);
    reply
        .windows
        .push(tiled_row(&rig.out, &rig.ws, "w1", rect(10, 10, 400, 300)));
    let (stats, members, views) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(stats.geometry_writes, 0);
    assert_eq!(stats.held, 0);
    assert!(members.is_empty() && views.is_empty());
    assert!(!stats.partial);
}

#[test]
fn none_logical_view_withholds_frame_write_without_hold() {
    // An output row with no logical view proves nothing about the current
    // workspace: the frame write withholds with no hold count, exactly like
    // a missing row.
    let rig = rig();
    let (mut diff, fresh, mut native) = converted(&rig);
    let mut reply = reply_shell(7, 1, &[(rig.out.as_str(), rig.ws.as_str())]);
    let mut output = output_row(&rig.out, &rig.ws, None);
    output.logical_view = None;
    reply.outputs.push(output);
    reply
        .windows
        .push(tiled_row(&rig.out, &rig.ws, "w1", rect(10, 10, 400, 300)));
    let (stats, members, views) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(stats.geometry_writes, 0);
    assert_eq!(stats.held, 0);
    assert!(members.is_empty() && views.is_empty());
    assert!(!stats.partial);
}

#[test]
fn converged_noop_reports_no_attempt() {
    // An exact desired/observed match needs no write and reports no
    // mechanical facts: the core clears retained frame memory on the
    // observed match itself. The rig observes w1 at (0,0,800,600).
    let rig = rig();
    let (mut diff, fresh, mut native) = converted(&rig);
    let mut reply = reply_shell(7, 1, &[(rig.out.as_str(), rig.ws.as_str())]);
    reply
        .windows
        .push(tiled_row(&rig.out, &rig.ws, "w1", rect(0, 0, 800, 600)));
    let (stats, frames, members, views) =
        apply_frames(&mut diff, &reply, &fresh, &mut native, 1000);
    assert_eq!(stats.geometry_writes, 0);
    assert_eq!(stats.held, 0);
    assert!(members.is_empty() && views.is_empty());
    assert!(frames.is_empty());
    assert!(!stats.partial);
}

#[test]
fn clamped_write_reports_raw_attempt_and_obeys_core_hold() {
    // A clamping setter (accepted write, mismatched readback) reports raw
    // mechanical facts only: no clamp verdict rides the attempt. The core's
    // next desire holds the pair, and the seam obeys the hold without
    // another setter (never desired-as-proof); a changed desire re-arms.
    let rig = rig();
    let (mut diff, fresh, mut native) = converted(&rig);
    native.clamp_frame.insert("w1".to_owned());
    let mut reply = reply_shell(7, 1, &[(rig.out.as_str(), rig.ws.as_str())]);
    reply.outputs.push(output_row(&rig.out, &rig.ws, None));
    reply
        .windows
        .push(tiled_row(&rig.out, &rig.ws, "w1", rect(10, 10, 400, 300)));
    let (stats, frames, members, views) =
        apply_frames(&mut diff, &reply, &fresh, &mut native, 1000);
    assert_eq!(stats.geometry_writes, 1);
    assert_eq!(stats.held, 1);
    assert!(members.is_empty() && views.is_empty());
    assert_eq!(frames.len(), 1);
    let attempt = &frames[0];
    assert_eq!(attempt.window.0, "w1");
    assert_eq!(attempt.target, rect(10, 10, 400, 300));
    assert_eq!(attempt.disposition, FrameSetter::Accepted);
    assert!(
        attempt
            .readback
            .is_some_and(|readback| readback != attempt.target)
    );
    let writes = native.frame_writes;
    let mut held = reply_shell(7, 2, &[(rig.out.as_str(), rig.ws.as_str())]);
    held.outputs.push(output_row(&rig.out, &rig.ws, None));
    let mut row = tiled_row(&rig.out, &rig.ws, "w1", rect(10, 10, 400, 300));
    row.frame_authority = Auth::Hold(CoreHold::ConstraintClamp);
    held.windows.push(row);
    let (stats, _, held_frames, _) = apply_frames(&mut diff, &held, &fresh, &mut native, 2000);
    assert_eq!(native.frame_writes, writes);
    assert_eq!(stats.geometry_writes, 0);
    assert_eq!(stats.held, 1);
    assert!(held_frames.is_empty());
    let mut moved = reply_shell(7, 3, &[(rig.out.as_str(), rig.ws.as_str())]);
    moved.outputs.push(output_row(&rig.out, &rig.ws, None));
    moved
        .windows
        .push(tiled_row(&rig.out, &rig.ws, "w1", rect(20, 20, 400, 300)));
    let (stats, _, _, _) = apply_frames(&mut diff, &moved, &fresh, &mut native, 3000);
    assert_eq!(stats.geometry_writes, 1);
}

#[test]
fn explicit_refusal_reports_transient_facts_without_verdict() {
    // A refused setter reports transient facts (never a verdict): ordinary
    // geometry proves by read-back. The core times the retry; the seam
    // retries on the next controlled desire.
    let rig = rig();
    let (mut diff, fresh, mut native) = converted(&rig);
    native.fail_frame.insert("w1".to_owned());
    let mut reply = reply_shell(7, 1, &[(rig.out.as_str(), rig.ws.as_str())]);
    reply.outputs.push(output_row(&rig.out, &rig.ws, None));
    reply
        .windows
        .push(tiled_row(&rig.out, &rig.ws, "w1", rect(10, 10, 400, 300)));
    let (stats, frames, members, views) =
        apply_frames(&mut diff, &reply, &fresh, &mut native, 1000);
    assert_eq!(stats.geometry_writes, 0);
    assert_eq!(stats.held, 1);
    assert!(members.is_empty() && views.is_empty());
    assert_eq!(frames.len(), 1);
    assert_eq!(frames[0].disposition, FrameSetter::Refused);
    assert_eq!(frames[0].target, rect(10, 10, 400, 300));
    // A controlled re-desire retries the setter (no local backoff memory).
    let writes = native.frame_writes;
    native.fail_frame.remove("w1");
    let (stats, _, _, _) = apply_frames(&mut diff, &reply, &fresh, &mut native, 2000);
    assert_eq!(stats.geometry_writes, 1);
    assert_eq!(native.frame_writes, writes + 1);
}

#[test]
fn per_flag_live_divergence_holds_without_writes() {
    type Diverge = (&'static str, Box<dyn Fn(&mut FreshWindow)>);
    let mutate: Vec<Diverge> = vec![
        (
            "cloaked",
            Box::new(|w: &mut FreshWindow| w.facts.as_mut().unwrap().cloaked = true),
        ),
        (
            "elevated",
            Box::new(|w: &mut FreshWindow| w.facts.as_mut().unwrap().elevated = true),
        ),
        (
            "shell",
            Box::new(|w: &mut FreshWindow| {
                w.facts.as_mut().unwrap().shell_kind = crate::tiling::ShellKind::Desktop
            }),
        ),
        (
            "tool",
            Box::new(|w: &mut FreshWindow| w.facts.as_mut().unwrap().tool_window = true),
        ),
        (
            "owned-dialog",
            Box::new(|w: &mut FreshWindow| w.facts.as_mut().unwrap().owned = true),
        ),
        (
            "dialog",
            Box::new(|w: &mut FreshWindow| w.facts.as_mut().unwrap().dialog = true),
        ),
        (
            "no-activate",
            Box::new(|w: &mut FreshWindow| w.facts.as_mut().unwrap().no_activate = true),
        ),
        (
            "invisible",
            Box::new(|w: &mut FreshWindow| w.facts.as_mut().unwrap().visible = false),
        ),
        (
            "native-minimized",
            Box::new(|w: &mut FreshWindow| w.facts.as_mut().unwrap().minimized = true),
        ),
        (
            "maximized",
            Box::new(|w: &mut FreshWindow| w.facts.as_mut().unwrap().maximized = true),
        ),
        (
            "fullscreen",
            Box::new(|w: &mut FreshWindow| w.facts.as_mut().unwrap().captionless_fullscreen = true),
        ),
        ("iconic", Box::new(|w: &mut FreshWindow| w.iconic = true)),
        ("hidden", Box::new(|w: &mut FreshWindow| w.hidden = true)),
        ("unreadable", Box::new(|w: &mut FreshWindow| w.frame = None)),
        ("unproven", Box::new(|w: &mut FreshWindow| w.facts = None)),
        ("sticky", Box::new(|w: &mut FreshWindow| w.sticky = true)),
        (
            "floating",
            Box::new(|w: &mut FreshWindow| w.floating = true),
        ),
    ];
    for (name, diverge) in mutate {
        let rig = rig();
        let (mut diff, fresh, mut native) = converted(&rig);
        diverge(native.windows.get_mut("w1").expect("w1 live"));
        let mut reply = reply_shell(7, 1, &[(rig.out.as_str(), rig.ws.as_str())]);
        reply.outputs.push(output_row(&rig.out, &rig.ws, None));
        reply
            .windows
            .push(tiled_row(&rig.out, &rig.ws, "w1", rect(10, 10, 400, 300)));
        let (stats, members, views) = apply(&mut diff, &reply, &fresh, &mut native);
        assert_eq!(stats.geometry_writes, 0, "flag {name} wrote");
        assert!(
            stats.held >= 1 || stats.stopped_mid_apply,
            "flag {name} passed"
        );
        assert!(
            members.is_empty() && views.is_empty(),
            "flag {name} invented raw attempts"
        );
    }
}

#[test]
fn lifetime_tag_drift_stops_before_setters() {
    let rig = rig();
    let (mut diff, fresh, mut native) = converted(&rig);
    native.windows.get_mut("w1").unwrap().live_tag = Some("recycled-tag".to_owned());
    let mut reply = reply_shell(7, 1, &[(rig.out.as_str(), rig.ws.as_str())]);
    reply.outputs.push(output_row(&rig.out, &rig.ws, None));
    reply
        .windows
        .push(tiled_row(&rig.out, &rig.ws, "w1", rect(10, 10, 400, 300)));
    let (stats, _, _) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(stats.geometry_writes, 0);
    assert!(stats.stopped_mid_apply);
}

#[test]
fn gesture_watermark_generation_revision_fences() {
    let rig = rig();
    let (mut diff, fresh, mut native) = converted(&rig);
    native.gesture = true;
    let mut reply = reply_shell(7, 1, &[(rig.out.as_str(), rig.ws.as_str())]);
    reply.outputs.push(output_row(&rig.out, &rig.ws, None));
    reply
        .windows
        .push(tiled_row(&rig.out, &rig.ws, "w1", rect(10, 10, 400, 300)));
    let (stats, _, _) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(stats.geometry_writes, 0);
    assert!(stats.stopped_mid_apply);

    let (mut diff, fresh, mut native) = converted(&rig);
    diff.gate.current_obs = 8;
    let reply = reply_shell(7, 1, &[(rig.out.as_str(), rig.ws.as_str())]);
    let (stats, _, _) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(stats.geometry_writes, 0);
    assert!(stats.stopped_mid_apply);

    let (mut diff, fresh, mut native) = converted(&rig);
    diff.gate
        .note_applied(&reply_shell(7, 3, &[(rig.out.as_str(), rig.ws.as_str())]));
    for rev in [2, 3] {
        let stale = reply_shell(7, rev, &[(rig.out.as_str(), rig.ws.as_str())]);
        let (stats, _, _) = apply(&mut diff, &stale, &fresh, &mut native);
        assert!(stats.stopped_mid_apply, "rev {rev} authorized");
    }

    let (mut diff, fresh, mut native) = converted(&rig);
    let mut foreign = reply_shell(7, 4, &[(rig.out.as_str(), rig.ws.as_str())]);
    foreign.core_generation = "gen-9".to_owned();
    let (stats, _, _) = apply(&mut diff, &foreign, &fresh, &mut native);
    assert!(stats.stopped_mid_apply);
}

#[test]
fn racing_invalidation_stops_before_any_write() {
    let rig = rig();
    let (mut diff, fresh, mut native) = converted(&rig);
    native.pending_invalidation = true;
    let mut reply = reply_shell(7, 1, &[(rig.out.as_str(), rig.ws.as_str())]);
    reply.outputs.push(output_row(&rig.out, &rig.ws, None));
    reply
        .windows
        .push(tiled_row(&rig.out, &rig.ws, "w1", rect(10, 10, 400, 300)));
    let (stats, _, _) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(stats.geometry_writes, 0);
    assert!(stats.stopped_mid_apply);
}
