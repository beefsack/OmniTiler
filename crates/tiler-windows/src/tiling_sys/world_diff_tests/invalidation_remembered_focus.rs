//! Mid-apply invalidation stops and remembered-focus nonactivating dispatch.

use super::*;

/// Racing native input that lands mid-apply: the first setter succeeds,
/// the invalidation fires, and the second unsafe setter never runs.
struct InvalidateAfterWrites {
    inner: FakeNative,
    remaining: usize,
}

impl NativeOps for InvalidateAfterWrites {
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
        let result = self.inner.write_frame(token, rect);
        if result == Ok(true) && self.remaining > 0 {
            self.remaining -= 1;
            if self.remaining == 0 {
                self.inner.pending_invalidation = true;
            }
        }
        result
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
fn invalidation_stops_after_first_write() {
    let rig = rig();
    let (mut diff, fresh, native) = converted(&rig);
    let mut probe = InvalidateAfterWrites {
        inner: native,
        remaining: 1,
    };
    let mut reply = reply_shell(7, 1, &[(rig.out.as_str(), rig.ws.as_str())]);
    reply.outputs.push(output_row(&rig.out, &rig.ws, None));
    reply
        .windows
        .push(tiled_row(&rig.out, &rig.ws, "w1", rect(10, 10, 400, 300)));
    reply
        .windows
        .push(tiled_row(&rig.out, &rig.ws, "w2", rect(0, 610, 700, 300)));
    let stats = apply_world_reply(
        &mut diff,
        &reply,
        &fresh,
        &mut probe,
        &mut Vec::new(),
        &mut Vec::new(),
        &mut Vec::new(),
        0,
    );
    assert_eq!(stats.geometry_writes, 1);
    assert!(stats.stopped_mid_apply);
    assert!(stats.partial);
    assert_eq!(diff.gate.current_obs, 8);
}

/// Same-pass view switch arming a pending external invalidation: the
/// switch actuates, then the trailing focus effect holds stale without
/// dispatch and without being marked spent.
///
/// HONEST DIAGNOSTIC OF THE CURRENT BLOCKER. This test pins the failure
/// mode behind the live return-focus blocker (the switch's own SHOW/HIDE
/// WinEvent queue surfaces as a same-pass external invalidation, so the
/// remembered-focus request the core emits for a workspace return never
/// reaches the setter). It passes by asserting the hold exactly. Do not
/// read it as approval of the outcome: a retry or re-issue policy needs
/// a separate product decision, and at-most-once semantics stay unchanged.
/// In particular this FakeNative consumes the pending flag on poll while
/// the production probe (`hook_edges_pending`) is non-consuming: see
/// `nonconsuming_pending_stops_until_drained` for the production-contract
/// shape, where no same-pass retry can succeed and only drain-before-apply
/// ordering restores progress.
struct InvalidateAfterViewSwitch {
    inner: FakeNative,
}

impl NativeOps for InvalidateAfterViewSwitch {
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
        let result = self.inner.switch_view(output, logical);
        if result == Ok(true) {
            self.inner.pending_invalidation = true;
        }
        result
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
fn same_pass_view_invalidation_holds_focus_stale_without_consuming_request() {
    // Honest blocker regression: the switch's own SHOW/HIDE edges surface
    // as a same-pass external invalidation, so the trailing remembered-
    // focus effect holds stale without dispatch and without being marked
    // spent. No exemption is applied here: a proven-causality distinction
    // is not available at this gate, `LiveNative::focus_window` would
    // refuse on a pending queue anyway and burn the one-shot effect, and
    // proof of a shown view does not prove the edges are self-caused.
    let (rig, mut diff, fresh, native) = view_return_base();
    let mut probe = InvalidateAfterViewSwitch { inner: native };
    let reply = view_return_reply(&rig);
    let stats = apply_world_reply(
        &mut diff,
        &reply,
        &fresh,
        &mut probe,
        &mut Vec::new(),
        &mut Vec::new(),
        &mut Vec::new(),
        0,
    );
    // The switch itself actuated; the trailing focus never dispatched.
    assert_eq!(stats.view_writes, 1);
    assert_eq!(stats.effects, 0);
    assert!(!probe.inner.is_foreground("w1"));
    assert!(stats.stopped_mid_apply);
    assert!(stats.partial);
    assert_eq!(stats.focus_dispatch.len(), 1);
    let row = &stats.focus_dispatch[0];
    assert_eq!(row.id, "fx-9");
    assert_eq!(row.target, "w1");
    assert!(!row.dispatched);
    assert_eq!(row.setter, "skipped");
    assert!(!row.foreground);
    assert_eq!(row.hold, Some("stale"));
    // The effect was dropped without being marked spent: re-marking
    // succeeds because apply never consumed it. Production carries
    // one-shot effects on one reply only, so nothing retries it there.
    assert!(diff.effects.mark_focus_spent("fx-9"));
}

/// Production-contract pending probe: unlike `FakeNative` (which consumes
/// the flag on poll), the production probe (`hook_edges_pending`) is
/// non-consuming, and `LiveNative::focus_window` additionally refuses while
/// any edge waits. This wrapper models that contract: a pending flag
/// persists across polls, so no same-pass re-poll can clear it and only an
/// explicit drain (the loop's `drain_hook_edges` before apply) restores
/// progress.
struct ProdContractNative {
    inner: FakeNative,
}

impl NativeOps for ProdContractNative {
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
        self.inner.pending_invalidation
    }
    fn foreground_state(&mut self) -> ForegroundState {
        self.inner.foreground_state()
    }
}

impl ProdContractNative {
    /// Explicit queue drain: the only modeled way pending edges clear,
    /// matching the loop's `drain_hook_edges` before apply.
    fn drain_pending(&mut self) {
        self.inner.pending_invalidation = false;
    }
}

#[test]
fn nonconsuming_pending_stops_until_drained() {
    // Production contract: pending edges do not clear on poll, so with
    // edges waiting at pass entry the view switch never dispatches and
    // the trailing focus never runs; re-applying without a drain stops
    // the same way (no same-pass retry can succeed). After an explicit
    // drain (the loop order: drain before apply) the same reply actuates
    // the view and dispatches the remembered focus through the normal
    // live-reveal path with the effect spent exactly once.
    let (rig, mut diff, fresh, mut native) = view_return_base();
    native.pending_invalidation = true;
    // A real switch always has an entry foreground; the offline seed
    // leaves none, so plant one for the guard baseline.
    native.foreground = Some("w2".to_owned());
    let mut probe = ProdContractNative { inner: native };
    let reply = view_return_reply(&rig);
    let run =
        |diff: &mut HostDiff, fresh: &FreshHost, probe: &mut ProdContractNative| -> ApplyStats {
            apply_world_reply(
                diff,
                &reply,
                fresh,
                probe,
                &mut Vec::new(),
                &mut Vec::new(),
                &mut Vec::new(),
                0,
            )
        };
    // Leg 1: no drain. The pass stops at the view switch; the focus
    // effect never runs and stays unspent.
    let stats = run(&mut diff, &fresh, &mut probe);
    assert_eq!(stats.view_writes, 0);
    assert_eq!(stats.effects, 0);
    assert!(stats.stopped_mid_apply);
    assert!(stats.focus_dispatch.is_empty());
    assert!(diff.effects.mark_focus_spent("fx-9"));
    // Leg 2: still no drain, fresh gate. The persistent flag stops the
    // pass identically: polling again cannot clear production edges.
    let mut diff = diff_at(7);
    let stats = run(&mut diff, &fresh, &mut probe);
    assert_eq!(stats.view_writes, 0);
    assert_eq!(stats.effects, 0);
    assert!(stats.stopped_mid_apply);
    assert!(stats.focus_dispatch.is_empty());
    assert!(diff.effects.mark_focus_spent("fx-9"));
    // Leg 3: drained, fresh gate. Normal live-reveal path dispatches the
    // view and the remembered focus exactly once.
    probe.drain_pending();
    let mut diff = diff_at(7);
    let stats = run(&mut diff, &fresh, &mut probe);
    assert_eq!(stats.view_writes, 1);
    assert_eq!(stats.effects, 1);
    assert!(probe.inner.is_foreground("w1"));
    assert!(!stats.stopped_mid_apply);
    assert_eq!(stats.focus_dispatch.len(), 1);
    let row = &stats.focus_dispatch[0];
    assert!(row.dispatched);
    assert_eq!(row.setter, "accepted");
    assert!(row.foreground);
    assert_eq!(row.hold, None);
}

/// Pumped switch arms a queue edge; the nonactivating variant does not.
struct PumpedVsNonactivating {
    inner: FakeNative,
}

impl NativeOps for PumpedVsNonactivating {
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
        let result = self.inner.switch_view(output, logical);
        if result == Ok(true) {
            self.inner.pending_invalidation = true;
        }
        result
    }
    fn switch_view_nonactivating(&mut self, output: &str, logical: &str) -> Result<bool, ()> {
        self.inner.switch_view(output, logical)
    }
    fn foreground_state(&mut self) -> ForegroundState {
        self.inner.foreground_state()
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
}

/// Nonactivating switch moves native foreground to an unmanaged window.
struct ForeignDuringNonactivating {
    inner: FakeNative,
}

impl NativeOps for ForeignDuringNonactivating {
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
        let result = self.inner.switch_view(output, logical);
        if result == Ok(true) {
            self.inner.foreground = Some("foreign".to_owned());
        }
        result
    }
    fn foreground_state(&mut self) -> ForegroundState {
        self.inner.foreground_state()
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
}

#[test]
fn remembered_focus_pure_view_nonactivating_dispatches_without_queue() {
    // Desired: a remembered-focus pure-view switch takes the nonactivating
    // path (no pump, no queue), so the trailing focus dispatches even
    // though the legacy pumped path would hold the same reply stale.
    let (rig, mut diff, fresh, mut native) = view_return_base();
    native.foreground = Some("w2".to_owned());
    native.pending_invalidation = false;
    let mut probe = PumpedVsNonactivating { inner: native };
    let reply = view_return_reply(&rig);
    let stats = apply_world_reply(
        &mut diff,
        &reply,
        &fresh,
        &mut probe,
        &mut Vec::new(),
        &mut Vec::new(),
        &mut Vec::new(),
        0,
    );
    assert_eq!(stats.view_writes, 1);
    assert_eq!(stats.effects, 1);
    assert!(probe.inner.is_foreground("w1"));
    assert!(!stats.stopped_mid_apply);
    assert_eq!(stats.focus_dispatch.len(), 1);
    let row = &stats.focus_dispatch[0];
    assert!(row.dispatched);
    assert_eq!(row.setter, "accepted");
    assert!(row.foreground);
    assert_eq!(row.hold, None);
    assert!(!diff.effects.mark_focus_spent("fx-9"));
}

#[test]
fn remembered_focus_pure_view_foreign_foreground_vetoes_with_empty_queue() {
    // Desired: a genuine foreign foreground move during a pump-free switch
    // wins even with no callbacks delivered. The focus holds without
    // dispatch and without being marked spent.
    let (rig, mut diff, fresh, mut native) = view_return_base();
    native.foreground = Some("w2".to_owned());
    native.pending_invalidation = false;
    let mut probe = ForeignDuringNonactivating { inner: native };
    let reply = view_return_reply(&rig);
    let stats = apply_world_reply(
        &mut diff,
        &reply,
        &fresh,
        &mut probe,
        &mut Vec::new(),
        &mut Vec::new(),
        &mut Vec::new(),
        0,
    );
    assert_eq!(stats.view_writes, 1);
    assert_eq!(stats.effects, 0);
    assert!(!probe.inner.is_foreground("w1"));
    assert_eq!(stats.focus_dispatch.len(), 1);
    let row = &stats.focus_dispatch[0];
    assert!(!row.dispatched);
    assert_eq!(row.setter, "skipped");
    assert!(!row.foreground);
    assert_eq!(row.hold, Some("foreground-changed"));
    assert!(diff.effects.mark_focus_spent("fx-9"));
    assert!(!probe.inner.is_foreground("w1"));
}

/// Veto rows carry both foreground identities: the entry baseline (the
/// managed w2 member) versus the post-switch live read (the foreign
/// competitor). A later join against `member-admitted` rows (same
/// hwnd/pid/creation fields) tells a product-caused prior landing
/// (managed triple) from a genuine foreign competitor without logging
/// titles or content.
#[test]
fn remembered_focus_veto_carries_baseline_and_live_identity() {
    let (rig, mut diff, fresh, mut native) = view_return_base();
    native.foreground = Some("w2".to_owned());
    native.pending_invalidation = false;
    let mut probe = ForeignDuringNonactivating { inner: native };
    let reply = view_return_reply(&rig);
    let stats = apply_world_reply(
        &mut diff,
        &reply,
        &fresh,
        &mut probe,
        &mut Vec::new(),
        &mut Vec::new(),
        &mut Vec::new(),
        0,
    );
    assert_eq!(stats.view_writes, 1);
    assert_eq!(stats.effects, 0);
    assert_eq!(stats.focus_dispatch.len(), 1);
    let row = &stats.focus_dispatch[0];
    assert_eq!(row.hold, Some("foreground-changed"));
    let baseline = row.fg_baseline.as_deref().expect("veto baseline identity");
    let live = row.fg_live.as_deref().expect("veto live identity");
    // Baseline is the managed w2 member; live is the foreign competitor.
    assert!(
        baseline.contains("proc-2") && baseline.contains("2002"),
        "baseline joins managed w2: {baseline}"
    );
    assert!(
        live.contains("foreign") && !live.contains("proc-1") && !live.contains("proc-2"),
        "live joins no managed member: {live}"
    );
    assert_ne!(baseline, live);
}

/// Accepted setter whose async activation never lands: models an
/// `Ok(true)` focus call with no foreground change (stolen activation).
/// The adapter spends the one-shot on dispatch and the immediate read
/// proves nothing.
struct AcceptedNeverLands {
    inner: FakeNative,
}

impl NativeOps for AcceptedNeverLands {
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
        self.inner.switch_view(output, logical)
    }
    fn foreground_state(&mut self) -> ForegroundState {
        self.inner.foreground_state()
    }
    fn focus_window(&mut self, token: &str) -> Result<bool, ()> {
        let _ = token;
        Ok(true)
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
}

/// Blocker regression (no convergence fix yet): a dispatched-but-unproven
/// focus whose async landing never arrives stays lost. Leg 1 spends the
/// one-shot on an accepted setter with no immediate foreground; leg 2 is
/// the observation-only follow-up (the core mints no focus effects on
/// observations by design), so nothing can retry and the shown workspace
/// keeps the wrong focus. Genuine supersession must still win, so no
/// generic replay is applied here; convergence needs a causal
/// product-vs-competitor distinction first.
#[test]
fn remembered_focus_unproven_without_landing_loses_final_focus() {
    let (rig, mut diff, fresh, mut native) = view_return_base();
    native.foreground = Some("w2".to_owned());
    native.pending_invalidation = false;
    let mut probe = AcceptedNeverLands { inner: native };
    let reply = view_return_reply(&rig);
    let stats = apply_world_reply(
        &mut diff,
        &reply,
        &fresh,
        &mut probe,
        &mut Vec::new(),
        &mut Vec::new(),
        &mut Vec::new(),
        0,
    );
    assert_eq!(stats.view_writes, 1);
    assert_eq!(stats.effects, 0);
    assert_eq!(stats.focus_dispatch.len(), 1);
    let row = &stats.focus_dispatch[0];
    assert!(row.dispatched);
    assert_eq!(row.setter, "accepted");
    assert!(!row.foreground);
    assert_eq!(row.hold, Some("foreground-unproven"));
    // Guarded scope: only veto rows carry identities.
    assert!(row.fg_baseline.is_none() && row.fg_live.is_none());
    assert!(!diff.effects.mark_focus_spent("fx-9"));
    assert!(!probe.inner.is_foreground("w1"));
    // Observation-only follow-up: no minted effects, no retry possible.
    let mut diff2 = diff_at(7);
    let followup = reply_shell(7, 2, &[(rig.out.as_str(), rig.ws.as_str())]);
    let stats2 = apply_world_reply(
        &mut diff2,
        &followup,
        &fresh,
        &mut probe,
        &mut Vec::new(),
        &mut Vec::new(),
        &mut Vec::new(),
        0,
    );
    assert!(stats2.focus_dispatch.is_empty());
    assert_eq!(stats2.effects, 0);
    assert!(!probe.inner.is_foreground("w1"));
}

/// Late landing after an unproven setter: leg 1 accepts a focus for `w1`
/// that never lands (spent); leg 2 returns the view nonactivating while
/// the pending activation lands mid-switch on managed `w1`, and the
/// trailing focus targets `w2`. The foreground bracket excuses the exact
/// in-flight landing and dispatches the final focus, which proves at once.
#[test]
fn remembered_focus_managed_late_landing_proceeds_to_final_focus() {
    let (rig, mut diff, fresh, mut native) = view_return_base();
    native.foreground = Some("w2".to_owned());
    native.pending_invalidation = false;
    native.views.insert(rig.out.clone(), "ws-other".to_owned());
    let mut probe = AsyncFocusProbe {
        inner: native,
        land_setter: false,
        mid_switch_land: None,
        mutate: MidMutate::None,
        winevent: false,
    };
    let stats = apply_probe(
        &mut diff,
        &inflight_view_reply(&rig, 1, "op-v1", "fx-9", "w1"),
        &fresh,
        &mut probe,
    );
    assert_eq!(stats.view_writes, 1);
    assert_eq!(stats.effects, 0);
    assert_eq!(stats.focus_dispatch.len(), 1);
    let row = &stats.focus_dispatch[0];
    assert!(row.dispatched);
    assert_eq!(row.setter, "accepted");
    assert!(!row.foreground);
    assert_eq!(row.hold, Some("foreground-unproven"));
    assert!(!diff.effects.mark_focus_spent("fx-9"));
    // The accepted setter is remembered by exact identity plus lifetime.
    assert!(
        diff.in_flight
            .as_ref()
            .is_some_and(|flight| flight.token == "w1"),
        "in-flight remembers the unproven target"
    );
    // Between passes the user switches away; the pending activation is
    // still in flight and lands mid-switch on the next return.
    probe
        .inner
        .views
        .insert(rig.out.clone(), "ws-other".to_owned());
    probe.land_setter = true;
    probe.mid_switch_land = Some("w1".to_owned());
    let stats2 = apply_probe(
        &mut diff,
        &inflight_view_reply(&rig, 2, "op-v2", "fx-10", "w2"),
        &fresh,
        &mut probe,
    );
    assert_eq!(stats2.view_writes, 1);
    assert_eq!(stats2.effects, 1);
    assert_eq!(stats2.focus_dispatch.len(), 1);
    let row2 = &stats2.focus_dispatch[0];
    assert_eq!(row2.id, "fx-10");
    assert!(row2.dispatched);
    assert_eq!(row2.setter, "accepted");
    assert!(row2.foreground);
    assert_eq!(row2.hold, None);
    // Landing clears the in-flight; the final target proves at once.
    assert!(diff.in_flight.is_none());
    assert!(probe.inner.is_foreground("w2"));
}

/// Blocker regression (no convergence fix yet): a vetoed view-return
/// focus stays lost. Leg 1 switches the view but the trailing focus vetoes
/// on a changed foreground without spending; leg 2 is the observation-only
/// follow-up (the core mints no focus effects on observations by design),
/// so the shown workspace keeps the wrong focus with no retry. When the
/// veto saw a genuine foreign competitor this hold is correct; when it saw
/// a product-caused prior landing it is final-focus loss with identical
/// evidence. The new veto identity labels exist to tell the two apart
/// before any retry is attempted.
#[test]
fn remembered_focus_veto_without_retry_loses_final_focus() {
    let (rig, mut diff, fresh, mut native) = view_return_base();
    native.foreground = Some("w2".to_owned());
    native.pending_invalidation = false;
    let mut probe = ForeignDuringNonactivating { inner: native };
    let reply = view_return_reply(&rig);
    let stats = apply_world_reply(
        &mut diff,
        &reply,
        &fresh,
        &mut probe,
        &mut Vec::new(),
        &mut Vec::new(),
        &mut Vec::new(),
        0,
    );
    assert_eq!(stats.view_writes, 1);
    assert_eq!(stats.effects, 0);
    assert_eq!(probe.inner.views.get(&rig.out), Some(&rig.ws));
    assert!(!probe.inner.is_foreground("w1"));
    assert!(diff.effects.mark_focus_spent("fx-9"));
    // Observation-only follow-up: view already shown, no minted effects.
    let mut diff2 = diff_at(7);
    let followup = reply_shell(7, 2, &[(rig.out.as_str(), rig.ws.as_str())]);
    let stats2 = apply_world_reply(
        &mut diff2,
        &followup,
        &fresh,
        &mut probe,
        &mut Vec::new(),
        &mut Vec::new(),
        &mut Vec::new(),
        0,
    );
    assert!(stats2.focus_dispatch.is_empty());
    assert_eq!(stats2.effects, 0);
    assert_eq!(probe.inner.views.get(&rig.out), Some(&rig.ws));
    assert!(!probe.inner.is_foreground("w1"));
}

/// Zero-baseline foreground guard: verifiably no foreground at entry and
/// at dispatch proves nothing about the switch, so the focus holds unless
/// the target already holds foreground.
#[test]
fn remembered_focus_double_zero_foreground_fails_closed() {
    let (rig, mut diff, fresh, mut native) = view_return_base();
    native.foreground = None;
    native.pending_invalidation = false;
    let reply = view_return_reply(&rig);
    let stats = apply_world_reply(
        &mut diff,
        &reply,
        &fresh,
        &mut native,
        &mut Vec::new(),
        &mut Vec::new(),
        &mut Vec::new(),
        0,
    );
    assert_eq!(stats.view_writes, 1);
    assert_eq!(stats.effects, 0);
    assert_eq!(stats.focus_dispatch.len(), 1);
    let row = &stats.focus_dispatch[0];
    assert!(!row.dispatched);
    assert_eq!(row.hold, Some("foreground-changed"));
    assert!(diff.effects.mark_focus_spent("fx-9"));
}

/// Nonactivating view proof still required: a throwing nonactivating
/// switch proves nothing, so the trailing focus holds for the view
/// without dispatch and without spending.
#[test]
fn remembered_focus_nonactivating_failed_reveal_holds_for_view() {
    struct ThrowingNonactivating {
        inner: FakeNative,
    }
    impl NativeOps for ThrowingNonactivating {
        fn reveal_windows_batch(
            &mut self,
            tokens: &[&str],
        ) -> Vec<Result<bool, BatchVisibilityError>> {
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
        fn switch_view(&mut self, _o: &str, _l: &str) -> Result<bool, ()> {
            self.inner.switch_view(_o, _l)
        }
        fn switch_view_nonactivating(&mut self, _o: &str, _l: &str) -> Result<bool, ()> {
            Err(())
        }
        fn foreground_state(&mut self) -> ForegroundState {
            self.inner.foreground_state()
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
    }
    let (rig, mut diff, fresh, mut native) = view_return_base();
    native.foreground = Some("w2".to_owned());
    let mut probe = ThrowingNonactivating { inner: native };
    let reply = view_return_reply(&rig);
    let stats = apply_world_reply(
        &mut diff,
        &reply,
        &fresh,
        &mut probe,
        &mut Vec::new(),
        &mut Vec::new(),
        &mut Vec::new(),
        0,
    );
    assert_eq!(stats.view_writes, 0);
    assert_eq!(stats.effects, 0);
    assert_eq!(stats.focus_dispatch.len(), 1);
    let row = &stats.focus_dispatch[0];
    assert!(!row.dispatched);
    assert_eq!(row.hold, Some("view-not-shown"));
    assert!(diff.effects.mark_focus_spent("fx-9"));
}

/// Recycled HWND still stops: a live key drift fails the pre-setter fence
/// before any foreground guard, so the focus holds without dispatch and
/// without spending.
#[test]
fn remembered_focus_nonactivating_recycled_hwnd_stops() {
    let (rig, mut diff, fresh, mut native) = view_return_base();
    native.foreground = Some("w2".to_owned());
    if let Some(live) = native.windows.get_mut("w1") {
        live.key.hwnd = 9999;
    }
    let mut probe = PumpedVsNonactivating { inner: native };
    let reply = view_return_reply(&rig);
    let stats = apply_world_reply(
        &mut diff,
        &reply,
        &fresh,
        &mut probe,
        &mut Vec::new(),
        &mut Vec::new(),
        &mut Vec::new(),
        0,
    );
    assert_eq!(stats.view_writes, 1);
    assert_eq!(stats.effects, 0);
    assert_eq!(stats.focus_dispatch.len(), 1);
    let row = &stats.focus_dispatch[0];
    assert!(!row.dispatched);
    assert_eq!(row.hold, Some("pre-setter-stop"));
    assert!(stats.stopped_mid_apply);
    assert!(diff.effects.mark_focus_spent("fx-9"));
}

/// Refused focus setter still reports dispatched-but-unproven: the
/// foreground guard passes (no foreign move), the setter runs, the proof
/// fails, and the one-shot spends exactly once.
#[test]
fn remembered_focus_nonactivating_refused_focus_spends_once() {
    let (rig, mut diff, fresh, mut native) = view_return_base();
    native.foreground = Some("w2".to_owned());
    native.fail_focus.insert("w1".to_owned());
    let mut probe = PumpedVsNonactivating { inner: native };
    let reply = view_return_reply(&rig);
    let stats = apply_world_reply(
        &mut diff,
        &reply,
        &fresh,
        &mut probe,
        &mut Vec::new(),
        &mut Vec::new(),
        &mut Vec::new(),
        0,
    );
    assert_eq!(stats.view_writes, 1);
    assert_eq!(stats.effects, 0);
    assert_eq!(stats.focus_dispatch.len(), 1);
    let row = &stats.focus_dispatch[0];
    assert!(row.dispatched);
    assert_eq!(row.setter, "refused");
    assert!(!row.foreground);
    assert_eq!(row.hold, Some("foreground-unproven"));
    assert!(!diff.effects.mark_focus_spent("fx-9"));
}

/// Duplicate focus delivery never re-dispatches: the second pass holds
/// already-spent with no new view write.
#[test]
fn remembered_focus_nonactivating_duplicate_holds_spent() {
    let (rig, mut diff, fresh, mut native) = view_return_base();
    native.foreground = Some("w2".to_owned());
    let mut probe = PumpedVsNonactivating { inner: native };
    let reply = view_return_reply(&rig);
    let first = apply_world_reply(
        &mut diff,
        &reply,
        &fresh,
        &mut probe,
        &mut Vec::new(),
        &mut Vec::new(),
        &mut Vec::new(),
        0,
    );
    assert_eq!(first.effects, 1);
    let second = apply_world_reply(
        &mut diff,
        &reply,
        &fresh,
        &mut probe,
        &mut Vec::new(),
        &mut Vec::new(),
        &mut Vec::new(),
        0,
    );
    assert_eq!(second.view_writes, 0);
    assert_eq!(second.effects, 0);
    assert_eq!(second.focus_dispatch.len(), 1);
    let row = &second.focus_dispatch[0];
    assert!(!row.dispatched);
    assert_eq!(row.hold, Some("already-spent"));
}

/// Lane-counting switch: distinguishes pumped vs nonactivating view calls.
struct CountingViews {
    inner: FakeNative,
    pumped: usize,
    na: usize,
}

impl NativeOps for CountingViews {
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
        self.pumped += 1;
        self.inner.switch_view(output, logical)
    }
    fn switch_view_nonactivating(&mut self, output: &str, logical: &str) -> Result<bool, ()> {
        self.na += 1;
        self.inner.switch_view(output, logical)
    }
    fn foreground_state(&mut self) -> ForegroundState {
        self.inner.foreground_state()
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
}

#[test]
fn remembered_focus_unrelated_view_stays_pumped() {
    let (rig, mut diff, fresh, mut native) = view_return_base();
    native.foreground = Some("w2".to_owned());
    let out2 = format!("{}-2", rig.out);
    native.views.insert(out2.clone(), "ws-other2".to_owned());
    let mut probe = CountingViews {
        inner: native,
        pumped: 0,
        na: 0,
    };
    let mut reply = reply_shell(
        7,
        1,
        &[(rig.out.as_str(), rig.ws.as_str()), (out2.as_str(), "ws-x")],
    );
    reply
        .transfers
        .push(view_transfer("op-v", &rig.out, &rig.ws));
    reply.transfers.push(view_transfer("op-v2", &out2, "ws-x"));
    reply.focus_request = Some(focus_request("fx-9", "w1"));
    let stats = apply_world_reply(
        &mut diff,
        &reply,
        &fresh,
        &mut probe,
        &mut Vec::new(),
        &mut Vec::new(),
        &mut Vec::new(),
        0,
    );
    assert_eq!(stats.view_writes, 2);
    assert_eq!(probe.na, 1);
    assert_eq!(probe.pumped, 1);
    assert_eq!(stats.effects, 1);
    assert!(probe.inner.is_foreground("w1"));
}

#[test]
fn remembered_focus_recycled_same_token_foreground_vetoes() {
    struct RecycleLeaving {
        inner: FakeNative,
    }
    impl NativeOps for RecycleLeaving {
        fn reveal_windows_batch(
            &mut self,
            tokens: &[&str],
        ) -> Vec<Result<bool, BatchVisibilityError>> {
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
            let result = self.inner.switch_view(output, logical);
            if result == Ok(true)
                && let Some(live) = self.inner.windows.get_mut("w2")
            {
                live.key.pid = live.key.pid.wrapping_add(1);
                live.key.creation = format!("{}-recycled", live.key.creation);
            }
            result
        }
        fn foreground_state(&mut self) -> ForegroundState {
            self.inner.foreground_state()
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
    }
    let (rig, mut diff, fresh, mut native) = view_return_base();
    native.foreground = Some("w2".to_owned());
    let mut probe = RecycleLeaving { inner: native };
    let reply = view_return_reply(&rig);
    let stats = apply_world_reply(
        &mut diff,
        &reply,
        &fresh,
        &mut probe,
        &mut Vec::new(),
        &mut Vec::new(),
        &mut Vec::new(),
        0,
    );
    assert_eq!(stats.view_writes, 1);
    assert_eq!(stats.effects, 0);
    assert_eq!(stats.focus_dispatch.len(), 1);
    let row = &stats.focus_dispatch[0];
    assert!(!row.dispatched);
    assert_eq!(row.hold, Some("foreground-changed"));
    assert!(diff.effects.mark_focus_spent("fx-9"));
}

#[test]
fn remembered_focus_move_size_start_vetoes_with_empty_queue() {
    struct MoveSizeDuringSwitch {
        inner: FakeNative,
    }
    impl NativeOps for MoveSizeDuringSwitch {
        fn reveal_windows_batch(
            &mut self,
            tokens: &[&str],
        ) -> Vec<Result<bool, BatchVisibilityError>> {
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
            let result = self.inner.switch_view(output, logical);
            if result == Ok(true) {
                self.inner.move_size.insert("w1".to_owned());
            }
            result
        }
        fn foreground_state(&mut self) -> ForegroundState {
            self.inner.foreground_state()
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
    }
    let (rig, mut diff, fresh, mut native) = view_return_base();
    native.foreground = Some("w2".to_owned());
    let mut probe = MoveSizeDuringSwitch { inner: native };
    let reply = view_return_reply(&rig);
    let stats = apply_world_reply(
        &mut diff,
        &reply,
        &fresh,
        &mut probe,
        &mut Vec::new(),
        &mut Vec::new(),
        &mut Vec::new(),
        0,
    );
    assert_eq!(stats.view_writes, 1);
    assert_eq!(stats.effects, 0);
    assert_eq!(stats.focus_dispatch.len(), 1);
    let row = &stats.focus_dispatch[0];
    assert!(row.dispatched);
    assert_eq!(row.setter, "refused");
    assert!(!row.foreground);
    assert_eq!(row.hold, Some("foreground-unproven"));
    assert!(!diff.effects.mark_focus_spent("fx-9"));
}
