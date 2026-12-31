//! Cursor-hit resolution, migration and refill, float placement, view proof, and the core frame loop.

use super::*;

// --- stage 4b cursor hit: native hit plus exact managed binding ---

/// Scripted owner step for hit fixtures: child 5001 belongs to frame
/// 1001, owned dialog 7001 belongs to owner 1002, everything else is
/// top-level (0) like the production parent/owner fallback on unknown
/// handles.
fn hit_step(hwnd: u64) -> u64 {
    match hwnd {
        5001 => 1001,
        7001 => 1002,
        _ => 0,
    }
}

#[test]
fn cursor_hit_resolves_exact_managed_binding() {
    let rig = rig();
    let inputs = rig.state.inputs();
    let bound = |hwnd: u64| {
        resolve_cursor_hit(
            hwnd,
            &rig.observed,
            &rig.retained,
            inputs.member_tokens,
            &hit_step,
        )
    };
    let name = |hit: Option<WindowId>| hit.map(|id| id.0);
    assert_eq!(name(bound(1001)), Some("w1".to_owned()));
    assert_eq!(name(bound(1002)), Some("w2".to_owned()));
    // Child and owned-dialog hits walk to the managed frame/owner.
    assert_eq!(name(bound(5001)), Some("w1".to_owned()));
    assert_eq!(name(bound(7001)), Some("w2".to_owned()));
    // Foreign pixels, zero, and unbounded chains never bind.
    assert_eq!(bound(9999), None);
    assert_eq!(bound(0), None);
}

#[test]
fn cursor_hit_rejects_recycled_and_unbound_identities() {
    let rig = rig();
    let inputs = rig.state.inputs();
    // Recycled HWND (same number, new lifetime): the stored token no
    // longer matches, so the hit binds to nothing.
    let mut recycled = rig.observed.clone();
    recycled[0].token = "w1-recycled".to_owned();
    assert_eq!(
        resolve_cursor_hit(
            1001,
            &recycled,
            &rig.retained,
            inputs.member_tokens,
            &hit_step
        ),
        None
    );
    // A never-member observed window is not a managed lifetime either.
    let foreign_key = win_key(9999, 2999, "proc-9");
    let mut foreign = rig.observed.clone();
    foreign.push(observed_window(
        &foreign_key,
        "w9",
        rect(0, 0, 100, 100),
        plain_facts(),
    ));
    assert_eq!(
        resolve_cursor_hit(
            9999,
            &foreign,
            &rig.retained,
            inputs.member_tokens,
            &hit_step
        ),
        None
    );
}

#[test]
fn capture_carries_cursor_hit_with_its_cursor() {
    let rig = rig();
    // Native hit on a managed frame resolves to the bound lifetime and
    // rides the sequencer envelope unchanged.
    let mut inputs = rig.state.inputs();
    inputs.cursor = Some((10, 10));
    inputs.hit_hwnd = Some(1001);
    let captured = capture_world(
        &inputs,
        Some(&rig.observed),
        &rig.retained,
        &rig.areas,
        1001,
    );
    assert_eq!(
        captured.cursor_hit.as_ref().map(|id| id.0.as_str()),
        Some("w1")
    );
    let mut seq = WorldSequencer::bootstrap(ADAPTER, GENERATION).expect("bootstrap");
    let report = seq.assemble(&captured, 7, None, None, 0, None);
    assert_eq!(
        report.cursor_hit.as_ref().map(|id| id.0.as_str()),
        Some("w1")
    );
    // A hit without its cursor never travels (game lane, unreadable).
    let mut inputs = rig.state.inputs();
    inputs.cursor = None;
    inputs.hit_hwnd = Some(1001);
    let captured = capture_world(
        &inputs,
        Some(&rig.observed),
        &rig.retained,
        &rig.areas,
        1001,
    );
    assert_eq!(captured.cursor_hit, None);
    // A foreign hit resolves to nothing even with a cursor.
    let mut inputs = rig.state.inputs();
    inputs.cursor = Some((10, 10));
    inputs.hit_hwnd = Some(9999);
    let captured = capture_world(
        &inputs,
        Some(&rig.observed),
        &rig.retained,
        &rig.areas,
        1001,
    );
    assert_eq!(captured.cursor_hit, None);
}

#[test]
fn migration_partial_holds_then_completes_with_refill() {
    let rig = rig();
    let ws_target = "ws2".to_owned();
    let (mut diff, fresh, mut native) = converted(&rig);
    native.throw_membership.insert("w2".to_owned());
    native.views.insert(rig.out.clone(), rig.ws.clone());
    let mig = "op-mig";
    let mut reply = reply_shell(
        7,
        1,
        &[
            (rig.out.as_str(), rig.ws.as_str()),
            (rig.out.as_str(), ws_target.as_str()),
        ],
    );
    for token in ["w1", "w2"] {
        reply.windows.push(WindowDesire {
            lifetime: WindowId(token.to_owned()),
            output: OutputId(rig.out.clone()),
            workspace: ws_target.clone(),
            allocation: None,
            effective_frame: None,
            frame_authority: Auth::Untouched,
            membership_authority: Auth::Controlled,
            floating: false,
            float_origin: None,
            frame_operation: None,
            command_seq: None,
            visibility: None,
            visibility_authority: Auth::Untouched,
            state: Vec::new(),
        });
    }
    reply.transfers.push(TransferTargetV4 {
        operation_id: mig.to_owned(),
        kind: TransferKind::Migration,
        target_output: OutputId(rig.out.clone()),
        target_workspace: ws_target.clone(),
        follow: false,
        held: false,
        command_seq: None,
        parent: None,
        detached_destination: None,
    });
    reply.transfers.push(TransferTargetV4 {
        operation_id: format!("{mig}-refill"),
        kind: TransferKind::View,
        target_output: OutputId(rig.out.clone()),
        target_workspace: rig.ws.clone(),
        follow: false,
        held: false,
        command_seq: None,
        parent: Some(mig.to_owned()),
        detached_destination: None,
    });
    let (stats, members, views) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(stats.membership_writes, 1);
    assert_eq!(stats.view_writes, 0);
    // Both members report raw attempts (never verdicts): w1 proves arrival
    // while the throwing member holds ambiguous. The target view waits for
    // full arrival.
    assert_eq!(members.len(), 2);
    let w1 = members
        .iter()
        .find(|a| a.window.0 == "w1")
        .expect("w1 attempt");
    assert_eq!(
        w1.disposition,
        MemberDisposition::Called(FrameSetter::Accepted)
    );
    assert_eq!(w1.post, Some(workspace_ref(&rig.out, &ws_target)));
    let w2 = members
        .iter()
        .find(|a| a.window.0 == "w2")
        .expect("w2 attempt");
    assert_eq!(w2.operation_id, mig);
    assert_eq!(
        w2.disposition,
        MemberDisposition::Called(FrameSetter::Threw)
    );
    assert!(views.is_empty());

    native.throw_membership.clear();
    native.windows.get_mut("w2").unwrap().workspace = ws_target.clone();
    let (stats, members, views) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(stats.membership_writes, 0);
    assert_eq!(stats.view_writes, 2);
    assert_eq!(
        native.views.get(&rig.out).map(String::as_str),
        Some(rig.ws.as_str())
    );
    // Both views report raw attempts: the migration target and the
    // paired refill. No verdict rides either row.
    assert!(members.is_empty());
    assert_eq!(views.len(), 2);
    assert!(views.iter().any(|v| v.operation_id == mig));
    assert!(
        views
            .iter()
            .any(|v| v.operation_id == format!("{mig}-refill"))
    );
}

#[test]
fn migration_held_refill_never_actuates() {
    let rig = rig();
    let ws_target = "ws2".to_owned();
    let (mut diff, fresh, mut native) = converted(&rig);
    for token in ["w1", "w2"] {
        native.windows.get_mut(token).unwrap().workspace = ws_target.clone();
    }
    native
        .views
        .insert(rig.out.clone(), "ws-elsewhere".to_owned());
    let mig = "op-mig-held-refill";
    let mut reply = reply_shell(
        7,
        1,
        &[
            (rig.out.as_str(), rig.ws.as_str()),
            (rig.out.as_str(), ws_target.as_str()),
        ],
    );
    for token in ["w1", "w2"] {
        reply.windows.push(WindowDesire {
            lifetime: WindowId(token.to_owned()),
            output: OutputId(rig.out.clone()),
            workspace: ws_target.clone(),
            allocation: None,
            effective_frame: None,
            frame_authority: Auth::Untouched,
            membership_authority: Auth::Controlled,
            floating: false,
            float_origin: None,
            frame_operation: None,
            command_seq: None,
            visibility: None,
            visibility_authority: Auth::Untouched,
            state: Vec::new(),
        });
    }
    reply.transfers.push(TransferTargetV4 {
        operation_id: mig.to_owned(),
        kind: TransferKind::Migration,
        target_output: OutputId(rig.out.clone()),
        target_workspace: ws_target.clone(),
        follow: false,
        held: false,
        command_seq: None,
        parent: None,
        detached_destination: None,
    });
    reply.transfers.push(TransferTargetV4 {
        operation_id: format!("{mig}-refill"),
        kind: TransferKind::View,
        target_output: OutputId(rig.out.clone()),
        target_workspace: rig.ws.clone(),
        follow: false,
        held: true,
        command_seq: None,
        parent: Some(mig.to_owned()),
        detached_destination: None,
    });
    let (_, _, _) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(
        native.views.get(&rig.out).map(String::as_str),
        Some(ws_target.as_str())
    );
}

#[test]
fn view_with_refill_suffix_but_no_parent_is_not_deferred() {
    // Refill pairing is the parent link, never the id suffix. A View named
    // like a refill with no Migration transfer dispatches in the generic
    // view pass instead of waiting on a migration that does not exist.
    let rig = rig();
    let ws_other = "ws-other".to_owned();
    let (mut diff, fresh, mut native) = converted(&rig);
    native.views.insert(rig.out.clone(), rig.ws.clone());
    let mut reply = reply_shell(
        7,
        1,
        &[
            (rig.out.as_str(), rig.ws.as_str()),
            (rig.out.as_str(), ws_other.as_str()),
        ],
    );
    reply
        .transfers
        .push(view_transfer("op-orphan-refill", &rig.out, &ws_other));
    let (stats, members, views) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(stats.view_writes, 1);
    assert!(members.is_empty());
    assert_eq!(views.len(), 1, "generic view pass dispatches: {views:?}");
    assert_eq!(views[0].operation_id, "op-orphan-refill");
    assert_eq!(
        native.views.get(&rig.out).map(String::as_str),
        Some(ws_other.as_str())
    );
}

#[test]
fn refill_with_parent_of_absent_migration_dispatches_normally() {
    // A parent that names no Migration transfer is not a deferral: the
    // View dispatches in the generic view pass exactly like a standalone
    // switch.
    let rig = rig();
    let ws_other = "ws-other".to_owned();
    let (mut diff, fresh, mut native) = converted(&rig);
    native.views.insert(rig.out.clone(), rig.ws.clone());
    let mut reply = reply_shell(
        7,
        1,
        &[
            (rig.out.as_str(), rig.ws.as_str()),
            (rig.out.as_str(), ws_other.as_str()),
        ],
    );
    let mut refill = view_transfer("op-refill-orphan", &rig.out, &ws_other);
    refill.parent = Some("op-missing".to_owned());
    reply.transfers.push(refill);
    let (stats, members, views) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(stats.view_writes, 1);
    assert!(members.is_empty());
    assert_eq!(views.len(), 1, "generic view pass dispatches: {views:?}");
    assert_eq!(views[0].operation_id, "op-refill-orphan");
    assert_eq!(
        native.views.get(&rig.out).map(String::as_str),
        Some(ws_other.as_str())
    );
}

#[test]
fn held_scope_blocks_geometry() {
    let rig = rig();
    let (mut diff, fresh, mut native) = converted(&rig);
    let mut reply = reply_shell(7, 1, &[]);
    reply.scopes.push(ScopeStatus {
        scope: AuthorityScope::Workspace {
            output: OutputId(rig.out.clone()),
            workspace: WorkspaceId(rig.ws.clone()),
        },
        authority: Auth::Hold(CoreHold::GestureBarrier),
    });
    reply
        .windows
        .push(tiled_row(&rig.out, &rig.ws, "w1", rect(10, 10, 400, 300)));
    let (stats, _, _) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(stats.geometry_writes, 0);
    assert_eq!(stats.held, 1);
}

// --- float placements: raw attempts only, never verdicts ---

#[test]
fn float_token_places_once_fences_and_reports_raw_attempt() {
    use tiler_core::world_report::FrameAttempt;
    let rig = rig();
    // Baseline live frame for the prewrite/readback oracles below.
    let baseline = rect(0, 0, 800, 600);
    // A successful placement writes once and reports the mechanical facts
    // with exact operation correlation: no outcome verdict is emitted, and
    // the token plus core observation decide.
    let (mut diff, fresh, mut native) = converted(&rig);
    native.windows.get_mut("w1").unwrap().floating = true;
    let mut reply = reply_shell(7, 1, &[(rig.out.as_str(), rig.ws.as_str())]);
    let mut row = tiled_row(&rig.out, &rig.ws, "w1", rect(10, 10, 400, 300));
    row.frame_authority = Auth::Untouched;
    row.frame_operation = Some("op-9".to_owned());
    reply.windows.push(row);
    let (stats, frames, members, views) =
        apply_frames(&mut diff, &reply, &fresh, &mut native, 1000);
    assert_eq!(stats.geometry_writes, 1);
    assert!(members.is_empty() && views.is_empty());
    assert_eq!(frames.len(), 1, "one raw attempt: {frames:?}");
    let attempt: &FrameAttempt = &frames[0];
    assert_eq!(attempt.window.0, "w1");
    assert_eq!(attempt.target, rect(10, 10, 400, 300));
    assert_eq!(attempt.disposition, FrameSetter::Accepted);
    assert_eq!(attempt.purpose.operation_id(), Some("op-9"));
    assert_eq!(attempt.purpose.prewrite(), Some(baseline));
    assert_eq!(attempt.readback, Some(rect(10, 10, 400, 300)));
    assert_eq!(attempt.attempt_ms, Some(1000));
    // Second dispatch of the same reply never replays: strictly
    // at-most-once transport while the core holds the retained target.
    let writes = native.frame_writes;
    let (stats, second_frames, second_members, second_views) =
        apply_frames(&mut diff, &reply, &fresh, &mut native, 1000);
    assert_eq!(native.frame_writes, writes);
    assert_eq!(stats.geometry_writes, 0);
    assert!(second_members.is_empty() && second_views.is_empty());
    assert!(second_frames.is_empty());

    // Live sticky with an explicit retained placement actuates exactly
    // like a float (restored half-snap lane): the `frame_operation` token
    // is the only authority. Fit-excluded still never takes float writes
    // and emits no attempt at all: the gate holds before any setter.
    {
        let (mut diff, fresh, mut native) = converted(&rig);
        native.windows.get_mut("w1").unwrap().floating = true;
        native.windows.get_mut("w1").unwrap().sticky = true;
        let mut reply = reply_shell(7, 1, &[(rig.out.as_str(), rig.ws.as_str())]);
        let mut row = tiled_row(&rig.out, &rig.ws, "w1", rect(10, 10, 400, 300));
        row.frame_authority = Auth::Untouched;
        row.frame_operation = Some("op-float-sticky".to_owned());
        reply.windows.push(row);
        let (stats, frames, members, views) =
            apply_frames(&mut diff, &reply, &fresh, &mut native, 1000);
        assert_eq!(stats.geometry_writes, 1, "sticky placement actuates");
        assert!(members.is_empty() && views.is_empty());
        assert_eq!(frames.len(), 1, "one raw attempt: {frames:?}");
        assert_eq!(frames[0].purpose.operation_id(), Some("op-float-sticky"));
        assert_eq!(frames[0].disposition, FrameSetter::Accepted);
    }
    // Clamp reports accepted-with-mismatch plus the readable preimage and
    // never repeats the setter; refusal, throw, and unreadable proof ride
    // the same raw lane with no verdict.
    let (mut diff, fresh, mut native) = converted(&rig);
    native.windows.get_mut("w1").unwrap().floating = true;
    native.clamp_frame.insert("w1".to_owned());
    let mut reply = reply_shell(7, 1, &[(rig.out.as_str(), rig.ws.as_str())]);
    let mut row = tiled_row(&rig.out, &rig.ws, "w1", rect(10, 10, 400, 300));
    row.frame_authority = Auth::Untouched;
    row.frame_operation = Some("op-float-clamp".to_owned());
    reply.windows.push(row);
    let (stats, first_frames, _, _) = apply_frames(&mut diff, &reply, &fresh, &mut native, 2000);
    assert_eq!(stats.geometry_writes, 1);
    assert_eq!(first_frames.len(), 1);
    assert_eq!(
        first_frames[0].purpose.operation_id(),
        Some("op-float-clamp")
    );
    assert_eq!(first_frames[0].disposition, FrameSetter::Accepted);
    assert_eq!(first_frames[0].purpose.prewrite(), Some(baseline));
    assert_eq!(first_frames[0].readback, Some(baseline));
    let writes = native.frame_writes;
    let (stats, second_frames, second_members, second_views) =
        apply_frames(&mut diff, &reply, &fresh, &mut native, 2000);
    assert_eq!(native.frame_writes, writes);
    assert_eq!(stats.geometry_writes, 0);
    assert!(second_members.is_empty() && second_views.is_empty());
    assert!(second_frames.is_empty());

    // Throw reports the ambiguous setter with the preimage and readback.
    let (mut diff, fresh, mut native) = converted(&rig);
    native.windows.get_mut("w1").unwrap().floating = true;
    native.throw_frame.insert("w1".to_owned());
    let mut reply = reply_shell(7, 1, &[(rig.out.as_str(), rig.ws.as_str())]);
    let mut row = tiled_row(&rig.out, &rig.ws, "w1", rect(10, 10, 400, 300));
    row.frame_authority = Auth::Untouched;
    row.frame_operation = Some("op-float-throw".to_owned());
    reply.windows.push(row);
    let (stats, first_frames, _, _) = apply_frames(&mut diff, &reply, &fresh, &mut native, 3000);
    assert_eq!(stats.geometry_writes, 0);
    assert_eq!(first_frames.len(), 1);
    assert_eq!(
        first_frames[0].purpose.operation_id(),
        Some("op-float-throw")
    );
    assert_eq!(first_frames[0].disposition, FrameSetter::Threw);
    assert_eq!(first_frames[0].purpose.prewrite(), Some(baseline));
    assert_eq!(first_frames[0].readback, Some(baseline));
    let writes = native.frame_writes;
    let (_, second_frames, second_members, second_views) =
        apply_frames(&mut diff, &reply, &fresh, &mut native, 3000);
    assert_eq!(native.frame_writes, writes);
    assert!(second_members.is_empty() && second_views.is_empty());
    assert!(second_frames.is_empty());
}

// --- view truthfulness ---

struct ViewProbe {
    inner: FakeNative,
    switches: usize,
    result: Option<Result<bool, ()>>,
    read_override: Option<Option<String>>,
}

impl NativeOps for ViewProbe {
    fn reveal_windows_batch(&mut self, tokens: &[&str]) -> Vec<Result<bool, BatchVisibilityError>> {
        vec![Err(BatchVisibilityError::Failed); tokens.len()]
    }
    fn hide_windows_batch(
        &mut self,
        items: &[HideBatchItem],
    ) -> Vec<Result<bool, BatchVisibilityError>> {
        vec![Err(BatchVisibilityError::Failed); items.len()]
    }
    fn read_window(&mut self, token: &str) -> Option<FreshWindow> {
        self.inner.read_window(token)
    }
    fn read_frame(&mut self, token: &str) -> Option<Rect> {
        self.inner.read_frame(token)
    }
    fn read_homing(&mut self, token: &str) -> Option<(String, String)> {
        self.inner.read_homing(token)
    }
    fn read_view(&mut self, output: &str) -> Option<String> {
        if let Some(over) = self.read_override.clone() {
            return over;
        }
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
        self.switches += 1;
        if let Some(result) = self.result {
            if result.is_ok() {
                let _ = self.inner.switch_view(output, logical);
            }
            return result;
        }
        self.inner.switch_view(output, logical)
    }
    fn focus_window(&mut self, token: &str) -> Result<bool, ()> {
        self.inner.focus_window(token)
    }
    fn read_cursor(&mut self) -> Option<(i32, i32)> {
        self.inner.read_cursor()
    }
    fn move_cursor(&mut self, x: i32, y: i32) -> Result<bool, ()> {
        self.inner.move_cursor(x, y)
    }
    fn poll_external_invalidation(&mut self) -> bool {
        self.inner.poll_external_invalidation()
    }
    fn foreground_state(&mut self) -> ForegroundState {
        self.inner.foreground_state()
    }
}

#[test]
fn view_ok_true_with_unreadable_proof_is_not_refused_proven() {
    let rig = rig();
    let (mut diff, fresh, native) = converted(&rig);
    let mut probe = ViewProbe {
        inner: native,
        switches: 0,
        result: Some(Ok(true)),
        read_override: Some(None),
    };
    probe.inner.views.insert(rig.out.clone(), rig.ws.clone());
    let mut reply = reply_shell(
        7,
        1,
        &[
            (rig.out.as_str(), rig.ws.as_str()),
            (rig.out.as_str(), "ws-target"),
        ],
    );
    reply
        .transfers
        .push(view_transfer("op-view-async", &rig.out, "ws-target"));
    let mut members = Vec::new();
    let mut views = Vec::new();
    let stats = apply_world_reply(
        &mut diff,
        &reply,
        &fresh,
        &mut probe,
        &mut Vec::new(),
        &mut members,
        &mut views,
        0,
    );
    assert_eq!(stats.view_writes, 0);
    // Accepted setter with unreadable proof reports raw facts (never a
    // verdict): the setter boolean is never proof, and an unreadable
    // post can never prove refusal. The core holds ambiguous.
    assert!(members.is_empty());
    assert_eq!(views.len(), 1);
    let got = &views[0];
    assert_eq!(got.operation_id, "op-view-async");
    assert_eq!(got.disposition, FrameSetter::Accepted);
    assert_eq!(got.post, None);
}

#[test]
fn view_ok_true_with_third_location_is_not_refused_proven() {
    let rig = rig();
    let (mut diff, fresh, native) = converted(&rig);
    let mut probe = ViewProbe {
        inner: native,
        switches: 0,
        result: Some(Ok(true)),
        read_override: Some(Some("ws-other".to_owned())),
    };
    probe.inner.views.insert(rig.out.clone(), rig.ws.clone());
    let mut reply = reply_shell(
        7,
        1,
        &[
            (rig.out.as_str(), rig.ws.as_str()),
            (rig.out.as_str(), "ws-target"),
        ],
    );
    reply
        .transfers
        .push(view_transfer("op-view-third", &rig.out, "ws-target"));
    let mut members = Vec::new();
    let mut views = Vec::new();
    let stats = apply_world_reply(
        &mut diff,
        &reply,
        &fresh,
        &mut probe,
        &mut Vec::new(),
        &mut members,
        &mut views,
        0,
    );
    assert_eq!(stats.view_writes, 0);
    // Accepted setter with third-location proof reports raw facts (never
    // a refusal verdict): the core derives supersession from the readable
    // post that is neither the target nor the baseline.
    assert!(members.is_empty());
    assert_eq!(views.len(), 1);
    let got = &views[0];
    assert_eq!(got.disposition, FrameSetter::Accepted);
    assert_eq!(got.post.as_deref(), Some("ws-other"));
    assert_ne!(got.post.as_deref(), Some("ws-target"));
}

#[test]
fn stale_reply_must_not_retire_ambiguous_view_fence() {
    let rig = rig();
    let (mut diff, mut fresh, native) = converted(&rig);
    fresh.views.insert(rig.out.clone(), rig.ws.clone());
    let mut probe = ViewProbe {
        inner: native,
        switches: 0,
        result: None,
        read_override: None,
    };
    probe.inner.views.insert(rig.out.clone(), rig.ws.clone());
    probe
        .inner
        .throw_view
        .insert(format!("{}/ws-target", rig.out));
    let op = "op-view-stale-prune";
    let mut reply = reply_shell(
        7,
        1,
        &[
            (rig.out.as_str(), rig.ws.as_str()),
            (rig.out.as_str(), "ws-target"),
        ],
    );
    reply
        .transfers
        .push(view_transfer(op, &rig.out, "ws-target"));
    let mut members = Vec::new();
    let mut views = Vec::new();
    let first_stats = apply_world_reply(
        &mut diff,
        &reply,
        &fresh,
        &mut probe,
        &mut Vec::new(),
        &mut members,
        &mut views,
        0,
    );
    assert_eq!(first_stats.held, 1);
    // The throwing switch reports one raw attempt; the spent phase fence
    // holds without repeating.
    assert!(members.is_empty());
    assert_eq!(views.len(), 1);
    assert_eq!(views[0].operation_id, op);
    assert_eq!(views[0].disposition, FrameSetter::Threw);
    assert_eq!(probe.switches, 1);
    assert!(diff.effects.is_view_spent(op));

    let mut stale = reply_shell(
        7,
        1,
        &[
            (rig.out.as_str(), rig.ws.as_str()),
            (rig.out.as_str(), "ws-target"),
        ],
    );
    stale.core_generation = "gen-stale".to_owned();
    let stale_stats = apply_world_reply(
        &mut diff,
        &stale,
        &fresh,
        &mut probe,
        &mut Vec::new(),
        &mut Vec::new(),
        &mut Vec::new(),
        0,
    );
    assert!(stale_stats.stopped_mid_apply);
    assert_eq!(probe.switches, 1);
    assert!(diff.effects.is_view_spent(op));

    let mut members = Vec::new();
    let mut views = Vec::new();
    let stats = apply_world_reply(
        &mut diff,
        &reply,
        &fresh,
        &mut probe,
        &mut Vec::new(),
        &mut members,
        &mut views,
        0,
    );
    assert_eq!(stats.held, 1);
    assert_eq!(probe.switches, 1);
    assert!(members.is_empty() && views.is_empty());
}

// --- core-owned frame loop: attempt -> report -> desire -> obeyed ---

/// Full clamp loop through the real core: a lying setter (accepted write,
/// mismatched readback) reports raw facts; the next desire holds the pair
/// and the seam obeys without another setter (never desired-as-proof); an
/// external observation change rearms and the write resumes.
#[test]
fn frame_loop_clamp_suppresses_and_rearms_end_to_end() {
    let mut rig = rig();
    let mut seq = WorldSequencer::bootstrap(ADAPTER, GENERATION).expect("bootstrap");
    let report = dispatch_obs(&mut seq, &rig, 1001, 1000);
    let reply = seq_deliver(&mut seq, &report);
    seq_ack(&mut seq, &reply);
    let (desired, first_auth) = tiled_desire(&reply, "w1");
    assert_eq!(first_auth, Auth::Controlled);

    // Tick 1 apply under the lying setter.
    let captured = capture_world(
        &rig.state.inputs(),
        Some(&rig.observed),
        &rig.retained,
        &rig.areas,
        1001,
    );
    let fresh =
        FreshHost::from_sources(&rig.state.inputs(), &rig.observed, &rig.retained, &captured);
    let mut native = FakeNative::seeded(&fresh);
    native.clamp_frame.insert("w1".to_owned());
    let mut diff = HostDiff::new(ADAPTER, GENERATION);
    diff.gate.current_obs = seq.current_obs();
    let mut attempts = Vec::new();
    let mut members = Vec::new();
    let mut views = Vec::new();
    let stats = apply_world_reply(
        &mut diff,
        &reply,
        &fresh,
        &mut native,
        &mut attempts,
        &mut members,
        &mut views,
        1000,
    );
    assert_eq!(stats.geometry_writes, 2);
    assert!(members.is_empty() && views.is_empty());
    assert_eq!(attempts.len(), 2);
    let lying = attempts
        .iter()
        .find(|attempt| attempt.window.0 == "w1")
        .expect("lying attempt rides");
    assert_eq!(lying.target, desired);
    assert_eq!(lying.disposition, FrameSetter::Accepted);
    assert!(lying.readback.is_some_and(|readback| readback != desired));
    for attempt in &attempts {
        seq.note_frame_attempt(attempt.clone());
    }
    assert_eq!(seq.pending_frames_len(), 2);
    diff.gate.note_applied(&reply);
    sync_observed_from_native(&mut rig, &native);

    // Tick 2: the attempt rides the report; the core holds the pair.
    seq.invalidate();
    let report = dispatch_obs(&mut seq, &rig, 1001, 2000);
    assert!(
        report.frames.iter().any(|attempt| attempt.window.0 == "w1"),
        "raw facts ride, got {:?}",
        report.frames
    );
    let reply2 = seq_deliver(&mut seq, &report);
    let (desired2, held_auth) = tiled_desire(&reply2, "w1");
    assert_eq!(desired2, desired);
    assert_eq!(held_auth, Auth::Hold(CoreHold::ConstraintClamp));
    seq_ack(&mut seq, &reply2);
    assert_eq!(seq.pending_frames_len(), 0);

    // Tick 2 apply obeys the hold: no setter, no new facts, still held.
    let captured = capture_world(
        &rig.state.inputs(),
        Some(&rig.observed),
        &rig.retained,
        &rig.areas,
        1001,
    );
    let fresh =
        FreshHost::from_sources(&rig.state.inputs(), &rig.observed, &rig.retained, &captured);
    diff.gate.current_obs = seq.current_obs();
    let writes = native.frame_writes;
    let mut attempts = Vec::new();
    let stats = apply_world_reply(
        &mut diff,
        &reply2,
        &fresh,
        &mut native,
        &mut attempts,
        &mut Vec::new(),
        &mut Vec::new(),
        2000,
    );
    assert_eq!(native.frame_writes, writes);
    assert_eq!(stats.geometry_writes, 0);
    assert!(attempts.is_empty());
    diff.gate.note_applied(&reply2);

    // Tick 3: an external observation change rearms; the write resumes.
    let moved = Rect {
        x: desired.x + 5,
        y: desired.y,
        w: desired.w,
        h: desired.h,
    };
    native.windows.get_mut("w1").expect("live").frame = Some(moved);
    sync_observed_from_native(&mut rig, &native);
    seq.invalidate();
    let report = dispatch_obs(&mut seq, &rig, 1001, 3000);
    let reply3 = seq_deliver(&mut seq, &report);
    assert_eq!(tiled_desire(&reply3, "w1").1, Auth::Controlled);
    seq_ack(&mut seq, &reply3);
    let captured = capture_world(
        &rig.state.inputs(),
        Some(&rig.observed),
        &rig.retained,
        &rig.areas,
        1001,
    );
    let fresh =
        FreshHost::from_sources(&rig.state.inputs(), &rig.observed, &rig.retained, &captured);
    diff.gate.current_obs = seq.current_obs();
    let mut attempts = Vec::new();
    let stats = apply_world_reply(
        &mut diff,
        &reply3,
        &fresh,
        &mut native,
        &mut attempts,
        &mut Vec::new(),
        &mut Vec::new(),
        3000,
    );
    assert_eq!(native.frame_writes, writes + 1);
    assert_eq!(stats.geometry_writes, 1);
    assert_eq!(attempts.len(), 1);
}

/// Full transient loop: a refused setter holds inside backoff with no
/// renewed facts (lost-ack redelivery cannot extend it) and retries after.
#[test]
fn frame_loop_transient_backoff_and_retry_end_to_end() {
    let mut rig = rig();
    let mut seq = WorldSequencer::bootstrap(ADAPTER, GENERATION).expect("bootstrap");
    let report = dispatch_obs(&mut seq, &rig, 1001, 1000);
    let reply = seq_deliver(&mut seq, &report);
    seq_ack(&mut seq, &reply);
    let (desired, _) = tiled_desire(&reply, "w1");

    let captured = capture_world(
        &rig.state.inputs(),
        Some(&rig.observed),
        &rig.retained,
        &rig.areas,
        1001,
    );
    let fresh =
        FreshHost::from_sources(&rig.state.inputs(), &rig.observed, &rig.retained, &captured);
    let mut native = FakeNative::seeded(&fresh);
    native.fail_frame.insert("w1".to_owned());
    let mut diff = HostDiff::new(ADAPTER, GENERATION);
    diff.gate.current_obs = seq.current_obs();
    let mut attempts = Vec::new();
    let stats = apply_world_reply(
        &mut diff,
        &reply,
        &fresh,
        &mut native,
        &mut attempts,
        &mut Vec::new(),
        &mut Vec::new(),
        1000,
    );
    assert_eq!(stats.geometry_writes, 1);
    assert_eq!(stats.held, 1);
    let refused = attempts
        .iter()
        .find(|attempt| attempt.window.0 == "w1")
        .expect("refusal rides");
    assert_eq!(refused.disposition, FrameSetter::Refused);
    assert_eq!(refused.target, desired);
    for attempt in &attempts {
        seq.note_frame_attempt(attempt.clone());
    }
    diff.gate.note_applied(&reply);
    sync_observed_from_native(&mut rig, &native);

    // Inside the 500ms backoff the desire holds and the seam emits no new
    // facts (nothing to renew the window).
    seq.invalidate();
    let report = dispatch_obs(&mut seq, &rig, 1001, 1100);
    let reply2 = seq_deliver(&mut seq, &report);
    assert_eq!(
        tiled_desire(&reply2, "w1"),
        (desired, Auth::Hold(CoreHold::ConstraintClamp))
    );
    seq_ack(&mut seq, &reply2);
    let captured = capture_world(
        &rig.state.inputs(),
        Some(&rig.observed),
        &rig.retained,
        &rig.areas,
        1001,
    );
    let fresh =
        FreshHost::from_sources(&rig.state.inputs(), &rig.observed, &rig.retained, &captured);
    diff.gate.current_obs = seq.current_obs();
    let writes = native.frame_writes;
    let mut attempts = Vec::new();
    apply_world_reply(
        &mut diff,
        &reply2,
        &fresh,
        &mut native,
        &mut attempts,
        &mut Vec::new(),
        &mut Vec::new(),
        1100,
    );
    assert_eq!(native.frame_writes, writes);
    assert!(attempts.is_empty());
    diff.gate.note_applied(&reply2);

    // Past the backoff the adapter retries the setter.
    seq.invalidate();
    let report = dispatch_obs(&mut seq, &rig, 1001, 2000);
    let reply3 = seq_deliver(&mut seq, &report);
    assert_eq!(tiled_desire(&reply3, "w1").1, Auth::Controlled);
    seq_ack(&mut seq, &reply3);
    let captured = capture_world(
        &rig.state.inputs(),
        Some(&rig.observed),
        &rig.retained,
        &rig.areas,
        1001,
    );
    let fresh =
        FreshHost::from_sources(&rig.state.inputs(), &rig.observed, &rig.retained, &captured);
    diff.gate.current_obs = seq.current_obs();
    let mut attempts = Vec::new();
    let tick3_stats = apply_world_reply(
        &mut diff,
        &reply3,
        &fresh,
        &mut native,
        &mut attempts,
        &mut Vec::new(),
        &mut Vec::new(),
        2000,
    );
    // The refused setter retries (a failed write never counts as a frame
    // write, so the new stamped attempt is the retry proof).
    assert_eq!(tick3_stats.held, 1);
    assert_eq!(attempts.len(), 1);
    assert_eq!(attempts[0].attempt_ms, Some(2000));
    assert_eq!(attempts[0].disposition, FrameSetter::Refused);
}

/// DPI invalidation loop: a write whose basis flips under the call never
/// becomes a stable clamp; the next desire stays controlled for retry.
#[test]
fn frame_loop_dpi_change_never_clamps() {
    let mut rig = rig();
    let mut seq = WorldSequencer::bootstrap(ADAPTER, GENERATION).expect("bootstrap");
    let report = dispatch_obs(&mut seq, &rig, 1001, 1000);
    let reply = seq_deliver(&mut seq, &report);
    seq_ack(&mut seq, &reply);
    let (desired, _) = tiled_desire(&reply, "w1");

    let captured = capture_world(
        &rig.state.inputs(),
        Some(&rig.observed),
        &rig.retained,
        &rig.areas,
        1001,
    );
    let fresh =
        FreshHost::from_sources(&rig.state.inputs(), &rig.observed, &rig.retained, &captured);
    let mut native = FakeNative::seeded(&fresh);
    native.clamp_frame.insert("w1".to_owned());
    native.dpi.insert("w1".to_owned(), 96);
    native.dpi_flip.insert("w1".to_owned());
    let mut diff = HostDiff::new(ADAPTER, GENERATION);
    diff.gate.current_obs = seq.current_obs();
    let mut attempts = Vec::new();
    apply_world_reply(
        &mut diff,
        &reply,
        &fresh,
        &mut native,
        &mut attempts,
        &mut Vec::new(),
        &mut Vec::new(),
        1000,
    );
    let flipped = attempts
        .iter()
        .find(|attempt| attempt.window.0 == "w1")
        .expect("flipped attempt rides");
    assert_eq!(flipped.dpi_before, Some(96));
    assert_eq!(flipped.dpi_after, Some(120));
    for attempt in &attempts {
        seq.note_frame_attempt(attempt.clone());
    }
    diff.gate.note_applied(&reply);
    sync_observed_from_native(&mut rig, &native);

    seq.invalidate();
    let report = dispatch_obs(&mut seq, &rig, 1001, 2000);
    let reply2 = seq_deliver(&mut seq, &report);
    assert_eq!(tiled_desire(&reply2, "w1"), (desired, Auth::Controlled));
}
