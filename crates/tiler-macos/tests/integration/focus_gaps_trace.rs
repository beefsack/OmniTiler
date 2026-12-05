#![forbid(unsafe_code)]

//! Native outer gaps, Tier-1 focus walk, and
//! change-only trace emissions (offline, portable).
//!
//! - Outer gaps: the adapter insets the visible work area by the shared
//!   outer margin (KDE/Windows 8/8 parity) before the core plans, so applied
//!   frames keep the edge margin with inner sibling spacing.
//! - Focus: repeated directional steps walk the row and retain at the exhausted
//!   edge (shared Tier-1 rule: no wrap, no workspace cycling). The refused
//!   edge reconciles its observation (Accepted envelope) while the command
//!   itself refuses typed operation-refused with no dispatch and no plan
//!   change; later steps still dispatch after the miss.
//! - Traces: republishing identical focus evidence stays ring-silent; only
//!   genuine changes emit.
//!
//! Fakes drive the runtime through the native surface: revision-fenced
//! topology contexts, membership-carrying scoped snapshots, owner-dispatched
//! focus. No live AX, no taps, no Spaces, no desktop effects.

use std::collections::BTreeMap;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::time::Duration;

use tiler_macos::config::ProbeModifier;
use tiler_macos::ffi::{DisplayRect, MainWakeSignal, NsDisplay, SlsDisplayRow};
use tiler_macos::input::cg_flag_bits;
use tiler_macos::input_match::TapKeyKind;
use tiler_macos::runtime::{
    AxCompletion, FocusCommand, FocusEvidence, ObservedWindow, Runtime, RuntimeConfig,
    RuntimeHandle, ScopedBackendSnapshot, ScopedWindowMeta, ShutdownOutcome, TopologyMode,
};
use tiler_macos::runtime_backend::{
    AxBackend, AxBackendFactory, InputSource, InputSourceFactory, RawKeyEvent,
};
use tiler_macos::topology;

const APP_A: u32 = 1001;
const FLUSH: Duration = Duration::from_secs(5);
const WAIT: Duration = Duration::from_secs(5);
const OUTER: i32 = 8;
const INNER: i32 = 8;

/// One applied frame: pid, cmd id, window id, rect, topology revision.
type AppliedRecord = (u32, u64, String, (i32, i32, i32, i32), u64);

struct FakeInner {
    applied_tx: mpsc::Sender<AppliedRecord>,
    scoped: Mutex<BTreeMap<u32, ScopedBackendSnapshot>>,
    focus_tx: mpsc::Sender<FocusCommand>,
    scoped_changed: AtomicBool,
    /// Owner-worker runloop wakes, registered at backend creation. A
    /// scripted backend change pokes the owning worker explicitly: the
    /// worker parks event-driven and never polls its source.
    worker_wakes: Mutex<BTreeMap<u32, MainWakeSignal>>,
}

impl FakeInner {
    fn wake_owner(&self, pid: u32) {
        let wake = self.worker_wakes.lock().expect("mutex").get(&pid).cloned();
        if let Some(wake) = wake {
            wake.signal();
        }
    }
}

struct FakeFactory {
    inner: Arc<FakeInner>,
}

impl AxBackendFactory for FakeFactory {
    fn create(&self, pid: u32) -> Result<Box<dyn AxBackend>, String> {
        Ok(Box::new(FakeBackend {
            pid,
            inner: Arc::clone(&self.inner),
            bound: None,
        }))
    }
}

struct FakeBackend {
    pid: u32,
    inner: Arc<FakeInner>,
    bound: Option<u64>,
}

impl AxBackend for FakeBackend {
    fn apply_frame(&mut self, cmd: &tiler_macos::runtime::FrameCommand) -> AxCompletion {
        // Retain the rectangle the setter just wrote: the worker's paired
        // readback must observe post-write truth, never the stale pre-write
        // facts that authorized the write.
        if let Some(snapshot) = self.inner.scoped.lock().expect("mutex").get_mut(&cmd.pid)
            && let Some(window) = snapshot.windows.iter_mut().find(|w| w.wid == cmd.wid)
        {
            window.x = cmd.x;
            window.y = cmd.y;
            window.w = cmd.w;
            window.h = cmd.h;
        }
        let _ = self.inner.applied_tx.send((
            cmd.pid,
            cmd.cmd_id,
            cmd.window.clone(),
            (cmd.x, cmd.y, cmd.w, cmd.h),
            cmd.topology_revision,
        ));
        AxCompletion::Applied {
            elapsed_ms: 0,
            readback_xywh: None,
        }
    }

    fn snapshot(&mut self) -> Result<Vec<ObservedWindow>, String> {
        Err("legacy snapshot refused (native tests use scoped reads)".to_owned())
    }

    fn bind_effect_hook(&mut self, hook: &tiler_macos::runtime_backend::EffectHook) {
        self.bound = hook.cell.load().map(|ctx| ctx.revision);
    }

    fn selected_focus_evidence(&mut self) -> Option<(u32, Option<u32>)> {
        self.inner
            .scoped
            .lock()
            .expect("mutex")
            .get(&self.pid)
            .and_then(|snapshot| snapshot.sys_focus)
    }

    fn snapshot_scoped(&mut self) -> Result<ScopedBackendSnapshot, String> {
        let revision = self
            .bound
            .ok_or_else(|| "no native context bound".to_owned())?;
        let mut snapshot = self
            .inner
            .scoped
            .lock()
            .expect("mutex")
            .get(&self.pid)
            .cloned()
            .ok_or_else(|| "no scoped snapshot".to_owned())?;
        snapshot.revision = revision;
        Ok(snapshot)
    }

    fn attach_worker_wake(&mut self, wake: MainWakeSignal) {
        self.inner
            .worker_wakes
            .lock()
            .expect("mutex")
            .insert(self.pid, wake);
    }

    fn poll_scoped(&mut self, _stop: &AtomicBool) -> Option<Result<ScopedBackendSnapshot, String>> {
        self.inner
            .scoped_changed
            .swap(false, Ordering::AcqRel)
            .then(|| self.snapshot_scoped())
    }

    fn dispatch_focus(&mut self, cmd: &FocusCommand) -> AxCompletion {
        let _ = self.inner.focus_tx.send(cmd.clone());
        AxCompletion::Applied {
            elapsed_ms: 1,
            readback_xywh: None,
        }
    }
}

struct FakeInput {
    rx: Mutex<Option<mpsc::Receiver<RawKeyEvent>>>,
}

impl InputSourceFactory for FakeInput {
    fn create(&self) -> Result<Box<dyn InputSource>, String> {
        let rx = self
            .rx
            .lock()
            .expect("mutex")
            .take()
            .ok_or_else(|| "taken".to_owned())?;
        Ok(Box::new(FakeSource { rx }))
    }

    fn describe(&self) -> &'static str {
        "fake"
    }
}

struct FakeSource {
    rx: mpsc::Receiver<RawKeyEvent>,
}

impl InputSource for FakeSource {
    fn next(&mut self, stop: &AtomicBool) -> Option<RawKeyEvent> {
        loop {
            match self.rx.recv_timeout(Duration::from_millis(10)) {
                Ok(event) => return Some(event),
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if stop.load(std::sync::atomic::Ordering::SeqCst) {
                        return None;
                    }
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => return None,
            }
        }
    }
}

struct Fixture {
    handle: RuntimeHandle,
    inner: Arc<FakeInner>,
    applied_rx: mpsc::Receiver<AppliedRecord>,
    focus_rx: mpsc::Receiver<FocusCommand>,
    input_tx: mpsc::Sender<RawKeyEvent>,
}

fn start() -> Fixture {
    let (applied_tx, applied_rx) = mpsc::channel();
    let (focus_tx, focus_rx) = mpsc::channel();
    let (input_tx, input_rx) = mpsc::channel();
    let inner = Arc::new(FakeInner {
        applied_tx,
        scoped: Mutex::new(BTreeMap::new()),
        focus_tx,
        scoped_changed: AtomicBool::new(false),
        worker_wakes: Mutex::new(BTreeMap::new()),
    });
    let config = RuntimeConfig {
        topology_mode: TopologyMode::Native,
        ..RuntimeConfig::default()
    };
    let handle = Runtime::start(
        config,
        Arc::new(FakeFactory {
            inner: Arc::clone(&inner),
        }),
        Arc::new(FakeInput {
            rx: Mutex::new(Some(input_rx)),
        }),
    )
    .expect("runtime starts");
    Fixture {
        handle,
        inner,
        applied_rx,
        focus_rx,
        input_tx,
    }
}

fn one_display() -> topology::TopologySnapshot {
    topology::build_snapshot(
        &[NsDisplay {
            cg_id: 1,
            uuid: Some("uuid-1".to_owned()),
            frame: DisplayRect {
                x: 0.0,
                y: 0.0,
                w: 1440.0,
                h: 900.0,
            },
            visible: DisplayRect {
                x: 0.0,
                y: 0.0,
                w: 1440.0,
                h: 900.0,
            },
            scale: 2.0,
        }],
        &[SlsDisplayRow {
            identifier: Some("uuid-1".to_owned()),
            spaces: vec![11],
            current: Some(11),
        }],
        Some(true),
    )
}

fn win_at(wid: u32, x: i32, y: i32, w: i32, h: i32) -> ObservedWindow {
    ObservedWindow {
        wid,
        x,
        y,
        w,
        h,
        floating: false,
        fullscreen: false,
        hints: tiler_macos::runtime::WindowSizeHints::none(),
    }
}

fn meta(wid: u32) -> ScopedWindowMeta {
    ScopedWindowMeta {
        wid,
        spaces: vec![11],
        fullscreen: false,
        minimized: false,
        hidden: false,
        role: Some(tiler_macos::classifier::ROLE_WINDOW.to_owned()),
        subrole: Some(tiler_macos::classifier::SUBROLE_STANDARD.to_owned()),
        modal: Some(false),
        resizable: Some(true),
        layer: Some(0),
        app_id: Some("com.example.app".to_owned()),
        activation_policy: Some(tiler_core::world_report::ActivationPolicy::Regular),
    }
}

fn scripted(windows: Vec<ObservedWindow>, focused: Option<u32>) -> ScopedBackendSnapshot {
    let meta: Vec<ScopedWindowMeta> = windows
        .iter()
        .map(|w| {
            let mut row = meta(w.wid);
            row.fullscreen = w.fullscreen;
            row
        })
        .collect();
    // Fake attests a fresh complete CG read for its own windows.
    let mut cg_owner_wids: Vec<u32> = windows.iter().map(|w| w.wid).collect();
    cg_owner_wids.sort_unstable();
    cg_owner_wids.dedup();
    ScopedBackendSnapshot {
        windows,
        focused_wid: focused,
        focus_cg_owned: focused.is_some(),
        focus_evidence: None,
        sys_focus: None,
        global_focus: None,
        meta,
        excluded: 0,
        excluded_reasons: Vec::new(),
        cg_complete: true,
        cg_owner_wids,
        cg_alive: Vec::new(),
        revision: 0,
    }
}

fn install(fixture: &Fixture, pid: u32, mut snapshot: ScopedBackendSnapshot) {
    // The fake attests its own selected-oracle read: exactly the snapshot's
    // app-local focused window, never a guessed one.
    snapshot.sys_focus = snapshot.focused_wid.map(|wid| (pid, Some(wid)));
    fixture
        .inner
        .scoped
        .lock()
        .expect("mutex")
        .insert(pid, snapshot);
}

fn agreeing(pid: u32, wid: u32) -> FocusEvidence {
    FocusEvidence {
        frontmost_pid: Some(pid),
        frontmost_bundle: None,
        ax_focus: Some((pid, Some(wid))),
    }
}

fn log_mark(fixture: &Fixture) -> u64 {
    fixture
        .handle
        .log_snapshot()
        .last()
        .map_or(0, |entry| entry.seq)
}

/// Drive a focus-only arrival through the same worker sequence as startup
/// and readback. The fake reports the rectangles it last retained after
/// frame writes, never a pre-write snapshot: only owner focus moves here.
fn arrive_focused(fixture: &Fixture, generation: u64, focused: u32) {
    let windows = fixture
        .inner
        .scoped
        .lock()
        .expect("mutex")
        .get(&APP_A)
        .map(|snapshot| snapshot.windows.clone())
        .unwrap_or_default();
    let watermark = log_mark(fixture);
    install(fixture, APP_A, scripted(windows, Some(focused)));
    fixture.inner.scoped_changed.store(true, Ordering::Release);
    // Sticky source change committed above; poke the owner second so it
    // reads the scripted focus without a polling cadence.
    fixture.inner.wake_owner(APP_A);
    assert!(
        fixture
            .handle
            .wait_log_for_test(WAIT, |log| log.iter().any(|entry| {
                entry.seq > watermark
                    && entry.kind == "observation"
                    && entry.outcome == "applied"
                    && entry.pid == APP_A
                    && entry.generation == generation
            }))
            .is_some(),
        "worker observation of focus arrival on window {focused} never applied"
    );
}

/// Fence every frame write dispatched at or after `after_seq` through the
/// engine-applied owner observation that proves the write landed.
///
/// The worker publishes a real frame completion immediately before its
/// paired fresh owner read, and the engine applies that read only after
/// the completion; an applied observation past the last dispatch is the
/// settlement proof for the batch. A reconcile reply that still emits
/// frames names successor writes (identical rows are redundant-skipped
/// against the truthful retained rects), so the fence repeats until the
/// last reply emitted none. `wait_app_settled_for_test` closes the worker
/// turns between those stages so a later readback can never land between
/// the next chord's report construction and emission. Event-driven only:
/// no sleep, timer, or quiet-polling.
fn fence_owner_writes(fixture: &Fixture, generation: u64, after_seq: u64) -> u64 {
    let mut cursor = after_seq;
    loop {
        assert!(
            fixture
                .handle
                .wait_app_settled_for_test(APP_A, generation, WAIT),
            "app worker never settled before the next focus chord"
        );
        let log = fixture.handle.log_snapshot();
        let Some(dispatched) = log
            .iter()
            .rev()
            .find(|entry| {
                entry.seq > cursor
                    && entry.pid == APP_A
                    && entry.kind == "frame"
                    && entry.outcome == "dispatched"
            })
            .map(|entry| entry.seq)
        else {
            return cursor;
        };
        let applied = fixture
            .handle
            .wait_log_for_test(WAIT, |log| {
                log.iter().any(|entry| {
                    entry.seq > dispatched
                        && entry.pid == APP_A
                        && entry.kind == "observation"
                        && entry.outcome == "applied"
                })
            })
            .expect("owner readback observation of the applied frame batch never arrived");
        let observation = applied
            .iter()
            .find(|entry| {
                entry.seq > dispatched
                    && entry.pid == APP_A
                    && entry.kind == "observation"
                    && entry.outcome == "applied"
            })
            .expect("applied observation present");
        let reply = fixture
            .handle
            .wait_log_for_test(WAIT, |log| {
                log.iter().any(|entry| {
                    entry.seq > observation.seq
                        && entry.kind == "core-reply"
                        && entry.ref_id == observation.ref_id
                        && entry.outcome.starts_with("reconcile-")
                })
            })
            .expect("reconcile reply to the owner readback never emitted");
        let reply = reply
            .iter()
            .find(|entry| {
                entry.seq > observation.seq
                    && entry.kind == "core-reply"
                    && entry.ref_id == observation.ref_id
                    && entry.outcome.starts_with("reconcile-")
            })
            .expect("reconcile reply present");
        cursor = reply.seq;
        if reply.count == 0 {
            return cursor;
        }
    }
}

fn send_focus_right(fixture: &Fixture) {
    // Legacy focus chord (H key) with the default Right step direction.
    let flags = cg_flag_bits(ProbeModifier::Ctrl).0;
    fixture
        .input_tx
        .send(RawKeyEvent {
            kind: TapKeyKind::KeyDown,
            flags,
            key_code: 0x04,
            tap_us: 0,
        })
        .expect("send focus chord");
}

fn collect_frames(fixture: &Fixture, window: &str, want: usize) -> Vec<AppliedRecord> {
    let deadline = std::time::Instant::now() + WAIT;
    let mut out = Vec::new();
    while out.len() < want && std::time::Instant::now() < deadline {
        match fixture.applied_rx.recv_timeout(Duration::from_millis(200)) {
            Ok(record) if record.2 == window => out.push(record),
            Ok(_) => continue,
            Err(_) => break,
        }
    }
    out
}

fn shutdown_clean(fixture: &Fixture) {
    let report = fixture.handle.shutdown(Duration::from_secs(5));
    assert_eq!(report.outcome, ShutdownOutcome::Clean, "{report:?}");
}

#[test]
fn native_single_window_keeps_outer_margin() {
    // One window fills the inset work area exactly: 8px of outer margin on
    // every side of the 1440x900 visible frame.
    let fixture = start();
    fixture.handle.update_topology_with(one_display(), &|_| {
        Some(tiler_macos::ffi::SlsSpaceType::User)
    });
    install(
        &fixture,
        APP_A,
        scripted(vec![win_at(1, 0, 0, 100, 100)], Some(1)),
    );
    fixture.handle.update_focus_evidence(agreeing(APP_A, 1));
    fixture.handle.launch_app(APP_A).expect("launch");
    assert!(fixture.handle.flush(FLUSH));
    let frames = collect_frames(&fixture, "1001_1", 1);
    assert!(!frames.is_empty(), "no applied frame arrived");
    let rect = frames.into_iter().map(|r| r.3).next().unwrap();
    assert_eq!(
        rect,
        (OUTER, OUTER, 1440 - 2 * OUTER, 900 - 2 * OUTER),
        "single frame must carry the outer margin, got {rect:?}"
    );
    shutdown_clean(&fixture);
}

#[test]
fn native_row_keeps_outer_margin_and_inner_spacing() {
    // Three side-by-side windows: outer margin on the area edges, 8px inner
    // spacing between siblings, full-height columns.
    let fixture = start();
    fixture.handle.update_topology_with(one_display(), &|_| {
        Some(tiler_macos::ffi::SlsSpaceType::User)
    });
    install(
        &fixture,
        APP_A,
        scripted(
            vec![
                win_at(1, 8, 8, 466, 884),
                win_at(2, 482, 8, 466, 884),
                win_at(3, 956, 8, 468, 884),
            ],
            Some(1),
        ),
    );
    fixture.handle.update_focus_evidence(agreeing(APP_A, 1));
    fixture.handle.launch_app(APP_A).expect("launch");
    assert!(fixture.handle.flush(FLUSH));
    let mut rects = BTreeMap::new();
    let deadline = std::time::Instant::now() + WAIT;
    while rects.len() < 3 && std::time::Instant::now() < deadline {
        match fixture.applied_rx.recv_timeout(Duration::from_millis(200)) {
            Ok(record) => {
                rects.insert(record.2.clone(), record.3);
            }
            Err(_) => break,
        }
    }
    let (r1, r2, r3) = (
        rects.get("1001_1").copied(),
        rects.get("1001_2").copied(),
        rects.get("1001_3").copied(),
    );
    let (r1, r2, r3) = (
        r1.expect("win1 frame"),
        r2.expect("win2 frame"),
        r3.expect("win3 frame"),
    );
    // Outer margins on every area edge.
    assert_eq!(r1.0, OUTER, "left margin, got {r1:?}");
    assert_eq!(r1.1, OUTER, "top margin, got {r1:?}");
    assert_eq!(r1.3, 900 - 2 * OUTER, "full inset height, got {r1:?}");
    assert_eq!(r2.1, OUTER, "top margin, got {r2:?}");
    assert_eq!(r3.1, OUTER, "top margin, got {r3:?}");
    assert_eq!(r3.3, 900 - 2 * OUTER, "full inset height, got {r3:?}");
    assert_eq!(r3.0 + r3.2, 1440 - OUTER, "right margin, got {r3:?}");
    // Inner sibling spacing exactly one inner gap.
    assert_eq!(
        r2.0 - (r1.0 + r1.2),
        INNER,
        "win1|win2 gap, got {r1:?} {r2:?}"
    );
    assert_eq!(
        r3.0 - (r2.0 + r2.2),
        INNER,
        "win2|win3 gap, got {r2:?} {r3:?}"
    );
    // Columns tile the inset width without overlap.
    assert_eq!(
        r1.2 + INNER + r2.2 + INNER + r3.2,
        1440 - 2 * OUTER,
        "columns must exactly fill the inset width"
    );
    shutdown_clean(&fixture);
}

#[test]
fn native_focus_walk_retains_at_edge_per_tier1() {
    // Shared Tier-1 rule on the macOS path: repeated steps walk the row,
    // the exhausted edge retains (no wrap, no workspace cycling) counted
    // as `focus-rejected`, and later steps still dispatch after the miss.
    let fixture = start();
    fixture.handle.update_topology_with(one_display(), &|_| {
        Some(tiler_macos::ffi::SlsSpaceType::User)
    });
    install(
        &fixture,
        APP_A,
        scripted(
            vec![
                win_at(1, 8, 8, 466, 884),
                win_at(2, 482, 8, 466, 884),
                win_at(3, 956, 8, 468, 884),
            ],
            Some(1),
        ),
    );
    fixture.handle.update_focus_evidence(agreeing(APP_A, 1));
    let mut cursor = log_mark(&fixture);
    fixture.handle.launch_app(APP_A).expect("launch");
    // Causal startup fence (no sleep/retry): `launch_app` readiness only
    // proves the worker queued `Launch`, not that its startup snapshot
    // reached the engine. The flush below only fences jobs already queued,
    // so wait for the engine-applied startup observation for this exact
    // PID/generation first, then fence before the single first chord.
    let startup_generation = fixture.handle.app_generation(APP_A).expect("generation");
    assert!(
        fixture
            .handle
            .wait_log_for_test(WAIT, |log| log.iter().any(|entry| {
                entry.kind == "observation"
                    && entry.outcome == "applied"
                    && entry.pid == APP_A
                    && entry.generation == startup_generation
            }))
            .is_some(),
        "startup observation never applied for pid {APP_A} generation {startup_generation}"
    );
    assert!(fixture.handle.flush(FLUSH));
    // Drain initial frames so later applied traffic is focus-driven.
    while fixture.applied_rx.try_recv().is_ok() {}
    // The startup plan's writes land asynchronously; fence them through
    // their engine-applied owner readback before the first chord so no
    // follow-up observation can race its report.
    cursor = fence_owner_writes(&fixture, startup_generation, cursor);

    // Step 1: win1 -> win2.
    send_focus_right(&fixture);
    let cmd = fixture.focus_rx.recv_timeout(WAIT).expect("first dispatch");
    assert_eq!(cmd.window, "1001_2");
    assert!(fixture.handle.flush(FLUSH));
    cursor = fence_owner_writes(&fixture, startup_generation, cursor);

    // Arrival on win2, step 2: win2 -> win3.
    let generation = startup_generation;
    arrive_focused(&fixture, generation, 2);
    assert!(fixture.handle.flush(FLUSH));
    cursor = fence_owner_writes(&fixture, generation, cursor);
    send_focus_right(&fixture);
    let cmd = fixture
        .focus_rx
        .recv_timeout(WAIT)
        .expect("second dispatch");
    assert_eq!(cmd.window, "1001_3");
    assert!(fixture.handle.flush(FLUSH));
    cursor = fence_owner_writes(&fixture, generation, cursor);

    // Arrival on win3, step 3 at the exhausted edge: no dispatch.
    arrive_focused(&fixture, generation, 3);
    assert!(fixture.handle.flush(FLUSH));
    cursor = fence_owner_writes(&fixture, generation, cursor);
    while fixture.focus_rx.try_recv().is_ok() {}
    // Before/after invariants across the refused edge: no plan change, no
    // native focus dispatch, or changed applied frames.
    let before_geometry = fixture.handle.last_desired_geometry();
    let (_, _, before_desires, _) = fixture.handle.last_indicator_snapshot();
    let before_dispatched = fixture.handle.diagnostics().focus_dispatched;
    while fixture.applied_rx.try_recv().is_ok() {}
    send_focus_right(&fixture);
    assert!(
        fixture
            .focus_rx
            .recv_timeout(Duration::from_secs(2))
            .is_err(),
        "exhausted edge must retain without dispatch"
    );
    assert!(fixture.handle.flush(FLUSH));
    let diagnostics = fixture.handle.diagnostics();
    // Accepted envelope != command success: the refused edge reconciles
    // its observation, so all three focus reports count `focus-accepted`
    // while the command itself refuses typed operation-refused (proven at
    // the engine level by
    // directional_edge_is_accepted_envelope_with_typed_rejection).
    assert_eq!(
        diagnostics
            .core_replies
            .get("focus-accepted")
            .copied()
            .unwrap_or(0),
        3,
        "all three focus reports reconcile Accepted: {:?}",
        diagnostics.core_replies
    );
    assert_eq!(
        fixture.handle.last_desired_geometry(),
        before_geometry,
        "refused edge must not replan geometry"
    );
    assert_eq!(
        fixture.handle.last_indicator_snapshot().2,
        before_desires,
        "refused edge must not change workspace desires"
    );
    assert_eq!(
        diagnostics.focus_dispatched, before_dispatched,
        "refused edge must not dispatch native focus"
    );
    // The refused edge reconciles Accepted, so its reply can rewrite the
    // unchanged plan; fence any such write through its owner readback
    // before draining the post-edge applies (a plain flush would only
    // fence work already queued, leaving the readback to race recovery).
    cursor = fence_owner_writes(&fixture, generation, cursor);
    // The refused edge reconciles Accepted, and the runtime actuates the
    // full desired snapshot on reconcile: identical plan frames are
    // rewritten to native. The honest invariant is no frame CHANGE: every
    // post-edge applied frame must match the pre-edge desired geometry.
    let mut expected = BTreeMap::new();
    for frame in &before_geometry {
        expected.insert(frame.window.clone(), (frame.x, frame.y, frame.w, frame.h));
    }
    let mut post_edge_frames = Vec::new();
    while let Ok(record) = fixture.applied_rx.try_recv() {
        post_edge_frames.push(record);
    }
    for (_, _, window, rect, _) in &post_edge_frames {
        assert_eq!(
            expected.get(window).copied(),
            Some(*rect),
            "post-edge frame must rewrite only the unchanged plan: {window:?} got {rect:?}"
        );
    }
    // Recovery: an external arrival back on win2 steps to win3 again, so a
    // retained edge never wedges later focus.
    arrive_focused(&fixture, generation, 2);
    assert!(fixture.handle.flush(FLUSH));
    fence_owner_writes(&fixture, generation, cursor);
    send_focus_right(&fixture);
    let cmd = fixture
        .focus_rx
        .recv_timeout(WAIT)
        .expect("recovery dispatch");
    assert_eq!(cmd.window, "1001_3");
    shutdown_clean(&fixture);
}

#[test]
fn focus_evidence_republish_is_change_only() {
    // Republishing identical evidence stays ring-silent; only genuine
    // changes emit. The controller pumps this every cadence, so an
    // unconditional emit is idle trace spam.
    let fixture = start();
    fixture.handle.update_topology_with(one_display(), &|_| {
        Some(tiler_macos::ffi::SlsSpaceType::User)
    });
    let evidence = agreeing(APP_A, 1);
    fixture.handle.update_focus_evidence(evidence.clone());
    fixture.handle.update_focus_evidence(evidence);
    fixture.handle.update_focus_evidence(agreeing(APP_A, 2));
    let count = fixture
        .handle
        .log_snapshot()
        .iter()
        .filter(|e| e.kind == "focus" && e.outcome == "evidence-updated")
        .count();
    assert_eq!(count, 2, "identical republish must stay silent");
    shutdown_clean(&fixture);
}
