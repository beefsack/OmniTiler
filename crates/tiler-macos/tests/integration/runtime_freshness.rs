//! Runtime freshness/sequencing integration tests (offline, portable).
//!
//! Full-world watermark/fencing regressions extracted from
//! `runtime_phase1.rs`: redundant-write skips, empty-observation removal,
//! midflight/post-accept staleness, mark-without-job fencing, queue
//! saturation overmarking, and stale-queue classification. Deterministic
//! fakes drive the runtime through its public typed handoffs: barriers and
//! channels synchronize threads, never timing luck. No live AX, no taps, no
//! Spaces, no desktop effects.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{
    Arc, Condvar, Mutex,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::time::Duration;

use tiler_macos::ffi::{DisplayRect, MainWakeSignal, NsDisplay, SlsDisplayRow};
use tiler_macos::input_match::TapKeyKind;
use tiler_macos::runtime::{
    AxCompletion, FrameCommand, ObservedWindow, Runtime, RuntimeConfig, RuntimeHandle,
    ScopedBackendSnapshot, ScopedObservation, ScopedWindowMeta, ShutdownOutcome, SubmitOutcome,
    TopologyMode,
};
use tiler_macos::runtime_backend::{
    AxBackend, AxBackendFactory, InputSource, InputSourceFactory, RawKeyEvent,
};
use tiler_macos::topology;

// -- Fakes ---------------------------------------------------------------------

const APP_A: u32 = 1001;
const FLUSH_TIMEOUT: Duration = Duration::from_secs(5);
const WAIT_TIMEOUT: Duration = Duration::from_secs(5);

// Entered/applied records mirror `runtime_phase1.rs`; only the `window`/`rect`
// projections are read here.
#[allow(dead_code)]
#[derive(Debug, Clone)]
struct AppliedRecord {
    pid: u32,
    generation: u64,
    cmd_id: u64,
    window: String,
    rect: (i32, i32, i32, i32),
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
struct EnteredRecord {
    pid: u32,
    cmd_id: u64,
}

struct Gate {
    released: Mutex<bool>,
    cond: Condvar,
}

struct FakeAxInner {
    applied_tx: mpsc::Sender<AppliedRecord>,
    entered_tx: mpsc::Sender<EnteredRecord>,
    gates: Mutex<BTreeMap<u32, Arc<Gate>>>,
    create_gates: Mutex<BTreeMap<u32, Arc<Gate>>>,
    /// Wake-driven observation pumps: a worker blocked here wakes
    /// immediately on send; the bound only caps stop latency.
    poll_gates: Mutex<BTreeMap<u32, Arc<Gate>>>,
    /// Scripted scoped snapshots per pid. Absent means "not configured":
    /// `snapshot_scoped()` fails honestly instead of publishing an empty
    /// list as truth, so manually driven tests (which never configure it)
    /// keep their own sequence space.
    scoped: Mutex<BTreeMap<u32, ScopedBackendSnapshot>>,
    snapshot_fail: Mutex<BTreeSet<u32>>,
    /// Autonomous scoped observation inboxes, one per pid, installed before
    /// launch and taken by the owning worker at creation.
    poll_inboxes: Mutex<BTreeMap<u32, mpsc::Receiver<Result<ScopedBackendSnapshot, String>>>>,
    /// Owner-worker runloop wakes, registered at backend creation. A
    /// scripted autonomous send pokes the owning worker explicitly: the
    /// worker parks event-driven and never polls its source.
    worker_wakes: Mutex<BTreeMap<u32, MainWakeSignal>>,
    panic_pids: Mutex<BTreeSet<u32>>,
    fail_create: AtomicBool,
    timeout_once: Mutex<BTreeSet<u32>>,
    /// PIDs whose next apply reports `Failed` with a fixed OS-status reason
    /// (one-shot): proves completion sanitization preserves the cause.
    fail_status_once: Mutex<BTreeSet<u32>>,
    shutdown_fail: Mutex<BTreeSet<u32>>,
}

struct FakeAxFactory {
    inner: Arc<FakeAxInner>,
}

impl AxBackendFactory for FakeAxFactory {
    fn create(&self, pid: u32) -> Result<Box<dyn AxBackend>, String> {
        if self.inner.fail_create.load(Ordering::SeqCst) {
            return Err("fake backend refused startup".to_owned());
        }
        // Creation gates (cloned out before waiting) let tests rendezvous
        // with a worker that is stuck inside backend creation.
        let gate = self
            .inner
            .create_gates
            .lock()
            .expect("mutex")
            .get(&pid)
            .cloned();
        if let Some(gate) = gate {
            let mut released = gate.released.lock().expect("mutex");
            while !*released {
                released = gate.cond.wait(released).expect("mutex");
            }
        }
        Ok(Box::new(FakeAxBackend {
            pid,
            inner: Arc::clone(&self.inner),
            bound: None,
            poll_rx: self.inner.poll_inboxes.lock().expect("mutex").remove(&pid),
        }))
    }
}

struct FakeAxBackend {
    pid: u32,
    inner: Arc<FakeAxInner>,
    bound: Option<u64>,
    poll_rx: Option<mpsc::Receiver<Result<ScopedBackendSnapshot, String>>>,
}

impl AxBackend for FakeAxBackend {
    fn apply_frame(&mut self, cmd: &FrameCommand) -> AxCompletion {
        // Entered is signalled before any behaviour so tests can
        // deterministically rendezvous with a blocked or panicking apply.
        let _ = self.inner.entered_tx.send(EnteredRecord {
            pid: cmd.pid,
            cmd_id: cmd.cmd_id,
        });
        if self
            .inner
            .panic_pids
            .lock()
            .expect("mutex")
            .contains(&self.pid)
        {
            panic!("fake AX backend panic");
        }
        // Clone the gate out of the map first: holding the map guard
        // across the condvar wait would deadlock every other worker.
        let gate = self
            .inner
            .gates
            .lock()
            .expect("mutex")
            .get(&self.pid)
            .cloned();
        if let Some(gate) = gate {
            let mut released = gate.released.lock().expect("mutex");
            while !*released {
                released = gate.cond.wait(released).expect("mutex");
            }
        }
        if self
            .inner
            .timeout_once
            .lock()
            .expect("mutex")
            .remove(&self.pid)
        {
            return AxCompletion::Timeout { timeout_ms: 2000 };
        }
        if self
            .inner
            .fail_status_once
            .lock()
            .expect("mutex")
            .remove(&self.pid)
        {
            return AxCompletion::Failed {
                reason: "set: kAXErrorCannotComplete".to_owned(),
            };
        }
        let _ = self.inner.applied_tx.send(AppliedRecord {
            pid: cmd.pid,
            generation: cmd.generation,
            cmd_id: cmd.cmd_id,
            window: cmd.window.clone(),
            rect: (cmd.x, cmd.y, cmd.w, cmd.h),
        });
        // The accepted call reports exactly the frame it left behind: the
        // core needs the bounded readback to tell a successful-but-clamped
        // write from a setter that never landed.
        AxCompletion::Applied {
            elapsed_ms: 0,
            readback_xywh: Some((cmd.x, cmd.y, cmd.w, cmd.h)),
        }
    }

    fn snapshot(&mut self) -> Result<Vec<ObservedWindow>, String> {
        Err(format!(
            "legacy snapshot refused for pid {} (native tests use scoped reads)",
            self.pid
        ))
    }

    fn bind_effect_hook(&mut self, hook: &tiler_macos::runtime_backend::EffectHook) {
        self.bound = hook.cell.load().map(|ctx| ctx.revision);
    }

    fn snapshot_scoped(&mut self) -> Result<ScopedBackendSnapshot, String> {
        if self
            .inner
            .snapshot_fail
            .lock()
            .expect("mutex")
            .contains(&self.pid)
        {
            return Err(format!("fake snapshot refused for pid {}", self.pid));
        }
        let revision = self
            .bound
            .ok_or_else(|| format!("pid {}: no native context bound", self.pid))?;
        let mut snapshot = self
            .inner
            .scoped
            .lock()
            .expect("mutex")
            .get(&self.pid)
            .cloned()
            .ok_or_else(|| format!("no scoped snapshot for pid {}", self.pid))?;
        // A correct backend stamps the bound (current) revision it read
        // under; the engine re-fences it.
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

    fn poll_scoped(&mut self, stop: &AtomicBool) -> Option<Result<ScopedBackendSnapshot, String>> {
        // Poll gates (cloned out before waiting) let tests rendezvous with
        // a worker stuck inside its observation pump.
        let gate = self
            .inner
            .poll_gates
            .lock()
            .expect("mutex")
            .get(&self.pid)
            .cloned();
        if let Some(gate) = gate {
            let mut released = gate.released.lock().expect("mutex");
            while !*released {
                released = gate.cond.wait(released).expect("mutex");
            }
        }
        let rx = self.poll_rx.as_ref()?;
        if stop.load(Ordering::SeqCst) {
            return None;
        }
        // The sender pokes this owner's runloop wake after publishing, so
        // the drain is event-driven and never blocking.
        match rx.try_recv() {
            Ok(result) => Some(result.map(|mut snapshot| {
                // A correct backend stamps the bound (current) revision it
                // read under; the engine re-fences it.
                if let Some(revision) = self.bound {
                    snapshot.revision = revision;
                }
                snapshot
            })),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.poll_rx = None;
                None
            }
        }
    }

    fn shutdown(&mut self) -> Result<(), String> {
        if self
            .inner
            .shutdown_fail
            .lock()
            .expect("mutex")
            .contains(&self.pid)
        {
            return Err("fake teardown refused".to_owned());
        }
        Ok(())
    }
}

struct FakeInputFactory {
    rx: Mutex<Option<mpsc::Receiver<RawKeyEvent>>>,
    panic_on_next: AtomicBool,
    fail_create: AtomicBool,
    create_gate: Mutex<Option<Arc<Gate>>>,
}

impl InputSourceFactory for FakeInputFactory {
    fn create(&self) -> Result<Box<dyn InputSource>, String> {
        if self.fail_create.load(Ordering::SeqCst) {
            return Err("fake input refused startup".to_owned());
        }
        // Creation gate (cloned out before waiting) lets tests rendezvous
        // with an input thread stuck inside factory creation.
        let gate = self.create_gate.lock().expect("mutex").clone();
        if let Some(gate) = gate {
            let mut released = gate.released.lock().expect("mutex");
            while !*released {
                released = gate.cond.wait(released).expect("mutex");
            }
        }
        let rx = self
            .rx
            .lock()
            .expect("mutex")
            .take()
            .ok_or_else(|| "fake input receiver already taken".to_owned())?;
        Ok(Box::new(FakeInputSource {
            rx,
            panic: self.panic_on_next.load(Ordering::SeqCst),
        }))
    }

    fn describe(&self) -> &'static str {
        "fake-channel-input"
    }
}

struct FakeInputSource {
    rx: mpsc::Receiver<RawKeyEvent>,
    panic: bool,
}

impl InputSource for FakeInputSource {
    fn next(&mut self, stop: &AtomicBool) -> Option<RawKeyEvent> {
        if self.panic {
            panic!("fake input panic");
        }
        loop {
            match self.rx.recv_timeout(Duration::from_millis(10)) {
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

// -- Fixture -------------------------------------------------------------------

#[allow(dead_code)]
struct Fixture {
    handle: RuntimeHandle,
    ax: Arc<FakeAxInner>,
    applied_rx: mpsc::Receiver<AppliedRecord>,
    entered_rx: mpsc::Receiver<EnteredRecord>,
    input_tx: mpsc::Sender<RawKeyEvent>,
}

fn test_config() -> RuntimeConfig {
    RuntimeConfig {
        worker_ready_timeout: Duration::from_secs(5),
        topology_mode: TopologyMode::Native,
        ..RuntimeConfig::default()
    }
}

fn start(config: RuntimeConfig) -> Fixture {
    let (applied_tx, applied_rx) = mpsc::channel::<AppliedRecord>();
    let (entered_tx, entered_rx) = mpsc::channel::<EnteredRecord>();
    let (input_tx, input_rx) = mpsc::channel::<RawKeyEvent>();
    let ax = Arc::new(FakeAxInner {
        applied_tx,
        entered_tx,
        gates: Mutex::new(BTreeMap::new()),
        create_gates: Mutex::new(BTreeMap::new()),
        poll_gates: Mutex::new(BTreeMap::new()),
        scoped: Mutex::new(BTreeMap::new()),
        snapshot_fail: Mutex::new(BTreeSet::new()),
        poll_inboxes: Mutex::new(BTreeMap::new()),
        worker_wakes: Mutex::new(BTreeMap::new()),
        panic_pids: Mutex::new(BTreeSet::new()),
        fail_create: AtomicBool::new(false),
        timeout_once: Mutex::new(BTreeSet::new()),
        fail_status_once: Mutex::new(BTreeSet::new()),
        shutdown_fail: Mutex::new(BTreeSet::new()),
    });
    let input = Arc::new(FakeInputFactory {
        rx: Mutex::new(Some(input_rx)),
        panic_on_next: AtomicBool::new(false),
        fail_create: AtomicBool::new(false),
        create_gate: Mutex::new(None),
    });
    let handle = Runtime::start(
        config,
        Arc::new(FakeAxFactory {
            inner: Arc::clone(&ax),
        }),
        input,
    )
    .expect("runtime starts offline");
    Fixture {
        handle,
        ax,
        applied_rx,
        entered_rx,
        input_tx,
    }
}
/// Explicit snapshot content for one pid (startup + readback source).
/// Configuring — even with an empty vec — is what lets the worker publish.
fn configure_snapshot(fixture: &Fixture, pid: u32, windows: Vec<ObservedWindow>) {
    fixture
        .ax
        .scoped
        .lock()
        .expect("mutex")
        .insert(pid, backend_snapshot(windows, None));
}

/// Test handle for one scripted autonomous inbox: publishing an observation
/// pokes the owning worker's runloop wake explicitly. The worker is
/// event-driven now, so a channel send that only deposited data would leave
/// it parked forever.
struct AutonomousSender {
    pid: u32,
    inner: Arc<FakeAxInner>,
    tx: mpsc::Sender<Result<ScopedBackendSnapshot, String>>,
}

impl AutonomousSender {
    fn send(&self, result: Result<ScopedBackendSnapshot, String>) -> Result<(), &'static str> {
        self.tx.send(result).map_err(|_| "observer disconnected")?;
        // Sticky inbox state is committed above; poke the owner second so a
        // parked worker drains it without a timer.
        let wake = self
            .inner
            .worker_wakes
            .lock()
            .expect("mutex")
            .get(&self.pid)
            .cloned();
        if let Some(wake) = wake {
            wake.signal();
        }
        Ok(())
    }
}

/// Install an autonomous observation inbox for one pid. Must be called
/// before launch (the owning worker takes it at creation). Returns the
/// sender the test uses to emit backend observations without ever calling
/// `submit_scoped_observation`.
fn autonomous_app(fixture: &Fixture, pid: u32) -> AutonomousSender {
    let (tx, rx) = mpsc::channel::<Result<ScopedBackendSnapshot, String>>();
    fixture
        .ax
        .poll_inboxes
        .lock()
        .expect("mutex")
        .insert(pid, rx);
    AutonomousSender {
        pid,
        inner: Arc::clone(&fixture.ax),
        tx,
    }
}

fn backend_snapshot(
    windows: Vec<ObservedWindow>,
    focused_wid: Option<u32>,
) -> ScopedBackendSnapshot {
    // Autonomous/backend leg mirrors the manual `obs` below: exact
    // current-Space membership, agreeing focus legs when focused, and a
    // fresh complete CG attestation for the backend's own windows.
    let mut cg_owner_wids: Vec<u32> = windows.iter().map(|w| w.wid).collect();
    cg_owner_wids.sort_unstable();
    cg_owner_wids.dedup();
    let meta: Vec<ScopedWindowMeta> = windows
        .iter()
        .map(|w| meta(w.wid, vec![11], w.fullscreen))
        .collect();
    ScopedBackendSnapshot {
        windows,
        focused_wid,
        focus_cg_owned: focused_wid.is_some(),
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
fn win(wid: u32, x: i32, y: i32, w: i32, h: i32) -> ObservedWindow {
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

fn obs(
    pid: u32,
    generation: u64,
    seq: u64,
    windows: Vec<ObservedWindow>,
    focused_wid: Option<u32>,
    revision: u64,
) -> ScopedObservation {
    // Agreeing global evidence when focused (frontmost + AX + CG all name
    // the reporter), empty legs when unfocused; exact current-Space
    // membership; fresh complete CG attestation for the reporter's windows.
    let (frontmost_pid, ax_focus) = match focused_wid {
        Some(wid) => (Some(pid), Some((pid, Some(wid)))),
        None => (None, None),
    };
    let mut cg_owner_wids: Vec<u32> = windows.iter().map(|w| w.wid).collect();
    cg_owner_wids.sort_unstable();
    cg_owner_wids.dedup();
    let meta: Vec<ScopedWindowMeta> = windows
        .iter()
        .map(|w| meta(w.wid, vec![11], w.fullscreen))
        .collect();
    ScopedObservation {
        pid,
        generation,
        seq,
        windows,
        focused_wid,
        revision,
        frontmost_pid,
        ax_focus,
        cg_owned: focused_wid.is_some(),
        meta,
        cg_complete: true,
        cg_owner_wids,
    }
}

/// Default native topology: one display, Spaces 11+12 with 11 current.
/// Every fixture window homes to the current Space by exact membership
/// (never geometry). The display keeps the original synthetic 1920x1080
/// work area so the observed rects below fit it exactly.
fn single_display_snapshot() -> topology::TopologySnapshot {
    topology::build_snapshot(
        &[ns(1, "uuid-1", 0.0, 0.0, 1920.0, 1080.0)],
        &[row(Some("uuid-1"), &[11, 12], Some(11))],
        Some(true),
    )
}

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

/// Explicit truthful neutral metadata: ordinary AXWindow/AXStandardWindow
/// with neutral native fact legs (modal false, resizable true, layer 0,
/// example app id, regular activation policy). Real macOS capabilities are
/// supplied separately by the production route, never by this fixture.
/// `fullscreen` mirrors the observed window; everything intentionally
/// unknown stays `None`/empty (never a default).
fn meta(wid: u32, spaces: Vec<u64>, fullscreen: bool) -> ScopedWindowMeta {
    ScopedWindowMeta {
        wid,
        spaces,
        fullscreen,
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

fn flush(handle: &RuntimeHandle) {
    assert!(handle.flush(FLUSH_TIMEOUT), "engine flush timed out");
}
/// Quiescence watermark for the asserting settlement fence below.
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

/// Causal settlement fence: one engine barrier plus one per-app worker
/// drain-mark round each, then repeat full rounds ONLY while the causal
/// watermark above moved (new work actually appeared mid-fence). Every
/// fence and every flush MUST succeed: a `false` fence, a failed flush,
/// or a deadline expiry is a genuine failure, never an ignored timeout.
/// Repeats park on worker drain-mark events and engine barriers; the loop
/// body never sleeps and never polls.
/// Reused by the phase-1 successor for its negative oracles.
fn settle_known(handle: &RuntimeHandle, deadline: std::time::Instant) {
    let mut watermark = settle_watermark(handle);
    loop {
        if let Some(generation) = handle.app_generation(APP_A) {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            assert!(
                !remaining.is_zero(),
                "settle deadline elapsed before fencing app {APP_A}"
            );
            assert!(
                handle.wait_app_settled_for_test(APP_A, generation, remaining),
                "app {APP_A} generation {generation} never settled"
            );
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

fn wait_diagnostics(
    handle: &RuntimeHandle,
    wanted: impl Fn(&tiler_macos::runtime::RuntimeDiagnostics) -> bool,
    what: &str,
) -> tiler_macos::runtime::RuntimeDiagnostics {
    // Parks on the shared condition until the awaited mutation notifies
    // (reply/completion counts, publications, skips) — never a poll. The
    // bound is a genuine failure bound.
    handle
        .wait_diagnostics_for_test(WAIT_TIMEOUT, wanted)
        .unwrap_or_else(|| {
            panic!(
                "diagnostics never showed {what}: {:?}",
                handle.diagnostics()
            )
        })
}

fn wait_applied(fixture: &Fixture) -> AppliedRecord {
    fixture
        .applied_rx
        .recv_timeout(WAIT_TIMEOUT)
        .expect("no applied frame arrived")
}

fn drain_applied(fixture: &Fixture) -> Vec<AppliedRecord> {
    let mut out = Vec::new();
    while let Ok(record) = fixture.applied_rx.try_recv() {
        out.push(record);
    }
    out
}
/// Park the engine at the first opened world flight (midflight
/// rendezvous): the flight signals opened and blocks until the returned
/// release is sent; later flights pass through untouched. Channel
/// rendezvous only — no sleeps, no live desktop.
fn park_first_flight(handle: &RuntimeHandle) -> (mpsc::Receiver<()>, mpsc::Sender<()>) {
    use tiler_macos::runtime::MidflightHook;
    let (flight_open_tx, flight_open_rx) = mpsc::channel::<()>();
    let (proceed_tx, proceed_rx) = mpsc::channel::<()>();
    let proceed_rx = Mutex::new(proceed_rx);
    let first = Arc::new(AtomicBool::new(true));
    let hook: MidflightHook = Arc::new(move || {
        if !first.swap(false, Ordering::SeqCst) {
            return;
        }
        let _ = flight_open_tx.send(());
        let _ = proceed_rx.lock().expect("mutex").recv();
    });
    handle.set_midflight_hook_for_test(Some(hook));
    (flight_open_rx, proceed_tx)
}

/// Collect applied records until every wanted window has arrived at least
/// once (deadline-bounded), then return the whole collected multiset
/// sorted. Flush fences engine jobs, not worker applies, so a bare drain
/// after a flush can race a slow worker and miss records; collecting
/// until the expected set lands is deterministic. Callers compare the
/// multiset exactly against the wanted set (plus a trailing empty drain):
/// takes are ordered, so any stale batch taken earlier shows its records
/// here, and any overwritten one shows in `frames_coalesced`.
fn collect_applied_exact(fixture: &Fixture, wants: &[&str]) -> Vec<String> {
    let deadline = std::time::Instant::now() + WAIT_TIMEOUT;
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    while wants.iter().any(|want| !seen.contains(*want)) {
        if std::time::Instant::now() >= deadline {
            break;
        }
        if let Ok(record) = fixture.applied_rx.recv_timeout(Duration::from_millis(50)) {
            seen.insert(record.window.clone());
            out.push(record.window);
        }
    }
    let mut drained: Vec<String> = drain_applied(fixture)
        .into_iter()
        .map(|record| record.window)
        .collect();
    out.append(&mut drained);
    out.sort_unstable();
    out
}

/// Collect applied records until every wanted window has arrived at least
/// once (deadline-bounded), then drain the rest and return the frame the
/// fake setter left per window: the fake AX layer's retained native fact,
/// which later reports must read back instead of the pre-write shape. A
/// window applied more than once keeps its newest frame. Callers assert the
/// exact landed set, so a stale batch still shows here.
fn collect_applied_rects(
    fixture: &Fixture,
    wants: &[&str],
) -> BTreeMap<String, (i32, i32, i32, i32)> {
    let deadline = std::time::Instant::now() + WAIT_TIMEOUT;
    let mut records = Vec::new();
    let mut seen = BTreeSet::new();
    while wants.iter().any(|want| !seen.contains(*want)) {
        if std::time::Instant::now() >= deadline {
            break;
        }
        if let Ok(record) = fixture.applied_rx.recv_timeout(Duration::from_millis(50)) {
            seen.insert(record.window.clone());
            records.push(record);
        }
    }
    records.append(&mut drain_applied(fixture));
    let mut rects = BTreeMap::new();
    for record in records {
        rects.insert(record.window, record.rect);
    }
    rects
}

/// Windows in the latest desired plan, sorted.
fn desired_windows(handle: &RuntimeHandle) -> Vec<String> {
    let mut out: Vec<String> = handle
        .last_desired_geometry()
        .iter()
        .map(|frame| frame.window.clone())
        .collect();
    out.sort_unstable();
    out
}
fn shutdown_clean(fixture: &Fixture) {
    let report = fixture.handle.shutdown(Duration::from_secs(5));
    assert_eq!(
        report.outcome,
        ShutdownOutcome::Clean,
        "expected clean shutdown, got {report:?}"
    );
}
fn wait_desired_names(fixture: &Fixture, names: &[&str]) -> Vec<String> {
    // Parks on the shared condition until the engine's desired-plan commit
    // notifies — the plan commit and the reply that caused it share one
    // critical section, so no fence-then-check race. The bound is genuine.
    let mut want: Vec<String> = names.iter().map(|s| s.to_string()).collect();
    want.sort();
    fixture
        .handle
        .wait_desired_for_test(WAIT_TIMEOUT, |frames| {
            let mut got: Vec<String> = frames.iter().map(|f| f.window.clone()).collect();
            got.sort();
            got == want
        })
        .unwrap_or_else(|| {
            panic!(
                "desired geometry never converged to {want:?}: got {:?}",
                fixture.handle.last_desired_geometry()
            )
        });
    want
}
// -- Tests ---------------------------------------------------------------------

#[test]
fn redundant_frame_writes_skipped_once_observed() {
    let fixture = start(test_config());
    fixture
        .handle
        .update_topology_with(single_display_snapshot(), &user_space);
    configure_snapshot(
        &fixture,
        APP_A,
        vec![win(11, 0, 0, 960, 1080), win(12, 960, 0, 960, 1080)],
    );
    let obs_tx = autonomous_app(&fixture, APP_A);
    fixture.handle.launch_app(APP_A).expect("launch");
    // Startup actuates (desired tiling differs from observed): converge on
    // the first plan so the backend record matches the core plan.
    wait_desired_names(&fixture, &["1001_11", "1001_12"]);
    // Actuation rendezvous over the applied channel (event-driven
    // delivery, deadline-bounded): collect until every planned window has
    // landed with exactly its planned rect. The plan above is already
    // converged and nothing new is submitted before the drain, so the
    // channel alone proves actuation — no fence-then-check loop.
    let planned = fixture.handle.last_desired_geometry();
    assert_eq!(planned.len(), 2);
    let deadline = std::time::Instant::now() + WAIT_TIMEOUT;
    let mut seen: BTreeMap<String, (i32, i32, i32, i32)> = BTreeMap::new();
    for frame in &planned {
        let want_rect = (frame.x, frame.y, frame.w, frame.h);
        while seen.get(&frame.window) != Some(&want_rect) {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            assert!(!remaining.is_zero(), "first plan never actuated: {seen:?}");
            match fixture.applied_rx.recv_timeout(remaining) {
                Ok(record) => {
                    seen.insert(record.window.clone(), record.rect);
                }
                Err(_) => panic!("first plan never actuated: {seen:?}"),
            }
        }
    }
    // Startup write readback can enqueue another plan after both first
    // frames land. Settle that work before draining the startup records.
    settle_known(&fixture.handle, std::time::Instant::now() + WAIT_TIMEOUT);
    drain_applied(&fixture);
    let baseline = fixture.handle.diagnostics();
    // Report the planned geometry back as observed truth: the next identical
    // plan carries no new information, so every write is skipped — truth
    // still flows (the observation publishes) while redundant native writes
    // do not.
    let desired = fixture.handle.last_desired_geometry();
    assert_eq!(desired.len(), 2);
    let observed: Vec<ObservedWindow> = desired
        .iter()
        .map(|f| {
            let (_, wid) = f.window.split_once('_').expect("minted identity");
            let (x, y, w, h) = (f.x, f.y, f.w, f.h);
            ObservedWindow {
                wid: wid.parse().expect("numeric wid"),
                x,
                y,
                w,
                h,
                floating: false,
                fullscreen: false,
                hints: tiler_macos::runtime::WindowSizeHints::none(),
            }
        })
        .collect();
    configure_snapshot(&fixture, APP_A, observed.clone());
    obs_tx
        .send(Ok(backend_snapshot(observed, None)))
        .expect("backend send");
    // Deterministic rendezvous on the skip counter (not on timing): both
    // re-planned commands must skip their native write.
    wait_diagnostics(
        &fixture.handle,
        |d| d.frames_redundant_skipped >= baseline.frames_redundant_skipped + 2,
        "redundant skips after the new observation",
    );
    settle_known(&fixture.handle, std::time::Instant::now() + WAIT_TIMEOUT);
    assert!(
        fixture.applied_rx.try_recv().is_err(),
        "identical geometry needs no native write"
    );
    assert!(
        fixture.handle.diagnostics().observations_published > baseline.observations_published,
        "truth still publishes while writes skip"
    );
    shutdown_clean(&fixture);
}

#[test]
fn empty_observation_removes_all_and_cancels_batches() {
    let fixture = start(test_config());
    fixture
        .handle
        .update_topology_with(single_display_snapshot(), &user_space);
    configure_snapshot(&fixture, APP_A, vec![win(11, 0, 0, 960, 1080)]);
    let obs_tx = autonomous_app(&fixture, APP_A);
    fixture.handle.launch_app(APP_A).expect("launch");
    wait_desired_names(&fixture, &["1001_11"]);
    // Rendezvous with the first plan's actuation before draining: without
    // it a still-in-flight first apply would be mistaken for post-removal
    // work below.
    let _ = wait_applied(&fixture);
    // Startup write readback can enqueue another plan after the first frame
    // lands; its already-dispatched write would otherwise land after the
    // drain and be misread as actuation of the empty plan.
    settle_known(&fixture.handle, std::time::Instant::now() + WAIT_TIMEOUT);
    drain_applied(&fixture);
    // All windows gone: the whole empty desired set supersedes pending
    // frame state (cancelling the batch), and the configured empty snapshot
    // publishes as honest truth — an explicit empty, never a failure
    // masquerading as empty.
    configure_snapshot(&fixture, APP_A, Vec::new());
    obs_tx
        .send(Ok(backend_snapshot(Vec::new(), None)))
        .expect("backend send");
    // The empty plan is the proof: it exists only after the worker's empty
    // observation published (the counter bumps before enqueue) and the
    // engine consumed it, so emptiness causally implies both publication
    // and dispatch — one condition wait on the plan, never a fence loop.
    fixture
        .handle
        .wait_desired_for_test(WAIT_TIMEOUT, |frames| frames.is_empty())
        .expect("removal never converged to empty");
    assert!(
        fixture.handle.diagnostics().observations_published >= 2,
        "the empty truth must publish: {:?}",
        fixture.handle.diagnostics()
    );
    flush(&fixture.handle);
    assert!(
        fixture.applied_rx.try_recv().is_err(),
        "an empty plan actuates nothing"
    );
    shutdown_clean(&fixture);
}

#[test]
fn midflight_input_stales_the_flight_and_newest_applies_alone() {
    // The current-watermark fence end to end through the production path:
    // input submitted while a world request is outstanding advances the
    // shared mark; the in-flight reply refuses as stale-observation with
    // no native emission from it (no frames, no focus outbox); a second
    // queued observation still refuses at the emission gate (its snapshot
    // lacks the newer queued truth); only the newest converges, exactly
    // once. Channel rendezvous only — no sleeps, no live desktop.
    // (Generation and world-revision fencing ride the same `accept_reply`
    // gate, proven by the `world_sequencer` unit matrix.)
    //
    // The absence assertions are the load-bearing ones: no applied frame
    // may carry an intermediate plan, and no coalescing may hide one —
    // every stale batch is either taken (then its records show) or
    // overwritten (then the counter shows), so both together prove no
    // stale setter ran, not merely that the end state converged.
    let fixture = start(test_config());
    let revision = fixture
        .handle
        .update_topology_with(single_display_snapshot(), &user_space);
    let generation = fixture.handle.launch_app(APP_A).expect("launch");
    // Baseline truth, flushed to applied (proves the worker took the
    // slot batch, so the slot is empty before the race).
    assert_eq!(
        fixture.handle.submit_scoped_observation(obs(
            APP_A,
            generation,
            1,
            vec![win(11, 0, 0, 1920, 1080)],
            Some(11),
            revision,
        )),
        SubmitOutcome::Accepted
    );
    flush(&fixture.handle);
    let baseline = wait_applied(&fixture);
    assert_eq!(baseline.window, "1001_11");
    assert!(drain_applied(&fixture).is_empty());

    let (flight_open_rx, proceed_tx) = park_first_flight(&fixture.handle);

    // Newer truth arrives on the engine thread; the flight opens over it
    // and blocks mid-flight with the ticket stamped.
    assert_eq!(
        fixture.handle.submit_scoped_observation(obs(
            APP_A,
            generation,
            2,
            vec![win(11, 0, 0, 960, 1080), win(12, 960, 0, 960, 1080)],
            Some(11),
            revision,
        )),
        SubmitOutcome::Accepted
    );
    flight_open_rx
        .recv_timeout(WAIT_TIMEOUT)
        .expect("flight must open over the racing observation");
    // TWO even newer truths race in while the request is outstanding: the
    // shared mark advances twice past the flight's stamped observation,
    // and both stay queued while the engine is parked.
    assert_eq!(
        fixture.handle.submit_scoped_observation(obs(
            APP_A,
            generation,
            3,
            vec![
                win(11, 0, 0, 640, 1080),
                win(12, 640, 0, 640, 1080),
                win(13, 1280, 0, 640, 1080),
            ],
            Some(11),
            revision,
        )),
        SubmitOutcome::Accepted
    );
    assert_eq!(
        fixture.handle.submit_scoped_observation(obs(
            APP_A,
            generation,
            4,
            vec![
                win(11, 0, 0, 480, 1080),
                win(12, 480, 0, 480, 1080),
                win(13, 960, 0, 480, 1080),
                win(14, 1440, 0, 480, 1080),
            ],
            Some(11),
            revision,
        )),
        SubmitOutcome::Accepted
    );
    proceed_tx
        .send(())
        .expect("engine must be parked mid-flight");
    flush(&fixture.handle);
    fixture.handle.set_midflight_hook_for_test(None);

    // Both stale replies refused (counted) instead of actuating over the
    // racing input — the first at acceptance, the second at the emission
    // gate — and the refusal lands in the ring BEFORE the later accepted
    // dispatch, proving emission order, not just totals.
    let diagnostics = fixture.handle.diagnostics();
    assert_eq!(
        diagnostics
            .core_replies
            .get("reconcile-refused-stale-observation")
            .copied()
            .unwrap_or(0),
        2,
        "both superseded dispatches must refuse: {:?}",
        diagnostics.core_replies
    );
    assert_eq!(
        diagnostics
            .core_replies
            .get("reconcile-accepted")
            .copied()
            .unwrap_or(0),
        2,
        "baseline plus newest only must apply: {:?}",
        diagnostics.core_replies
    );
    let log = fixture.handle.log_snapshot();
    let stale_at = log
        .iter()
        .position(|e| e.kind == "core-reply" && e.outcome == "stale-observation")
        .expect("ring must show the stale refusal");
    let accepted_after = log[stale_at + 1..]
        .iter()
        .filter(|e| e.kind == "core-reply" && e.outcome == "reconcile-accepted")
        .count();
    assert_eq!(
        accepted_after, 1,
        "only the newest dispatch may apply after the refusals: {log:?}"
    );
    // No stale setter ran: the newest plan emitted its four frames into an
    // empty slot (nothing coalesced away a hidden stale batch), and every
    // applied frame after the baseline is exactly the newest window set.
    assert_eq!(diagnostics.frames_emitted, 1 + 4);
    assert_eq!(
        diagnostics.frames_coalesced, 0,
        "no hidden stale batch may have been overwritten: {diagnostics:?}"
    );
    assert_eq!(
        collect_applied_exact(&fixture, &["1001_11", "1001_12", "1001_13", "1001_14"]),
        vec![
            "1001_11".to_owned(),
            "1001_12".to_owned(),
            "1001_13".to_owned(),
            "1001_14".to_owned()
        ],
        "only the newest plan may reach the worker"
    );
    // The newest truth — and only the newest — is the retained plan.
    // No native focus dispatches for any admission newcomer: observations
    // keep observed-focus authority (the superseded replies' spent intents
    // `1001_12`/`1001_13` must never reach a native setter either).
    assert_eq!(
        desired_windows(&fixture.handle),
        vec![
            "1001_11".to_owned(),
            "1001_12".to_owned(),
            "1001_13".to_owned(),
            "1001_14".to_owned()
        ]
    );
    // Focus stays observed-only: the core mints ONE automatic-admission
    // focus for the retained domain's newcomer (`take_admission_focus`) and
    // re-emits that retained request on later reports; the superseded
    // replies' spent intents add no dispatch of their own. This fake
    // attests no selected-oracle read, so the owner withholds the one armed
    // command fail-closed (`Unproven`, never a native setter).
    assert_eq!(
        diagnostics.focus_dispatched, 1,
        "exactly one retained admission focus may arm: {diagnostics:?}"
    );
    // Settle that command's terminal result before draining the outbox: a
    // dispatched row is controller-visible only until its terminal owner
    // completion retires it (`retire_focus_request_exact`), so a drain that
    // races the result sees the transient row instead of the settled state.
    assert!(
        fixture
            .handle
            .wait_log_for_test(WAIT_TIMEOUT, |log| {
                log.iter()
                    .any(|entry| entry.kind == "focus-result" && entry.outcome == "not-called")
            })
            .is_some(),
        "admission focus terminal never settled: {:?}",
        fixture.handle.diagnostics()
    );
    assert!(
        fixture.handle.drain_focus_requests().is_empty(),
        "a settled admission focus must retain no pending outbox record"
    );
    shutdown_clean(&fixture);
}

#[test]
fn post_accept_input_suppresses_stale_emission() {
    // The emission-coherence gate end to end: a reply that the sequencer
    // accepts still must not reach native setters when input lands between
    // acceptance and emission. The post-accept rendezvous parks the engine
    // after acceptance with no locks held; the test advances the watermark
    // over channels, then releases. The gated reply spends nothing and
    // emits nothing; the queued successor converges newest-only.
    use tiler_macos::runtime::PostAcceptHook;

    let fixture = start(test_config());
    let revision = fixture
        .handle
        .update_topology_with(single_display_snapshot(), &user_space);
    let generation = fixture.handle.launch_app(APP_A).expect("launch");
    assert_eq!(
        fixture.handle.submit_scoped_observation(obs(
            APP_A,
            generation,
            1,
            vec![win(11, 0, 0, 1920, 1080)],
            Some(11),
            revision,
        )),
        SubmitOutcome::Accepted
    );
    flush(&fixture.handle);
    let baseline = wait_applied(&fixture);
    assert_eq!(baseline.window, "1001_11");
    assert!(drain_applied(&fixture).is_empty());

    // Park once at the first acceptance; later replies pass through.
    let (accepted_tx, accepted_rx) = mpsc::channel::<()>();
    let (proceed_tx, proceed_rx) = mpsc::channel::<()>();
    let proceed_rx = Mutex::new(proceed_rx);
    let first = Arc::new(AtomicBool::new(true));
    let hook: PostAcceptHook = Arc::new(move || {
        if !first.swap(false, Ordering::SeqCst) {
            return;
        }
        let _ = accepted_tx.send(());
        let _ = proceed_rx.lock().expect("mutex").recv();
    });
    fixture.handle.set_post_accept_hook_for_test(Some(hook));

    assert_eq!(
        fixture.handle.submit_scoped_observation(obs(
            APP_A,
            generation,
            2,
            vec![win(11, 0, 0, 960, 1080), win(12, 960, 0, 960, 1080)],
            Some(11),
            revision,
        )),
        SubmitOutcome::Accepted
    );
    accepted_rx
        .recv_timeout(WAIT_TIMEOUT)
        .expect("reply must accept before emission");
    // Newer truth lands after acceptance but before emission: the accepted
    // snapshot is superseded and must never reach the worker.
    assert_eq!(
        fixture.handle.submit_scoped_observation(obs(
            APP_A,
            generation,
            3,
            vec![
                win(11, 0, 0, 640, 1080),
                win(12, 640, 0, 640, 1080),
                win(13, 1280, 0, 640, 1080),
            ],
            Some(11),
            revision,
        )),
        SubmitOutcome::Accepted
    );
    proceed_tx
        .send(())
        .expect("engine must be parked post-accept");
    flush(&fixture.handle);
    fixture.handle.set_post_accept_hook_for_test(None);

    // The accepted-but-superseded reply refused at the gate (counted as
    // stale-observation, spending nothing); only baseline plus the newest
    // applied, with no hidden stale batch overwritten or taken.
    let diagnostics = fixture.handle.diagnostics();
    assert_eq!(
        diagnostics
            .core_replies
            .get("reconcile-refused-stale-observation")
            .copied()
            .unwrap_or(0),
        1,
        "post-accept staleness must refuse: {:?}",
        diagnostics.core_replies
    );
    assert_eq!(
        diagnostics
            .core_replies
            .get("reconcile-accepted")
            .copied()
            .unwrap_or(0),
        2,
        "baseline plus newest only must apply: {:?}",
        diagnostics.core_replies
    );
    assert_eq!(diagnostics.frames_emitted, 1 + 3);
    assert_eq!(
        diagnostics.frames_coalesced, 0,
        "no hidden stale batch may have been overwritten: {diagnostics:?}"
    );
    assert_eq!(
        collect_applied_exact(&fixture, &["1001_11", "1001_12", "1001_13"]),
        vec![
            "1001_11".to_owned(),
            "1001_12".to_owned(),
            "1001_13".to_owned()
        ],
        "the superseded plan may never reach the worker"
    );
    assert_eq!(
        desired_windows(&fixture.handle),
        vec![
            "1001_11".to_owned(),
            "1001_12".to_owned(),
            "1001_13".to_owned()
        ]
    );
    // Focus stays observed-only: the core mints ONE automatic-admission
    // focus for the retained domain's newcomer (`take_admission_focus`) and
    // re-emits that retained request on later reports; the superseded
    // reply's spent intent adds no dispatch of its own. This fake attests no
    // selected-oracle read, so the owner withholds the one armed command
    // fail-closed (`Unproven`, never a native setter).
    assert_eq!(
        diagnostics.focus_dispatched, 1,
        "exactly one retained admission focus may arm: {diagnostics:?}"
    );
    // Settle that command's terminal result before draining the outbox: a
    // dispatched row is controller-visible only until its terminal owner
    // completion retires it (`retire_focus_request_exact`), so a drain that
    // races the result sees the transient row instead of the settled state.
    assert!(
        fixture
            .handle
            .wait_log_for_test(WAIT_TIMEOUT, |log| {
                log.iter()
                    .any(|entry| entry.kind == "focus-result" && entry.outcome == "not-called")
            })
            .is_some(),
        "admission focus terminal never settled: {:?}",
        fixture.handle.diagnostics()
    );
    assert!(
        fixture.handle.drain_focus_requests().is_empty(),
        "a settled admission focus must retain no pending outbox record"
    );
    shutdown_clean(&fixture);
}

#[test]
fn mark_without_job_fences_and_never_wedges() {
    // Mark-without-job audit end to end: `update_focus_evidence` advances
    // the watermark with no queued job. A mid-flight mark still fences the
    // outstanding reply (counted refusal, no emission from it), and with
    // no honest successor coming, one deferred observation-only retry
    // recovers the fenced truth instead of stalling: sequencing never
    // wedges, and the next observation still converges newest-only.
    use tiler_macos::runtime::FocusEvidence;

    let fixture = start(test_config());
    let revision = fixture
        .handle
        .update_topology_with(single_display_snapshot(), &user_space);
    let generation = fixture.handle.launch_app(APP_A).expect("launch");
    assert_eq!(
        fixture.handle.submit_scoped_observation(obs(
            APP_A,
            generation,
            1,
            vec![win(11, 0, 0, 1920, 1080)],
            Some(11),
            revision,
        )),
        SubmitOutcome::Accepted
    );
    flush(&fixture.handle);
    let baseline = wait_applied(&fixture);
    assert_eq!(baseline.window, "1001_11");
    assert!(drain_applied(&fixture).is_empty());

    let (flight_open_rx, proceed_tx) = park_first_flight(&fixture.handle);

    assert_eq!(
        fixture.handle.submit_scoped_observation(obs(
            APP_A,
            generation,
            2,
            vec![win(11, 0, 0, 960, 1080), win(12, 960, 0, 960, 1080)],
            Some(11),
            revision,
        )),
        SubmitOutcome::Accepted
    );
    flight_open_rx
        .recv_timeout(WAIT_TIMEOUT)
        .expect("flight must open");
    // No-job mark mid-flight: fences the outstanding reply without
    // queueing any successor.
    fixture.handle.update_focus_evidence(FocusEvidence {
        frontmost_pid: Some(APP_A),
        frontmost_bundle: None,
        ax_focus: Some((APP_A, Some(11))),
    });
    proceed_tx
        .send(())
        .expect("engine must be parked mid-flight");
    flush(&fixture.handle);
    fixture.handle.set_midflight_hook_for_test(None);

    // The fenced reply refused (its emission would have been stale); the
    // deferred retry then applied the same truth honestly — nothing newer
    // exists, and the evidence mark carries no incorporable truth for the
    // legacy path. Sequencing proceeds: the next observation opens a
    // fresh flight and applies newest-only.
    let diagnostics = fixture.handle.diagnostics();
    assert_eq!(
        diagnostics
            .core_replies
            .get("reconcile-refused-stale-observation")
            .copied()
            .unwrap_or(0),
        1,
        "the fenced reply must refuse: {:?}",
        diagnostics.core_replies
    );
    assert_eq!(
        diagnostics
            .core_replies
            .get("reconcile-accepted")
            .copied()
            .unwrap_or(0),
        2,
        "baseline plus the recovered retry must apply: {:?}",
        diagnostics.core_replies
    );
    let recovered = collect_applied_rects(&fixture, &["1001_11", "1001_12"]);
    assert_eq!(
        recovered.keys().map(String::as_str).collect::<Vec<_>>(),
        ["1001_11", "1001_12"],
        "the recovered retry emits the fenced truth"
    );
    // The newest report reads back the recovered retry's native frames,
    // not the launch geometry that preceded those setters.
    let r11 = recovered["1001_11"];
    let r12 = recovered["1001_12"];
    assert_eq!(
        fixture.handle.submit_scoped_observation(obs(
            APP_A,
            generation,
            3,
            vec![
                win(11, r11.0, r11.1, r11.2, r11.3),
                win(12, r12.0, r12.1, r12.2, r12.3),
                win(13, 1280, 0, 640, 1080),
            ],
            Some(11),
            revision,
        )),
        SubmitOutcome::Accepted
    );
    flush(&fixture.handle);
    let diagnostics = fixture.handle.diagnostics();
    assert_eq!(
        diagnostics
            .core_replies
            .get("reconcile-accepted")
            .copied()
            .unwrap_or(0),
        3,
        "baseline plus retry plus newest must apply: {:?}",
        diagnostics.core_replies
    );
    assert_eq!(diagnostics.frames_coalesced, 0);
    assert_eq!(
        collect_applied_exact(&fixture, &["1001_11", "1001_12", "1001_13"]),
        vec![
            "1001_11".to_owned(),
            "1001_12".to_owned(),
            "1001_13".to_owned()
        ],
        "only the newest plan may reach the worker"
    );
    shutdown_clean(&fixture);
}

#[test]
fn saturated_queue_overmarks_but_newest_and_retry_converge() {
    // Enqueue-failure edge end to end: with the engine parked mid-flight,
    // submissions fill the bounded data lane (default depth 64) and one
    // more refuses `EngineQueueFull`. The refused submit over-advanced the
    // watermark (conservative: invalidate runs before enqueue); the
    // coherent dispatch claims the dead mark with the newest snapshot, so
    // sequencing never wedges: every superseded dispatch refuses with no
    // stale emission, the newest queued observation applies exactly once,
    // and a retried observation afterwards still applies.
    let fixture = start(test_config());
    let revision = fixture
        .handle
        .update_topology_with(single_display_snapshot(), &user_space);
    let generation = fixture.handle.launch_app(APP_A).expect("launch");
    assert_eq!(
        fixture.handle.submit_scoped_observation(obs(
            APP_A,
            generation,
            1,
            vec![win(11, 0, 0, 1920, 1080)],
            Some(11),
            revision,
        )),
        SubmitOutcome::Accepted
    );
    flush(&fixture.handle);
    let baseline = wait_applied(&fixture);
    assert_eq!(baseline.window, "1001_11");
    assert!(drain_applied(&fixture).is_empty());

    let (flight_open_rx, proceed_tx) = park_first_flight(&fixture.handle);
    assert_eq!(
        fixture.handle.submit_scoped_observation(obs(
            APP_A,
            generation,
            2,
            vec![win(11, 0, 0, 960, 1080), win(12, 960, 0, 960, 1080)],
            Some(11),
            revision,
        )),
        SubmitOutcome::Accepted
    );
    flight_open_rx
        .recv_timeout(WAIT_TIMEOUT)
        .expect("flight must open");
    // Fill the lane: 64 queued behind the dequeued flight. Every queued
    // report carries a distinct newcomer so none collapses to a core
    // duplicate (each must reach the stale gate, not the dedupe lane).
    for i in 1..=64u32 {
        assert_eq!(
            fixture.handle.submit_scoped_observation(obs(
                APP_A,
                generation,
                2 + u64::from(i),
                vec![
                    win(11, 0, 0, 640, 1080),
                    win(12, 640, 0, 640, 1080),
                    win(100 + i, 1280, 0, 640, 1080),
                ],
                Some(11),
                revision,
            )),
            SubmitOutcome::Accepted
        );
    }
    // One more refuses: the mark over-advanced for a dropped job.
    assert_eq!(
        fixture.handle.submit_scoped_observation(obs(
            APP_A,
            generation,
            67,
            vec![
                win(11, 0, 0, 640, 1080),
                win(12, 640, 0, 640, 1080),
                win(199, 1280, 0, 640, 1080),
            ],
            Some(11),
            revision,
        )),
        SubmitOutcome::EngineQueueFull
    );
    proceed_tx
        .send(())
        .expect("engine must be parked mid-flight");
    flush(&fixture.handle);
    fixture.handle.set_midflight_hook_for_test(None);

    // The parked flight plus all 63 superseded queued dispatches refused;
    // only the newest queued observation applied — claiming the dead mark
    // with it (its truth was never queued, so nothing newer exists to be
    // stale against; the worker retries dropped truth with a fresh mark).
    let diagnostics = fixture.handle.diagnostics();
    assert_eq!(
        diagnostics
            .core_replies
            .get("reconcile-refused-stale-observation")
            .copied()
            .unwrap_or(0),
        64,
        "every superseded dispatch must refuse: {:?}",
        diagnostics.core_replies
    );
    assert_eq!(
        diagnostics
            .core_replies
            .get("reconcile-accepted")
            .copied()
            .unwrap_or(0),
        2,
        "baseline plus newest only must apply: {:?}",
        diagnostics.core_replies
    );
    assert_eq!(diagnostics.frames_emitted, 1 + 3);
    assert_eq!(
        diagnostics.frames_coalesced, 0,
        "no hidden stale batch may have been overwritten: {diagnostics:?}"
    );
    let newest = collect_applied_rects(&fixture, &["1001_11", "1001_12", "1001_164"]);
    assert_eq!(
        newest.keys().map(String::as_str).collect::<Vec<_>>(),
        ["1001_11", "1001_12", "1001_164"],
        "only the newest queued plan may reach the worker"
    );
    assert_eq!(
        desired_windows(&fixture.handle),
        vec![
            "1001_11".to_owned(),
            "1001_12".to_owned(),
            "1001_164".to_owned()
        ]
    );
    // The retry arrives after the applied batch drained (channel receipt
    // proves the worker took the slot batch, so the slot is empty). The
    // newest plan's accepted frames are the app's retained native facts, so
    // 11 and 12 read back their own unchanged geometry instead of the
    // pre-write shapes. It applies normally, proving the coherence count
    // compensated instead of wedging open (a leak refuses this forever).
    let r11 = newest["1001_11"];
    let r12 = newest["1001_12"];
    assert_eq!(
        fixture.handle.submit_scoped_observation(obs(
            APP_A,
            generation,
            68,
            vec![
                win(11, r11.0, r11.1, r11.2, r11.3),
                win(12, r12.0, r12.1, r12.2, r12.3),
                win(200, 1280, 0, 640, 1080),
            ],
            Some(11),
            revision,
        )),
        SubmitOutcome::Accepted
    );
    flush(&fixture.handle);
    let diagnostics = fixture.handle.diagnostics();
    assert_eq!(
        diagnostics
            .core_replies
            .get("reconcile-accepted")
            .copied()
            .unwrap_or(0),
        3,
        "the retry must apply: {:?}",
        diagnostics.core_replies
    );
    assert_eq!(diagnostics.frames_coalesced, 0);
    assert_eq!(
        collect_applied_exact(&fixture, &["1001_11", "1001_12", "1001_200"]),
        vec![
            "1001_11".to_owned(),
            "1001_12".to_owned(),
            "1001_200".to_owned()
        ],
        "the retry plan may reach the worker"
    );
    assert_eq!(
        desired_windows(&fixture.handle),
        vec![
            "1001_11".to_owned(),
            "1001_12".to_owned(),
            "1001_200".to_owned()
        ]
    );
    shutdown_clean(&fixture);
}

#[test]
fn stale_queued_observation_never_blocks_newest() {
    // Peek-and-classify end to end: a queued observation that will drop
    // as out-of-order must not suppress the fresher dispatch ahead of its
    // own drop — a drop dispatches no successor, so blocking on it would
    // stall convergence with no recovery. The stale mark still fences the
    // parked flight; the fresh successor applies newest-only.
    let fixture = start(test_config());
    let revision = fixture
        .handle
        .update_topology_with(single_display_snapshot(), &user_space);
    let generation = fixture.handle.launch_app(APP_A).expect("launch");
    assert_eq!(
        fixture.handle.submit_scoped_observation(obs(
            APP_A,
            generation,
            1,
            vec![win(11, 0, 0, 1920, 1080)],
            Some(11),
            revision,
        )),
        SubmitOutcome::Accepted
    );
    flush(&fixture.handle);
    let baseline = wait_applied(&fixture);
    assert_eq!(baseline.window, "1001_11");
    assert!(drain_applied(&fixture).is_empty());

    let (flight_open_rx, proceed_tx) = park_first_flight(&fixture.handle);
    assert_eq!(
        fixture.handle.submit_scoped_observation(obs(
            APP_A,
            generation,
            2,
            vec![win(11, 0, 0, 960, 1080), win(12, 960, 0, 960, 1080)],
            Some(11),
            revision,
        )),
        SubmitOutcome::Accepted
    );
    flight_open_rx
        .recv_timeout(WAIT_TIMEOUT)
        .expect("flight must open");
    // Fresh truth races in, then a duplicate of the already-incorporated
    // baseline (per-app sequence 1): the engine will drop it as
    // out-of-order, but its submit already moved the shared mark.
    assert_eq!(
        fixture.handle.submit_scoped_observation(obs(
            APP_A,
            generation,
            3,
            vec![
                win(11, 0, 0, 640, 1080),
                win(12, 640, 0, 640, 1080),
                win(13, 1280, 0, 640, 1080),
            ],
            Some(11),
            revision,
        )),
        SubmitOutcome::Accepted
    );
    assert_eq!(
        fixture.handle.submit_scoped_observation(obs(
            APP_A,
            generation,
            1,
            vec![win(11, 0, 0, 1920, 1080)],
            Some(11),
            revision,
        )),
        SubmitOutcome::Accepted
    );
    proceed_tx
        .send(())
        .expect("engine must be parked mid-flight");
    flush(&fixture.handle);
    fixture.handle.set_midflight_hook_for_test(None);

    // The parked flight refused (fenced by both later marks); the fresh
    // successor applied despite the stale job still queued at its gate;
    // the stale job then dropped without dispatching.
    let diagnostics = fixture.handle.diagnostics();
    assert_eq!(
        diagnostics
            .core_replies
            .get("reconcile-refused-stale-observation")
            .copied()
            .unwrap_or(0),
        1,
        "only the parked flight must refuse: {:?}",
        diagnostics.core_replies
    );
    assert_eq!(
        diagnostics
            .core_replies
            .get("reconcile-accepted")
            .copied()
            .unwrap_or(0),
        2,
        "baseline plus newest must apply: {:?}",
        diagnostics.core_replies
    );
    assert!(
        diagnostics.stale_dropped >= 1,
        "the duplicate must drop out-of-order: {diagnostics:?}"
    );
    assert_eq!(diagnostics.frames_coalesced, 0);
    assert_eq!(
        collect_applied_exact(&fixture, &["1001_11", "1001_12", "1001_13"]),
        vec![
            "1001_11".to_owned(),
            "1001_12".to_owned(),
            "1001_13".to_owned()
        ],
        "only the newest plan may reach the worker"
    );
    assert_eq!(
        desired_windows(&fixture.handle),
        vec![
            "1001_11".to_owned(),
            "1001_12".to_owned(),
            "1001_13".to_owned()
        ]
    );
    shutdown_clean(&fixture);
}

#[test]
fn diagnostic_condition_wait_wakes_without_app_worker() {
    // No apps launched: no workers, no observation traffic. A waiter
    // parked on the shared condition must still wake the moment the input
    // thread's own ignored-increment notifies — proving the wake is
    // carried by the actual state mutation, with no worker idle passes and
    // no missed wake in either arm-then-mutate order (the waiter rechecks
    // under the same lock, so a pre-park mutation returns immediately and
    // a post-park mutation notifies).
    let fixture = start(test_config());
    assert!(
        fixture.handle.app_generation(APP_A).is_none(),
        "no app worker exists in this leg"
    );
    let handle = fixture.handle.clone();
    let (ready_tx, ready_rx) = mpsc::channel::<()>();
    let waiter = std::thread::spawn(move || {
        let start = std::time::Instant::now();
        let _ = ready_tx.send(());
        let result = handle
            .wait_diagnostics_for_test(WAIT_TIMEOUT, |diagnostics| diagnostics.input_ignored >= 1);
        (result.is_some(), start.elapsed())
    });
    ready_rx
        .recv_timeout(WAIT_TIMEOUT)
        .expect("waiter must reach its wait");
    // Modifierless key: matches no chord, so the input thread ignores it
    // (counted) without ever touching the engine queue.
    fixture
        .input_tx
        .send(RawKeyEvent {
            kind: TapKeyKind::KeyDown,
            flags: 0,
            key_code: 0x09,
            tap_us: 0,
        })
        .expect("send key");
    let (woke, elapsed) = waiter.join().expect("waiter joins");
    assert!(
        woke,
        "condition wait must wake on the input-ignored mutation"
    );
    assert!(
        elapsed < Duration::from_secs(2),
        "wake must be prompt on mutation, not a poll cadence: {elapsed:?}"
    );
    shutdown_clean(&fixture);
}

#[test]
fn blocked_apply_fence_reports_unsettled() {
    // A worker parked inside a gated apply must NOT fence as settled: the
    // fence reports `false` while blocked (a blocked fence is observable,
    // never silently ignored), then settles once released. Guards the
    // asserting `settle_known` against ever treating a blocked fence as
    // success.
    let fixture = start(test_config());
    fixture
        .handle
        .update_topology_with(single_display_snapshot(), &user_space);
    configure_snapshot(&fixture, APP_A, vec![win(11, 0, 0, 960, 1080)]);
    let gate = Arc::new(Gate {
        released: Mutex::new(false),
        cond: Condvar::new(),
    });
    fixture
        .ax
        .gates
        .lock()
        .expect("mutex")
        .insert(APP_A, Arc::clone(&gate));
    fixture.handle.launch_app(APP_A).expect("launch");
    flush(&fixture.handle);
    let generation = fixture.handle.app_generation(APP_A).expect("live");
    assert!(
        !fixture
            .handle
            .wait_app_settled_for_test(APP_A, generation, Duration::from_millis(300)),
        "a worker blocked inside apply must not fence settled"
    );
    *gate.released.lock().expect("mutex") = true;
    gate.cond.notify_all();
    assert!(
        fixture
            .handle
            .wait_app_settled_for_test(APP_A, generation, WAIT_TIMEOUT),
        "the released worker must settle"
    );
    let applied = wait_applied(&fixture);
    assert_eq!(applied.window, "1001_11");
    shutdown_clean(&fixture);
}
