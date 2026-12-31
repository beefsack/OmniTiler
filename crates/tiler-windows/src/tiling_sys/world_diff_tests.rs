#![forbid(unsafe_code)]
//! Offline capture/sequencer/diff safety regressions (source-first).
//!
//! Every rig builds the real owner tables plus real per-tick products and
//! runs them through [`capture_world`](super::world_capture::capture_world)
//! and [`FreshHost::from_sources`](super::world_diff::FreshHost::from_sources).
//! Fixtures diverge only the live [`FakeNative`] facts per fence. Native
//! workspace creation/removal/binding shapes are intentionally absent: the logical
//! core owns workspaces outright, so there is nothing to actuate there.

use super::rmax03_adapter_tests::test_state;
use super::world_capture::{HiddenClaimRead, capture_world, resolve_cursor_hit};
use super::world_diff::{
    ApplyStats, BatchVisibilityError, FakeNative, ForegroundState, FreshHost, FreshWindow,
    GuiFocusState, HideBatchItem, HostDiff, IntentStorage, LogicalViewWrite, NativeOps,
    apply_world_reply,
};
use super::world_sequencer::{AckOutcome, DispatchError, WorldSequencer};
use super::{HiddenRecord, MonitorArea, ObservedWindow, PendingClosed, RetainedRow, TileLoop};
use crate::model::{ProcessIdentity, WindowClaimKind, WindowIdentity, WindowShowState};
use crate::native_guards::WindowKey;
use crate::tiling::{FrameInsets, ObservedTarget, WindowFacts};
use std::collections::BTreeMap;
use tiler_core::directional::{OutputId, WindowId, WindowSubject, WorkspaceId};
use tiler_core::geometry::Rect;
use tiler_core::intent_data::IntentData;
use tiler_core::world_engine::WorldOutcome;
use tiler_core::world_report::{
    AfterShown, AfterShownMember, AfterShownScope, AuthorityScope, BorderHideReasonV4,
    BorderPresentationV4, FocusDisposition, FocusNoCallReason, FocusRequest, FocusRequestCause,
    FrameSetter, HoldReason as CoreHold, IntentDesire, MemberDisposition, ScopeAuthority as Auth,
    ScopeStatus, StateProperty, StateTarget, TransferKind, TransferTargetV4, VisibilityDisposition,
    VisibilityReason, VisibilityTarget, WORLD_CONTRACT_VERSION, WindowDesire, WorkspaceRef,
    WorldCommand, WorldPresentationV4, WorldReplyV4, WorldReportV4,
};

pub(super) const ADAPTER: &str = "adapter-1";
pub(super) const GENERATION: &str = "gen-1";
pub(super) const DEV1: &str = "DEV1";
const EXE: &str = "C:\\Apps\\app.exe";

pub(super) fn rect(x: i32, y: i32, w: i32, h: i32) -> Rect {
    Rect { x, y, w, h }
}

pub(super) fn win_key(hwnd: u64, pid: u32, creation: &str) -> WindowKey {
    WindowKey {
        hwnd,
        pid,
        creation: creation.to_owned(),
    }
}

pub(super) fn plain_facts() -> WindowFacts {
    WindowFacts {
        visible: true,
        minimized: false,
        maximized: false,
        cloaked: false,
        elevated: false,
        shell_kind: crate::tiling::ShellKind::Clear,
        tool_window: false,
        owned: false,
        captionless_fullscreen: false,
        no_activate: false,
        topmost: false,
        dialog: false,
    }
}

pub(super) fn observed_window(
    key: &WindowKey,
    token: &str,
    vis: Rect,
    facts: WindowFacts,
) -> ObservedWindow {
    let outer = Rect {
        x: vis.x - 8,
        y: vis.y - 8,
        w: vis.w + 16,
        h: vis.h + 16,
    };
    ObservedWindow {
        hwnd: key.hwnd,
        token: token.to_owned(),
        outer,
        visible: vis,
        insets: FrameInsets::measure(outer, vis),
        identity: ObservedTarget {
            hwnd: key.hwnd,
            pid: key.pid,
            process_creation: key.creation.clone(),
            exe_path: EXE.to_owned(),
            user_sid: "S-1-5-21-1000".to_owned(),
            session_id: 1,
        },
        facts,
        member_tag: Some("member-tag-1".to_owned()),
    }
}

pub(super) fn process_identity(key: &WindowKey) -> ProcessIdentity {
    ProcessIdentity {
        pid: key.pid,
        process_creation: key.creation.clone(),
        user_sid: "S-1-5-21-1000".to_owned(),
        session_id: 1,
        exe_path: EXE.to_owned(),
    }
}

pub(super) fn admit(
    state: &mut TileLoop,
    key: &WindowKey,
    _dev: &str,
    _ws: &str,
    token: &str,
    _hidden: bool,
) {
    state.member_tokens.insert(key.clone(), token.to_owned());
    state
        .member_tags
        .insert(key.clone(), "member-tag-1".to_owned());
    state
        .member_identity
        .insert(key.clone(), process_identity(key));
}

fn one_area(dev: &str) -> Vec<MonitorArea> {
    vec![MonitorArea {
        device: dev.to_owned(),
        work: rect(0, 0, 1920, 1040),
        full: rect(0, 0, 1920, 1080),
        dpi: 96,
    }]
}

pub(super) struct Rig {
    pub(super) state: TileLoop,
    pub(super) observed: Vec<ObservedWindow>,
    pub(super) retained: Vec<RetainedRow>,
    pub(super) areas: Vec<MonitorArea>,
    pub(super) out: String,
    pub(super) ws: String,
}

pub(super) fn rig() -> Rig {
    let mut state = test_state();
    state.ensure_device(DEV1);
    let ws = "ws1".to_owned();
    let out = state.output_token(DEV1);
    let k1 = win_key(1001, 2001, "proc-1");
    let k2 = win_key(1002, 2002, "proc-2");
    admit(&mut state, &k1, DEV1, &ws, "w1", false);
    admit(&mut state, &k2, DEV1, &ws, "w2", false);
    // Proven receipts: both members home on the source view, so capture
    // proves observed workspaces and baselines are known (never ""). Tests
    // needing an unknown preimage construct their own FreshHost.
    for token in ["w1", "w2"] {
        state
            .applied_homing
            .insert(token.to_owned(), (out.clone(), ws.clone()));
        // Offline fixtures never run the native hint query; state the
        // successful empty result these fake HWNDs model so v4 capture
        // carries known-empty hints instead of an unperformed unknown.
        state.hint_logged.insert(
            token.to_owned(),
            tiler_core::size_hints::WindowSizeHints::none(),
        );
    }
    let observed = vec![
        observed_window(&k1, "w1", rect(0, 0, 800, 600), plain_facts()),
        observed_window(&k2, "w2", rect(0, 610, 800, 400), plain_facts()),
    ];
    Rig {
        state,
        observed,
        retained: Vec::new(),
        areas: one_area(DEV1),
        out,
        ws,
    }
}

fn diff_at(obs: u64) -> HostDiff {
    let mut diff = HostDiff::new(ADAPTER, GENERATION);
    diff.gate.current_obs = obs;
    diff
}

fn converted(rig: &Rig) -> (HostDiff, FreshHost, FakeNative) {
    let captured = capture_world(
        &rig.state.inputs(),
        Some(&rig.observed),
        &rig.retained,
        &rig.areas,
        1001,
    );
    assert!(captured.inventory_complete);
    let fresh =
        FreshHost::from_sources(&rig.state.inputs(), &rig.observed, &rig.retained, &captured);
    let native = FakeNative::seeded(&fresh);
    (diff_at(7), fresh, native)
}

fn reply_shell(obs: u64, rev: u64, scopes: &[(&str, &str)]) -> WorldReplyV4 {
    WorldReplyV4 {
        contract_version: WORLD_CONTRACT_VERSION,
        adapter_incarnation: ADAPTER.to_owned(),
        core_generation: GENERATION.to_owned(),
        request_id: "req-1".to_owned(),
        based_on_observation_seq: obs,
        state_revision: rev,
        ready: true,
        command_consumed: false,
        scopes: scopes
            .iter()
            .map(|(out, ws)| ScopeStatus {
                scope: AuthorityScope::Workspace {
                    output: OutputId((*out).to_owned()),
                    workspace: tiler_core::directional::WorkspaceId((*ws).to_owned()),
                },
                authority: Auth::Controlled,
            })
            .collect(),
        workspaces: Vec::new(),
        outputs: Vec::new(),
        windows: Vec::new(),
        transfers: Vec::new(),
        focus_request: None,
        drag_preview: None,
        gesture_settled: None,
        operation_settled: Vec::new(),
        native_creations: Vec::new(),
        warp_request: None,
        presentation: WorldPresentationV4 {
            foreground: String::new(),
            rev: 0,
            suspended_output: None,
            border: BorderPresentationV4 {
                visible: false,
                reason: Some(BorderHideReasonV4::NoTarget),
                subject: None,
                outsets: None,
                width: None,
                radius: None,
                witness: None,
            },
            underlay: tiler_core::world_presentation::PresentationUnderlay::default(),
            pager: Vec::new(),
        },
        intent_desired: Vec::new(),
        switch_settled: Vec::new(),
        diagnostics: Vec::new(),
    }
}

/// Logical workspace reference for exact raw-attempt assertions.
fn workspace_ref(out: &str, ws: &str) -> WorkspaceRef {
    WorkspaceRef::Logical {
        output: OutputId(out.to_owned()),
        workspace: WorkspaceId(ws.to_owned()),
    }
}

fn tiled_row(out: &str, ws: &str, token: &str, target: Rect) -> WindowDesire {
    WindowDesire {
        lifetime: WindowId(token.to_owned()),
        output: OutputId(out.to_owned()),
        workspace: ws.to_owned(),
        allocation: Some(target),
        effective_frame: Some(target),
        frame_authority: Auth::Controlled,
        membership_authority: Auth::Controlled,
        floating: false,
        float_origin: None,
        frame_operation: None,
        command_seq: None,
        visibility: None,
        visibility_authority: Auth::Untouched,
        state: Vec::new(),
    }
}

fn member_row(out: &str, ws: &str, token: &str) -> WindowDesire {
    WindowDesire {
        lifetime: WindowId(token.to_owned()),
        output: OutputId(out.to_owned()),
        workspace: ws.to_owned(),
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
    }
}

fn window_transfer(
    op: &str,
    win: &str,
    out: &str,
    ws: &str,
    held: bool,
    follow: bool,
) -> TransferTargetV4 {
    TransferTargetV4 {
        operation_id: op.to_owned(),
        kind: TransferKind::Window(WindowId(win.to_owned())),
        target_output: OutputId(out.to_owned()),
        target_workspace: ws.to_owned(),
        follow,
        held,
        command_seq: None,
        parent: None,
        detached_destination: None,
    }
}

fn view_transfer(op: &str, out: &str, ws: &str) -> TransferTargetV4 {
    TransferTargetV4 {
        operation_id: op.to_owned(),
        kind: TransferKind::View,
        target_output: OutputId(out.to_owned()),
        target_workspace: ws.to_owned(),
        follow: false,
        held: false,
        command_seq: None,
        parent: None,
        detached_destination: None,
    }
}

fn apply(
    diff: &mut HostDiff,
    reply: &WorldReplyV4,
    fresh: &FreshHost,
    native: &mut FakeNative,
) -> (
    ApplyStats,
    Vec<tiler_core::world_report::MemberAttempt>,
    Vec<LogicalViewWrite>,
) {
    let mut members = Vec::new();
    let mut views = Vec::new();
    let stats = apply_world_reply(
        diff,
        reply,
        fresh,
        native,
        &mut Vec::new(),
        &mut members,
        &mut views,
        0,
    );
    (stats, members, views)
}

/// Stats-only pass for rigs that wrap the offline stand-in behind another
/// `NativeOps` (async setters). Raw rows are drained from the diff.
fn apply_stats(
    diff: &mut HostDiff,
    reply: &WorldReplyV4,
    fresh: &FreshHost,
    native: &mut dyn NativeOps,
) -> ApplyStats {
    apply_world_reply(
        diff,
        reply,
        fresh,
        native,
        &mut Vec::new(),
        &mut Vec::new(),
        &mut Vec::new(),
        0,
    )
}

/// Diff helper that keeps the mechanical raw attempts: the seam-level
/// proof that writes report raw facts (never verdicts) for the core.
fn apply_frames(
    diff: &mut HostDiff,
    reply: &WorldReplyV4,
    fresh: &FreshHost,
    native: &mut FakeNative,
    attempt_ms: u64,
) -> (
    ApplyStats,
    Vec<tiler_core::world_report::FrameAttempt>,
    Vec<tiler_core::world_report::MemberAttempt>,
    Vec<LogicalViewWrite>,
) {
    let mut frames = Vec::new();
    let mut members = Vec::new();
    let mut views = Vec::new();
    let stats = apply_world_reply(
        diff,
        reply,
        fresh,
        native,
        &mut frames,
        &mut members,
        &mut views,
        attempt_ms,
    );
    (stats, frames, members, views)
}

fn fingerprint(state: &TileLoop) -> (usize, usize, usize, usize) {
    (
        state.pending_closed.len(),
        state.member_tokens.len(),
        state.member_tags.len(),
        state.member_identity.len(),
    )
}

/// Shared base for the same-pass view/focus stale-hold proofs: the
/// observation preimage hides the target while the live target reads
/// visible with the view shown. Asserts nothing about behavior on its own.
fn view_return_base() -> (Rig, HostDiff, FreshHost, FakeNative) {
    let rig = rig();
    let (diff, mut fresh, mut native) = converted(&rig);
    if let Some(base) = fresh.baseline.get_mut("w1") {
        base.hidden = true;
        base.frame = None;
    }
    if let Some(live) = native.windows.get_mut("w1") {
        live.hidden = false;
        live.iconic = false;
        live.frame = Some(rect(0, 0, 800, 600));
    }
    native.views.insert(rig.out.clone(), "ws-other".to_owned());
    (rig, diff, fresh, native)
}

fn view_return_reply(rig: &Rig) -> WorldReplyV4 {
    let mut reply = reply_shell(7, 1, &[(rig.out.as_str(), rig.ws.as_str())]);
    reply
        .transfers
        .push(view_transfer("op-v", &rig.out, &rig.ws));
    reply.focus_request = Some(focus_request("fx-9", "w1"));
    reply
}

/// Retained focus-request fixture for the v4 focus lane. The diff lane
/// consumes the request id, the exact target, and command correlation;
/// resolved scope labels are carried empty because these synthetic replies
/// never assert them.
fn focus_request(id: &str, target: &str) -> FocusRequest {
    FocusRequest {
        id: id.to_owned(),
        target: tiler_core::world_report::FocusTarget::Window(WindowId(target.to_owned())),
        issued_revision: 1,
        cause: FocusRequestCause::ExplicitCommand,
        output: OutputId(String::new()),
        workspace: String::new(),
        cmd_seq: Some(7),
        after_shown: None,
    }
}

/// Rig with the exact live view shown and the cursor readable: the
/// producer shape every warp pass needs before it may move anything.
fn warp_rig(rig: &Rig) -> (HostDiff, FreshHost, FakeNative) {
    let (diff, fresh, mut native) = converted(rig);
    native.views.insert(rig.out.clone(), rig.ws.clone());
    native.cursor = Some((10, 10));
    // Opt in: the declared actuator is present and the witness reads a
    // baseline generation. Every other rig stays fail-closed by default.
    native.warp_capable = true;
    native.pointer_activity = Some(1);
    (diff, fresh, native)
}

/// Production-faithful output row for the view tests below: the core
/// always publishes one row per screen, so the seam's output-hold gate
/// reads a real row (never a missing one).
fn output_row(
    out: &str,
    view: &str,
    hold: Option<CoreHold>,
) -> tiler_core::world_report::OutputDesire {
    tiler_core::world_report::OutputDesire {
        output: OutputId(out.to_owned()),
        logical_view: Some(view.to_owned()),
        tiling_mode: tiler_core::world_report::TilingMode::Floating,
        hold,
    }
}

/// Mid-switch setup for [`AsyncFocusProbe`]: plain landing versus
/// lifetime-hostile variants that must never qualify as in-flight.
#[derive(Debug, Default)]
enum MidMutate {
    #[default]
    None,
    /// Recycle w1 under its HWND (new creation plus new lifetime tag)
    /// before landing on it: same number, new lifetime.
    RecycleW1,
    /// Insert a same-PID new window w9 (different HWND and creation)
    /// before landing on it.
    SamePidNewW9,
}

/// Accepted-but-async focus plus scripted mid-switch landings: the
/// offline shape of real host ordering where a prior SetForegroundWindow
/// completes during a later nonactivating view switch.
struct AsyncFocusProbe {
    inner: FakeNative,
    /// Land accepted focus setters immediately when true; when false the
    /// setter reports accepted while foreground stays put (the async
    /// request is still in flight and is never retried here).
    land_setter: bool,
    /// Foreground token to land during the next nonactivating view
    /// switch (the prior async activation completing mid-switch).
    /// One-shot: consumed by the first switch that runs.
    mid_switch_land: Option<String>,
    mutate: MidMutate,
    /// Deliver the mid-switch landing through the real WinEvent sink as
    /// EVENT_SYSTEM_FOREGROUND before flipping the poll, so the landing
    /// exercises the actual hook plumbing and not a parallel seam.
    winevent: bool,
}

impl NativeOps for AsyncFocusProbe {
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
        use crate::ffi::WinEventSink as _;
        let result = self.inner.switch_view(output, logical);
        if result == Ok(true) {
            match self.mutate {
                MidMutate::None => {}
                MidMutate::RecycleW1 => {
                    if let Some(window) = self.inner.windows.get_mut("w1") {
                        window.key.creation = "proc-9".to_owned();
                        window.live_tag = Some("member-tag-9".to_owned());
                    }
                }
                MidMutate::SamePidNewW9 => {
                    if let Some(template) = self.inner.windows.get("w1").cloned() {
                        let mut w9 = template;
                        w9.key = win_key(1009, 2001, "proc-9");
                        w9.token = "w9".to_owned();
                        w9.live_tag = Some("member-tag-9".to_owned());
                        self.inner.windows.insert("w9".to_owned(), w9);
                    }
                }
            }
            if let Some(token) = self.mid_switch_land.take() {
                if self.winevent {
                    let hwnd = self
                        .inner
                        .windows
                        .get(&token)
                        .map(|window| window.key.hwnd)
                        .unwrap_or(1001);
                    super::observe::LoopEventSink.on_win_event(crate::ffi::WinEvent {
                        event: windows_sys::Win32::UI::WindowsAndMessaging::EVENT_SYSTEM_FOREGROUND,
                        hwnd,
                        id_object: 0,
                        thread: 7,
                        time: 9,
                    });
                }
                self.inner.foreground = Some(token);
            }
        }
        result
    }
    fn foreground_state(&mut self) -> ForegroundState {
        self.inner.foreground_state()
    }
    fn foreground_identity_of(&mut self, hwnd: u64) -> ForegroundState {
        self.inner.foreground_identity_of(hwnd)
    }
    fn gui_focus_of(&mut self, hwnd: u64) -> GuiFocusState {
        self.inner.gui_focus_of(hwnd)
    }
    fn focus_window(&mut self, token: &str) -> Result<bool, ()> {
        if self.land_setter {
            self.inner.focus_window(token)
        } else {
            Ok(true)
        }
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

/// View-switch plus remembered-focus reply with caller-chosen operation,
/// effect, and target ids: every rapid-switch leg needs a distinct view
/// operation so the at-most-once fence never mistakes a later leg for a
/// repeat of an earlier one.
fn inflight_view_reply(rig: &Rig, rev: u64, view_op: &str, fx: &str, target: &str) -> WorldReplyV4 {
    let mut reply = reply_shell(7, rev, &[(rig.out.as_str(), rig.ws.as_str())]);
    reply
        .transfers
        .push(view_transfer(view_op, &rig.out, &rig.ws));
    reply.focus_request = Some(focus_request(fx, target));
    reply
}

fn apply_probe(
    diff: &mut HostDiff,
    reply: &WorldReplyV4,
    fresh: &FreshHost,
    probe: &mut AsyncFocusProbe,
) -> ApplyStats {
    apply_world_reply(
        diff,
        reply,
        fresh,
        probe,
        &mut Vec::new(),
        &mut Vec::new(),
        &mut Vec::new(),
        0,
    )
}

/// Occupied -> occupied return rig: `w1` visible on `ws1` holding the
/// foreground, `w2` hidden on `ws2`. The reply selects `ws2` with an
/// explicit `fx-7` arrival focus effect for `w2`.
struct StagedRig {
    out: String,
    ws2: String,
    reply: WorldReplyV4,
}

fn staged_shapes() -> (Rig, FreshHost, FakeNative, StagedRig) {
    let rig = rig();
    let ws2 = "ws2".to_owned();
    let (diff_probe, fresh_base, _) = converted(&rig);
    let _ = diff_probe;
    let mut fresh = fresh_base;
    // Departure stays homed/visible; arrival starts hidden on the target.
    if let Some(base) = fresh.baseline.get_mut("w2") {
        base.workspace = ws2.clone();
        base.hidden = true;
        base.facts.as_mut().expect("arrival facts").visible = false;
    }
    fresh.views.insert(rig.out.clone(), rig.ws.clone());
    let mut native = FakeNative::seeded(&fresh);
    if let Some(live) = native.windows.get_mut("w2") {
        live.workspace = ws2.clone();
        live.hidden = true;
        live.facts.as_mut().expect("arrival facts").visible = false;
    }
    native.windows.get_mut("w1").expect("live w1").frame = Some(rect(0, 0, 800, 600));
    native.windows.get_mut("w2").expect("live w2").frame = Some(rect(0, 0, 800, 600));
    native.views.insert(rig.out.clone(), rig.ws.clone());
    native.foreground = Some("w1".to_owned());
    // Live screen affinity for the arrival bracket: the wire output token
    // is the scripted area device key in the offline seam.
    native.areas = vec![MonitorArea {
        device: rig.out.clone(),
        work: rect(0, 0, 1920, 1080),
        full: rect(0, 0, 1920, 1080),
        dpi: 96,
    }];
    let mut reply = reply_shell(
        7,
        1,
        &[
            (rig.out.as_str(), rig.ws.as_str()),
            (rig.out.as_str(), ws2.as_str()),
        ],
    );
    let mut departure = tiled_row(&rig.out, &rig.ws, "w1", rect(0, 0, 800, 600));
    departure.visibility = Some(VisibilityTarget {
        shown: false,
        revision: 1,
        fallback: false,
    });
    departure.visibility_authority = Auth::Controlled;
    reply.windows.push(departure);
    let mut arrival = tiled_row(&rig.out, &ws2, "w2", rect(0, 0, 800, 600));
    arrival.visibility = Some(VisibilityTarget {
        shown: true,
        revision: 1,
        fallback: false,
    });
    arrival.visibility_authority = Auth::Controlled;
    reply.windows.push(arrival);
    reply
        .transfers
        .push(view_transfer("op-view-9", &rig.out, &ws2));
    let mut request = focus_request("fx-7", "w2");
    request.after_shown = Some(AfterShown {
        op: "op-view-9".to_owned(),
        obs: 1,
        members: vec![AfterShownMember {
            win: WindowId("w2".to_owned()),
            out: OutputId(rig.out.clone()),
            ws: ws2.clone(),
        }],
        views: Vec::new(),
        selected: vec![AfterShownScope {
            out: OutputId(rig.out.clone()),
            ws: ws2.clone(),
        }],
        departing: vec![AfterShownScope {
            out: OutputId(rig.out.clone()),
            ws: rig.ws.clone(),
        }],
    });
    reply.focus_request = Some(request);
    let staged = StagedRig {
        out: rig.out.clone(),
        ws2,
        reply,
    };
    (rig, fresh, native, staged)
}

pub(super) fn seq_deliver(seq: &mut WorldSequencer, report: &WorldReportV4) -> WorldReplyV4 {
    match seq.deliver(report) {
        WorldOutcome::Accepted(reply) => reply,
        other => panic!("expected accepted, got {other:?}"),
    }
}

pub(super) fn seq_ack(seq: &mut WorldSequencer, reply: &WorldReplyV4) {
    match seq.ack(reply) {
        AckOutcome::Applied(_) => {}
        other => panic!("expected applied, got {other:?}"),
    }
}

pub(super) fn dispatch_obs(
    seq: &mut WorldSequencer,
    rig: &Rig,
    foreground: u64,
    ms: u64,
) -> WorldReportV4 {
    seq.try_dispatch(
        &rig.state.inputs(),
        Some(&rig.observed),
        &rig.retained,
        &rig.areas,
        foreground,
        ms,
        None,
        None,
    )
    .expect("dispatch")
}

/// Model truthful observation: the next capture reads what the native
/// desktop actually holds after the last apply pass.
pub(super) fn sync_observed_from_native(rig: &mut Rig, native: &FakeNative) {
    for window in &mut rig.observed {
        if let Some(entry) = native.windows.get(&window.token)
            && let Some(frame) = entry.frame
        {
            window.visible = frame;
            window.outer = Rect {
                x: frame.x - 8,
                y: frame.y - 8,
                w: frame.w + 16,
                h: frame.h + 16,
            };
            window.insets = crate::tiling::FrameInsets::measure(window.outer, frame);
        }
    }
}

pub(super) fn tiled_desire(reply: &WorldReplyV4, window: &str) -> (Rect, Auth) {
    let row = reply
        .windows
        .iter()
        .find(|row| row.lifetime.0 == window)
        .unwrap_or_else(|| panic!("no row for {window}"));
    (
        row.effective_frame.expect("tiled desire"),
        row.frame_authority,
    )
}

mod cursor_migration_frame_loop;
mod hidden_capture_fences;
mod iconic_async_state;
mod inflight_foreground;
mod invalidation_remembered_focus;
mod send_float_standalone;
mod staged_sticky_switch;
mod transfers_focus_warp;
