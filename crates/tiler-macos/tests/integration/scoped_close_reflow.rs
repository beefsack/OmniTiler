//! Scoped close-reflow integration tests (offline, portable).
//!
//! Live 3-app partial close (one window closed, its app alive, no native
//! focus move afterwards) wedged the domain pre-fix: the removed window
//! held session focus with a one-leaf focus-stack history, convergence
//! fell back to focus none, and every later report refused as
//! focus-mismatch — scope held Unreadable with zero frame authority and
//! no recovery. Closing the last-admitted window kept working, so the
//! failure depended on admission order.
//!
//! Fakes drive the runtime through the native surface with the live leg's
//! shape: a scripted host inventory is the single observation lane, each
//! owning worker admits its window sequentially with the closer focused,
//! applies the plan into the same inventory, and its post-write owner read
//! returns that actual geometry (a clamped completion readback wins when
//! attested) so attempted writes pair with fresh facts. The closer then
//! reports empty while its app stays alive and frontmost, and the
//! survivors re-report stale pre-close frames. No live AX, no taps, no
//! Spaces, no desktop effects, no sleeps: every scripted change is followed
//! by the owner's published read and a processing barrier.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::time::Duration;

use tiler_macos::ffi::{DisplayRect, MainWakeSignal, NsDisplay, SlsDisplayRow};
use tiler_macos::runtime::{
    AxCompletion, FocusCommand, FocusEvidence, FrameCommand, ObservedWindow, Runtime,
    RuntimeConfig, RuntimeHandle, ScopedBackendSnapshot, ScopedWindowMeta, ShutdownOutcome,
    TopologyMode, WindowSizeHints, window_id,
};
use tiler_macos::runtime_backend::RawKeyEvent;
use tiler_macos::runtime_backend::{AxBackend, AxBackendFactory, InputSource, InputSourceFactory};
use tiler_macos::topology;

const APP_A: u32 = 1001;
const APP_B: u32 = 1002;
const APP_C: u32 = 1003;
const FLUSH: Duration = Duration::from_secs(5);
const WAIT: Duration = Duration::from_secs(5);

// -- Scripted host inventory -------------------------------------------------

/// The host inventory every fake owner snapshots from. It is the ONE
/// observation lane: the test only mutates host state and each owning worker
/// publishes its own monotonic read sequence (startup, scripted changes, and
/// its own post-write reads). A per-app epoch makes each scripted mutation
/// observable exactly once; frame writes update the inventory silently so
/// only the writer's paired post-write read reports them.
#[derive(Default)]
struct HostScript {
    state: Mutex<ScriptState>,
    /// Owner-worker runloop wakes registered at backend creation. Every
    /// scripted mutation pokes the affected owner explicitly: the worker
    /// parks event-driven and never samples a poll cadence.
    wakes: Mutex<BTreeMap<u32, MainWakeSignal>>,
}

#[derive(Default)]
struct ScriptState {
    revision: u64,
    windows: BTreeMap<u32, Vec<ScriptWindow>>,
    /// Global selected focus as the host holds it. A mutation is a host
    /// event for the apps whose local focus fact changed.
    focus: Option<(u32, u32)>,
    /// Per-app read generation consumed by exactly one owner poll.
    epochs: BTreeMap<u32, u64>,
}

#[derive(Clone)]
struct ScriptWindow {
    window: ObservedWindow,
    spaces: Vec<u64>,
}

impl HostScript {
    fn new() -> Self {
        Self::default()
    }

    fn attach_worker_wake(&self, pid: u32, wake: MainWakeSignal) {
        self.wakes.lock().expect("mutex").insert(pid, wake);
    }

    /// Sticky host mutation committed: poke the affected owner so it
    /// observes the new epoch without a polling cadence.
    fn wake_owner(&self, pid: u32) {
        let wake = self.wakes.lock().expect("mutex").get(&pid).cloned();
        if let Some(wake) = wake {
            wake.signal();
        }
    }

    fn set_revision(&self, revision: u64) {
        self.state.lock().expect("mutex").revision = revision;
    }

    fn add_window(&self, pid: u32, window: ObservedWindow, spaces: &[u64]) {
        {
            let mut state = self.state.lock().expect("mutex");
            state.windows.entry(pid).or_default().push(ScriptWindow {
                window,
                spaces: spaces.to_vec(),
            });
            bump_epoch(&mut state, pid);
        }
        self.wake_owner(pid);
    }

    fn remove_window(&self, pid: u32, wid: u32) {
        {
            let mut state = self.state.lock().expect("mutex");
            if let Some(windows) = state.windows.get_mut(&pid) {
                windows.retain(|row| row.window.wid != wid);
            }
            if state.focus == Some((pid, wid)) {
                // The focused window closed. The app itself stays alive and
                // frontmost; its owner now proves windowless focus.
                state.focus = None;
            }
            bump_epoch(&mut state, pid);
        }
        self.wake_owner(pid);
    }

    fn set_window_rect(&self, pid: u32, wid: u32, x: i32, y: i32, w: i32, h: i32) {
        {
            let mut state = self.state.lock().expect("mutex");
            let row = state
                .windows
                .get_mut(&pid)
                .and_then(|windows| windows.iter_mut().find(|row| row.window.wid == wid))
                .unwrap_or_else(|| panic!("scripted window {pid}_{wid} is not hosted"));
            row.window.x = x;
            row.window.y = y;
            row.window.w = w;
            row.window.h = h;
            bump_epoch(&mut state, pid);
        }
        self.wake_owner(pid);
    }

    fn set_focus(&self, focus: Option<(u32, u32)>) {
        let pids: BTreeSet<u32> = {
            let mut state = self.state.lock().expect("mutex");
            if state.focus == focus {
                return;
            }
            let mut pids: BTreeSet<u32> = BTreeSet::new();
            for (pid, _) in [state.focus, focus].into_iter().flatten() {
                pids.insert(pid);
            }
            state.focus = focus;
            for pid in &pids {
                bump_epoch(&mut state, *pid);
            }
            pids
        };
        for pid in pids {
            self.wake_owner(pid);
        }
    }

    /// Geometry the host actually holds. Frame writes land here before the
    /// owner's post-write read, so this is what native truth reports — never
    /// the desired plan.
    fn actual_geometry(&self) -> BTreeMap<String, (i32, i32, i32, i32)> {
        let state = self.state.lock().expect("mutex");
        state
            .windows
            .iter()
            .flat_map(|(pid, windows)| {
                windows.iter().map(move |row| {
                    (
                        window_id(*pid, row.window.wid),
                        (row.window.x, row.window.y, row.window.w, row.window.h),
                    )
                })
            })
            .collect()
    }

    fn snapshot(&self, pid: u32) -> ScopedBackendSnapshot {
        let state = self.state.lock().expect("mutex");
        let windows = state.windows.get(&pid).cloned().unwrap_or_default();
        let focused = state
            .focus
            .filter(|(fpid, fwid)| {
                *fpid == pid && windows.iter().any(|row| row.window.wid == *fwid)
            })
            .map(|(_, wid)| wid);
        let mut cg_owner_wids: Vec<u32> = windows.iter().map(|row| row.window.wid).collect();
        cg_owner_wids.sort_unstable();
        cg_owner_wids.dedup();
        let meta_rows = windows
            .iter()
            .map(|row| {
                let mut row_meta = meta(row.window.wid, &row.spaces);
                row_meta.fullscreen = row.window.fullscreen;
                row_meta
            })
            .collect();
        ScopedBackendSnapshot {
            windows: windows.into_iter().map(|row| row.window).collect(),
            focused_wid: focused,
            // The fake attests CG ownership of the selected window it
            // reports, and a fresh complete CG read for this PID every time.
            focus_cg_owned: focused.is_some(),
            // Worker-stamped from the runtime's main-thread focus supplier:
            // a backend never forges global focus.
            focus_evidence: None,
            sys_focus: Some((pid, focused)),
            global_focus: None,
            meta: meta_rows,
            excluded: 0,
            excluded_reasons: Vec::new(),
            cg_complete: true,
            cg_owner_wids,
            cg_alive: Vec::new(),
            revision: state.revision,
        }
    }

    /// One fresh read per scripted mutation. `seen` is the owner's own read
    /// cursor; post-write reads call [`Self::snapshot`] directly instead of
    /// consuming an epoch.
    fn poll(&self, pid: u32, seen: &mut u64) -> Option<ScopedBackendSnapshot> {
        let epoch = self
            .state
            .lock()
            .expect("mutex")
            .epochs
            .get(&pid)
            .copied()
            .unwrap_or(0);
        if epoch == *seen {
            return None;
        }
        *seen = epoch;
        Some(self.snapshot(pid))
    }

    /// Record the geometry the write actually left behind. A completion
    /// readback, when present, carries the host's clamped truth and wins
    /// over the requested rect; otherwise the write applied exactly. No
    /// epoch bump: the owning worker's paired post-write read publishes it,
    /// and no other owner observes this app's windows.
    fn record_applied(&self, pid: u32, wid: u32, rect: (i32, i32, i32, i32)) {
        let mut state = self.state.lock().expect("mutex");
        if let Some(row) = state
            .windows
            .get_mut(&pid)
            .and_then(|windows| windows.iter_mut().find(|row| row.window.wid == wid))
        {
            row.window.x = rect.0;
            row.window.y = rect.1;
            row.window.w = rect.2;
            row.window.h = rect.3;
        }
    }
}

fn bump_epoch(state: &mut ScriptState, pid: u32) {
    *state.epochs.entry(pid).or_insert(0) += 1;
}

// -- Fakes -------------------------------------------------------------------

/// One applied frame: pid, cmd id, window id, rect, topology revision.
type AppliedRecord = (u32, u64, String, (i32, i32, i32, i32), u64);

struct FakeInner {
    applied_tx: mpsc::Sender<AppliedRecord>,
    focus_tx: mpsc::Sender<FocusCommand>,
    host: Arc<HostScript>,
}

struct FakeFactory {
    inner: Arc<FakeInner>,
}

impl AxBackendFactory for FakeFactory {
    fn create(&self, pid: u32) -> Result<Box<dyn AxBackend>, String> {
        Ok(Box::new(FakeBackend {
            inner: Arc::clone(&self.inner),
            pid,
            polled_epoch: 0,
            bound: None,
        }))
    }
}

struct FakeBackend {
    inner: Arc<FakeInner>,
    pid: u32,
    polled_epoch: u64,
    bound: Option<u64>,
}

impl AxBackend for FakeBackend {
    fn apply_frame(&mut self, cmd: &FrameCommand) -> AxCompletion {
        let _ = self.inner.applied_tx.send((
            cmd.pid,
            cmd.cmd_id,
            cmd.window.clone(),
            (cmd.x, cmd.y, cmd.w, cmd.h),
            cmd.topology_revision,
        ));
        // No scripted clamp here: the applied write leaves exactly its
        // target. Handle a future clamped readback identically — the host
        // inventory records the readback truth, never the requested plan.
        let completion = AxCompletion::Applied {
            elapsed_ms: 0,
            readback_xywh: None,
        };
        let actual = match &completion {
            AxCompletion::Applied {
                readback_xywh: Some(rect),
                ..
            } => *rect,
            _ => (cmd.x, cmd.y, cmd.w, cmd.h),
        };
        self.inner.host.record_applied(cmd.pid, cmd.wid, actual);
        completion
    }

    fn snapshot(&mut self) -> Result<Vec<ObservedWindow>, String> {
        Err("close-reflow hosts observe through the scoped inventory".to_owned())
    }

    fn snapshot_scoped(&mut self) -> Result<ScopedBackendSnapshot, String> {
        // The worker's post-write read: the fresh owner facts that pair with
        // the attempted writes in the same publication.
        Ok(self.inner.host.snapshot(self.pid))
    }

    fn attach_worker_wake(&mut self, wake: MainWakeSignal) {
        self.inner.host.attach_worker_wake(self.pid, wake);
    }

    fn poll_scoped(&mut self, _stop: &AtomicBool) -> Option<Result<ScopedBackendSnapshot, String>> {
        // Scripted host changes are the only autonomous source: one read per
        // epoch, `None` otherwise. The owning runloop wake is poked after
        // each mutation, so arrivals are exactly the live leg's script.
        self.inner
            .host
            .poll(self.pid, &mut self.polled_epoch)
            .map(Ok)
    }

    fn dispatch_focus(&mut self, cmd: &FocusCommand) -> AxCompletion {
        let _ = self.inner.focus_tx.send(cmd.clone());
        AxCompletion::Applied {
            elapsed_ms: 1,
            readback_xywh: None,
        }
    }

    fn bind_effect_hook(&mut self, hook: &tiler_macos::runtime_backend::EffectHook) {
        self.bound = hook.cell.load().map(|ctx| ctx.revision);
        let _ = self.bound;
    }
}

struct FakeInput {
    rx: Mutex<Option<mpsc::Receiver<RawKeyEvent>>>,
}

impl InputSourceFactory for FakeInput {
    fn create(&self) -> Result<Box<dyn InputSource>, String> {
        struct Sink(mpsc::Receiver<RawKeyEvent>);
        impl InputSource for Sink {
            fn next(&mut self, stop: &AtomicBool) -> Option<RawKeyEvent> {
                loop {
                    match self.0.recv_timeout(Duration::from_millis(10)) {
                        Ok(event) => return Some(event),
                        Err(mpsc::RecvTimeoutError::Timeout) => {
                            if stop.load(Ordering::SeqCst) {
                                return None;
                            }
                        }
                        Err(mpsc::RecvTimeoutError::Disconnected) => return None,
                    }
                }
            }
        }
        let rx = self.rx.lock().expect("mutex").take().expect("taken");
        Ok(Box::new(Sink(rx)))
    }

    fn describe(&self) -> &'static str {
        "fake"
    }
}

struct Fixture {
    handle: RuntimeHandle,
    host: Arc<HostScript>,
    applied_rx: mpsc::Receiver<AppliedRecord>,
    #[allow(dead_code)]
    input_tx: mpsc::Sender<RawKeyEvent>,
}

fn start() -> Fixture {
    let (applied_tx, applied_rx) = mpsc::channel();
    let (focus_tx, _focus_rx) = mpsc::channel();
    let (input_tx, input_rx) = mpsc::channel();
    let host = Arc::new(HostScript::new());
    let inner = Arc::new(FakeInner {
        applied_tx,
        focus_tx,
        host: Arc::clone(&host),
    });
    let handle = Runtime::start(
        RuntimeConfig {
            topology_mode: TopologyMode::Native,
            ..RuntimeConfig::default()
        },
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
        host,
        applied_rx,
        input_tx,
    }
}

// -- Helpers -----------------------------------------------------------------

fn ns(cg_id: u32, uuid: &str, x: f64, y: f64, w: f64, h: f64) -> NsDisplay {
    NsDisplay {
        cg_id,
        uuid: Some(uuid.to_owned()),
        frame: DisplayRect { x, y, w, h },
        visible: DisplayRect { x, y, w, h },
        scale: 2.0,
    }
}

fn row(id: Option<&str>, spaces: &[u64], current: Option<u64>) -> SlsDisplayRow {
    SlsDisplayRow {
        identifier: id.map(str::to_owned),
        spaces: spaces.to_vec(),
        current,
    }
}

fn user_space(_: u64) -> Option<tiler_macos::ffi::SlsSpaceType> {
    Some(tiler_macos::ffi::SlsSpaceType::User)
}

/// Single live-shaped display: one 2240x1160 output, one current Space.
fn one_display_snapshot() -> topology::TopologySnapshot {
    topology::build_snapshot(
        &[ns(1, "uuid-1", 0.0, 0.0, 2240.0, 1160.0)],
        &[row(Some("uuid-1"), &[1], Some(1))],
        Some(true),
    )
}

/// Degenerate 100x10 work area: the outer-gap inset exhausts it, so the
/// sweep holds the scope instead of projecting.
fn degenerate_snapshot() -> topology::TopologySnapshot {
    topology::build_snapshot(
        &[ns(1, "uuid-1", 0.0, 0.0, 100.0, 10.0)],
        &[row(Some("uuid-1"), &[1], Some(1))],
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
        hints: WindowSizeHints::none(),
    }
}

fn meta(wid: u32, spaces: &[u64]) -> ScopedWindowMeta {
    ScopedWindowMeta {
        wid,
        spaces: spaces.to_vec(),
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

/// Highest ring sequence currently allocated.
fn log_mark(handle: &RuntimeHandle) -> u64 {
    handle
        .log_snapshot()
        .iter()
        .map(|entry| entry.seq)
        .max()
        .unwrap_or(0)
}

/// Park until the owning worker publishes a fresh scoped observation after
/// `since`. A publish is emitted after the inbox enqueue, so a following
/// engine flush is a causal proof that this exact owner read was processed.
fn wait_owner_published(handle: &RuntimeHandle, pid: u32, since: u64, what: &str) {
    handle
        .wait_log_for_test(WAIT, |log| {
            log.iter().any(|entry| {
                entry.seq > since
                    && entry.pid == pid
                    && entry.kind == "observation"
                    && entry.outcome == "published"
            })
        })
        .unwrap_or_else(|| {
            panic!(
                "{what}: owner {pid} published no fresh observation; log {:?}",
                handle.log_snapshot()
            )
        });
}

fn desired_rects(handle: &RuntimeHandle) -> BTreeMap<String, (i32, i32, i32, i32)> {
    handle
        .last_desired_geometry()
        .iter()
        .map(|frame| (frame.window.clone(), (frame.x, frame.y, frame.w, frame.h)))
        .collect()
}

fn settle_watermark(handle: &RuntimeHandle) -> Vec<u64> {
    // Every counter a quiescent settle round must leave untouched.
    // `engine_jobs_processed` is deliberately excluded: the fence's own
    // barrier jobs move it. Logger drops and failure evidence ride their
    // own assertions.
    let diagnostics = handle.diagnostics();
    vec![
        diagnostics.frames_emitted,
        diagnostics.frames_coalesced,
        diagnostics.frames_redundant_skipped,
        diagnostics.frames_overlay_skipped,
        diagnostics.observations_published,
        diagnostics.observation_failures,
        diagnostics.core_replies.values().sum(),
        diagnostics.completions.values().sum(),
        diagnostics.stale_dropped,
        diagnostics.terminated_invalidated,
        diagnostics.data_dropped_full,
        diagnostics.result_dropped_full,
        diagnostics.input_forwarded,
        diagnostics.input_ignored,
        diagnostics.input_refused_no_focus,
        diagnostics.input_refused_unsupported,
        diagnostics.input_select_enqueued,
        diagnostics.input_select_refused,
        diagnostics.focus_dispatched,
        diagnostics.focus_dropped_full,
    ]
}

/// Settlement fence over every fixture app: engine barrier plus one
/// per-app worker drain-mark round each, then repeat full rounds ONLY
/// while the causal watermark above moved (a later app's engine tail must
/// never silently leave an earlier app's work outstanding when the
/// negative oracle concerns all apps). Every fence and every flush MUST
/// succeed: a `false` fence, a failed flush, or a deadline expiry is a
/// genuine failure, never an ignored timeout. Repeats park on worker
/// drain-mark events and engine barriers — never sleeps, never polls.
fn settle_known(handle: &RuntimeHandle, deadline: std::time::Instant) {
    let mut watermark = settle_watermark(handle);
    loop {
        for pid in [APP_A, APP_B, APP_C] {
            if let Some(generation) = handle.app_generation(pid) {
                let remaining = deadline.saturating_duration_since(std::time::Instant::now());
                assert!(
                    !remaining.is_zero(),
                    "settle deadline elapsed before fencing app {pid}"
                );
                assert!(
                    handle.wait_app_settled_for_test(pid, generation, remaining),
                    "app {pid} generation {generation} never settled"
                );
            }
        }
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        assert!(
            !remaining.is_zero(),
            "settle deadline elapsed before engine flush"
        );
        assert!(handle.flush(remaining), "engine flush never completed");
        let next = settle_watermark(handle);
        if next == watermark {
            return;
        }
        watermark = next;
        assert!(
            std::time::Instant::now() < deadline,
            "system never quiesced: {watermark:?}"
        );
    }
}

fn wait_desired(handle: &RuntimeHandle, want: &BTreeSet<String>, what: &str) {
    // Parks on the shared condition until the engine's desired-plan commit
    // notifies — the commit and the reply that caused it share one
    // critical section, so no fence-then-check race. The bound is genuine.
    handle
        .wait_desired_for_test(WAIT, |frames| {
            frames
                .iter()
                .map(|frame| frame.window.clone())
                .collect::<BTreeSet<_>>()
                == *want
        })
        .unwrap_or_else(|| {
            panic!(
                "{what}: desired never converged to {want:?}: got {:?}",
                handle.last_desired_geometry()
            )
        });
}

fn drain_applied(fixture: &Fixture) {
    while fixture.applied_rx.try_recv().is_ok() {}
}

/// Wait until every wanted window has an applied record with exactly its
/// expected rect (deadline-bounded). Every received record is either the
/// awaited rect for its window or a counted skip (stale rects, already
/// settled windows) — unlike sequential single-window waits, no record
/// is silently discarded while waiting for another window.
fn wait_applied_all(fixture: &Fixture, wants: &BTreeMap<String, (i32, i32, i32, i32)>, what: &str) {
    let deadline = std::time::Instant::now() + WAIT;
    let mut pending = wants.clone();
    let mut skipped = 0u32;
    while !pending.is_empty() {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        assert!(
            !remaining.is_zero(),
            "{what}: missing applies for {pending:?} (skipped {skipped} stale)"
        );
        match fixture.applied_rx.recv_timeout(remaining) {
            Ok(record) => {
                if pending.get(&record.2) == Some(&record.3) {
                    pending.remove(&record.2);
                } else {
                    skipped += 1;
                }
            }
            Err(_) => panic!("{what}: missing applies for {pending:?} (skipped {skipped} stale)"),
        }
    }
}

/// Held-scope ring entries after `seq` (empty when no scope holds).
fn scope_holds_since(handle: &RuntimeHandle, seq: u64) -> Vec<String> {
    handle
        .log_snapshot()
        .iter()
        .filter(|entry| entry.seq > seq && entry.kind == "scope")
        .map(|entry| entry.outcome.to_owned())
        .collect()
}

/// Park until the ring records an accepted reconcile reply. The reply
/// counter is bumped before its ring entry, so a later counter read cannot
/// race the dispatch that produced this entry.
fn wait_reconcile_accepted(handle: &RuntimeHandle, what: &str) {
    handle
        .wait_log_for_test(WAIT, |log| {
            log.iter()
                .any(|entry| entry.kind == "core-reply" && entry.outcome == "reconcile-accepted")
        })
        .unwrap_or_else(|| {
            panic!(
                "{what}: ring never recorded an accepted reconcile: {:?}",
                handle.log_snapshot()
            )
        });
}

fn wait_scope_hold(handle: &RuntimeHandle, outcome: &str) {
    // Parks on the shared condition until the ring's scope entry lands:
    // ring entries commit under the same lock that notifies, so the
    // awaited entry is visible without any fence. The bound is genuine.
    handle
        .wait_log_for_test(WAIT, |log| {
            log.iter()
                .any(|entry| entry.kind == "scope" && entry.outcome == outcome)
        })
        .unwrap_or_else(|| {
            panic!(
                "ring never named the scope hold {outcome}: {:?}",
                handle.log_snapshot()
            )
        });
}

fn shutdown_clean(fixture: &Fixture) {
    let report = fixture.handle.shutdown(Duration::from_secs(5));
    assert_eq!(
        report.outcome,
        ShutdownOutcome::Clean,
        "expected clean shutdown, got {report:?}"
    );
}

// -- Cases -------------------------------------------------------------------

/// Live 3-app partial-close shape end to end: `pids` admit in
/// `admit_order` (indices) with the closer focused like the live
/// frontmost, owners apply the plan into the host inventory and their
/// paired post-write reads return that actual geometry, then the closer's
/// window disappears from the host while its app stays alive. Survivors
/// must reflow with actuated frames and keep converging on staggered stale
/// re-reports — never wedge the scope with zero frames.
fn run_native_close_case(pids: &[u32], closer_idx: usize, admit_order: &[usize], label: &str) {
    let fixture = start();
    let revision = fixture
        .handle
        .update_topology_with(one_display_snapshot(), &user_space);
    fixture.host.set_revision(revision);
    let closer = pids[closer_idx];
    let wid_of = |i: usize| 10 + i as u32;
    // The closer is the live frontmost throughout: the host never moves
    // native focus, even after its focused window closes. Publishing the
    // frontmost leg is main-thread truth; each owner stamps its own fresh
    // selected-oracle leg into the snapshot at send time.
    fixture.host.set_focus(Some((closer, wid_of(closer_idx))));
    fixture.handle.update_focus_evidence(FocusEvidence {
        frontmost_pid: Some(closer),
        frontmost_bundle: None,
        ax_focus: None,
    });
    for pid in pids {
        fixture.handle.launch_app(*pid).expect("launch");
    }
    // Every owner published its startup (empty) read. Settle before the
    // scripted admits so each admission is the only fresh lane event.
    settle_known(&fixture.handle, std::time::Instant::now() + WAIT);

    let mut want: BTreeSet<String> = BTreeSet::new();
    for i in admit_order {
        let pid = pids[*i];
        let wid = wid_of(*i);
        let mark = log_mark(&fixture.handle);
        fixture
            .host
            .add_window(pid, win_at(wid, 0, 0, 100, 100), &[1]);
        wait_owner_published(&fixture.handle, pid, mark, &format!("{label}: admit {pid}"));
        assert!(
            fixture.handle.flush(FLUSH),
            "{label}: admit flush never completed"
        );
        want.insert(format!("{pid}_{wid}"));
        wait_desired(&fixture.handle, &want, &format!("{label}: admit {pid}"));
        // Owner applies and its paired post-write read lands before the
        // next admission, exactly like the live readback-then-admit shape.
        settle_known(&fixture.handle, std::time::Instant::now() + WAIT);
    }
    let want_all: BTreeSet<String> = pids
        .iter()
        .enumerate()
        .map(|(i, pid)| format!("{pid}_{}", wid_of(i)))
        .collect();
    wait_desired(&fixture.handle, &want_all, &format!("{label}: readback"));
    // Retained native truth is exactly the plan: every owner's post-write
    // read reported the geometry its write actually left behind.
    let pre_close = desired_rects(&fixture.handle);
    assert_eq!(
        fixture.host.actual_geometry(),
        pre_close,
        "{label}: owner readback must retain actual native geometry"
    );
    drain_applied(&fixture);
    let accepted_before = fixture
        .handle
        .diagnostics()
        .core_replies
        .get("reconcile-accepted")
        .copied()
        .unwrap_or(0);
    let log_seq = log_mark(&fixture.handle);

    // The close: the focused window disappears from the host inventory
    // while its app stays alive and frontmost.
    let mark = log_mark(&fixture.handle);
    fixture.host.remove_window(closer, wid_of(closer_idx));
    wait_owner_published(&fixture.handle, closer, mark, &format!("{label}: close"));
    assert!(
        fixture.handle.flush(FLUSH),
        "{label}: close flush never completed"
    );
    // Survivors reflow: the desired plan holds exactly the survivors, and
    // every survivor actuates to its new frame.
    let survivors: BTreeSet<String> = want_all
        .iter()
        .filter(|window| !window.starts_with(&format!("{closer}_")))
        .cloned()
        .collect();
    wait_desired(
        &fixture.handle,
        &survivors,
        &format!("{label}: close reflow"),
    );
    // Fence before naming the final plan: survivor post-write reads may
    // reflow the plan again, so converged truth is read only once every
    // owner pass and engine tail is quiet.
    settle_known(&fixture.handle, std::time::Instant::now() + WAIT);
    let converged = desired_rects(&fixture.handle);
    assert_eq!(
        converged.keys().cloned().collect::<BTreeSet<_>>(),
        survivors,
        "{label}: close plan must hold exactly the survivors"
    );
    assert_eq!(
        fixture.host.actual_geometry(),
        converged,
        "{label}: survivor post-write reads must retain actual geometry"
    );
    // Exact native-write oracle: only survivors whose frame actually
    // changed need an apply (an unchanged target is redundant-skipped, and
    // its retained truth is already the plan). Their applied completions are
    // buffered and carry exactly the converged rects.
    let moved: BTreeMap<String, (i32, i32, i32, i32)> = converged
        .iter()
        .filter(|(window, rect)| pre_close.get(*window) != Some(*rect))
        .map(|(window, rect)| (window.clone(), *rect))
        .collect();
    assert!(
        !moved.is_empty(),
        "{label}: closing the focused window must reflow at least one survivor"
    );
    wait_applied_all(&fixture, &moved, "close reflow actuation");
    let diagnostics = fixture.handle.diagnostics();
    assert!(
        diagnostics
            .core_replies
            .get("reconcile-accepted")
            .copied()
            .unwrap_or(0)
            > accepted_before,
        "{label}: close must apply: {:?}",
        diagnostics.core_replies
    );
    assert!(
        scope_holds_since(&fixture.handle, log_seq).is_empty(),
        "{label}: close must not hold any scope: {:?}",
        scope_holds_since(&fixture.handle, log_seq)
    );

    // Live stagger: survivors that moved re-report stale pre-close frames
    // while still unfocused. Their owner reads are the only lane;
    // convergence must hold (no wedge, no scope hold). A survivor whose
    // frame did not move has no stale frame to re-report.
    drain_applied(&fixture);
    let mut stale_marks = BTreeMap::new();
    for (i, pid) in pids.iter().enumerate() {
        if *pid == closer {
            continue;
        }
        let wid = wid_of(i);
        let window = format!("{pid}_{wid}");
        let Some(&target) = moved.get(&window) else {
            continue;
        };
        let (x, y, w, h) = pre_close[&window];
        assert_ne!(
            (x, y, w, h),
            target,
            "{label}: a stale re-report must differ from the converged frame"
        );
        stale_marks.insert(*pid, log_mark(&fixture.handle));
        fixture.host.set_window_rect(*pid, wid, x, y, w, h);
    }
    assert!(
        !stale_marks.is_empty(),
        "{label}: at least one survivor must re-report a stale frame"
    );
    for (pid, mark) in stale_marks {
        wait_owner_published(&fixture.handle, pid, mark, &format!("{label}: stale {pid}"));
    }
    assert!(
        fixture.handle.flush(FLUSH),
        "{label}: stale flush never completed"
    );
    wait_applied_all(&fixture, &moved, "staggered reconverge actuation");
    settle_known(&fixture.handle, std::time::Instant::now() + WAIT);
    assert_eq!(
        fixture.host.actual_geometry(),
        converged,
        "{label}: stale re-reports must converge back to the exact frames"
    );
    wait_desired(
        &fixture.handle,
        &survivors,
        &format!("{label}: staggered reconverge"),
    );
    assert!(
        scope_holds_since(&fixture.handle, log_seq).is_empty(),
        "{label}: staggered reports must not hold any scope: {:?}",
        scope_holds_since(&fixture.handle, log_seq)
    );
    shutdown_clean(&fixture);
}

#[test]
fn native_close_focused_first_admitted_reflows_survivors() {
    // Exact live LD shape: the closer admits first and holds focus, then
    // closes its window while alive. Pre-fix this wedged the scope with
    // zero frames and no recovery.
    run_native_close_case(&[APP_A, APP_B, APP_C], 0, &[0, 1, 2], "close-first");
}

#[test]
fn native_close_middle_and_last_admitted_reflow_survivors() {
    // Every other close position reflows too (fixed admit order, the
    // closer focused in each leg).
    run_native_close_case(&[APP_A, APP_B, APP_C], 1, &[0, 1, 2], "close-middle");
    run_native_close_case(&[APP_A, APP_B, APP_C], 2, &[0, 1, 2], "close-last");
}

#[test]
fn native_two_app_close_control_reflows_survivor() {
    // Two-app control from the live LD2 leg: the focused closer leaves a
    // single survivor, which expands with an actuated frame.
    run_native_close_case(&[APP_A, APP_B], 1, &[0, 1], "two-app");
}

#[test]
fn held_scope_names_its_reason_in_the_ring() {
    // A geometrically exhausted work area holds the scope instead of
    // actuating: the applied reply still counts as accepted with zero
    // frames, but the ring names the hold reason — previously a held
    // scope was silent (accepted with count 0 and no reason anywhere).
    let fixture = start();
    let revision = fixture
        .handle
        .update_topology_with(degenerate_snapshot(), &user_space);
    fixture.host.set_revision(revision);
    fixture.host.add_window(APP_A, win_at(7, 0, 0, 50, 5), &[1]);
    fixture.handle.launch_app(APP_A).expect("launch");
    wait_scope_hold(&fixture.handle, "held-constraint-clamp");
    wait_reconcile_accepted(&fixture.handle, "held scope");
    assert!(
        fixture.handle.last_desired_geometry().is_empty(),
        "a held scope plans no geometry"
    );
    assert_eq!(
        fixture
            .handle
            .diagnostics()
            .core_replies
            .get("reconcile-accepted")
            .copied()
            .unwrap_or(0),
        1,
        "the held reply still counts as accepted: {:?}",
        fixture.handle.diagnostics().core_replies
    );
    shutdown_clean(&fixture);
}
