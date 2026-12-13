//! Phase 1 threading/lifecycle integration tests (offline, portable).
//!
//! Deterministic fakes drive the runtime through its public typed handoffs:
//! barriers and channels synchronize threads, never timing luck. Every test
//! observes actual core outputs (frame plans, focus/move replies) rather
//! than bare counters. No live AX, no taps, no Spaces, no desktop effects.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{
    Arc, Condvar, Mutex,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::time::Duration;

use tiler_macos::config::ProbeModifier;
use tiler_macos::ffi::{DisplayRect, MainWakeSignal, NsDisplay, SlsDisplayRow};
use tiler_macos::input::cg_flag_bits;
use tiler_macos::input_match::TapKeyKind;
#[cfg(unix)]
use tiler_macos::runtime::IntentStoreMode;
use tiler_macos::runtime::{
    AxCompletion, FocusCommand, FrameCommand, InputDirection, ObservedWindow, Runtime,
    RuntimeConfig, RuntimeHandle, ScopedBackendSnapshot, ScopedObservation, ScopedWindowMeta,
    ShutdownOutcome, StartupError, SubmitOutcome, TerminateOutcome, TopologyMode, WorkerReadiness,
};
use tiler_macos::runtime_backend::{
    AxBackend, AxBackendFactory, InputSource, InputSourceFactory, RawKeyEvent,
};
use tiler_macos::runtime_log::{LogEvent, LogSink};
use tiler_macos::topology;

// -- Fakes ---------------------------------------------------------------------

const APP_A: u32 = 1001;
const APP_B: u32 = 1002;
const FLUSH_TIMEOUT: Duration = Duration::from_secs(5);
const WAIT_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone)]
struct AppliedRecord {
    pid: u32,
    generation: u64,
    cmd_id: u64,
    window: String,
    rect: (i32, i32, i32, i32),
}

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
    /// Focus-dispatch entry edges (signalled before any gate wait).
    focus_entered_tx: mpsc::Sender<EnteredRecord>,
    gates: Mutex<BTreeMap<u32, Arc<Gate>>>,
    create_gates: Mutex<BTreeMap<u32, Arc<Gate>>>,
    /// Wake-driven observation pumps: a worker blocked here wakes
    /// immediately on send; the bound only caps stop latency.
    poll_gates: Mutex<BTreeMap<u32, Arc<Gate>>>,
    /// Focus-dispatch gates: a worker blocked here has already taken its
    /// latest focus command, so the published outbox row cannot retire
    /// until the test releases it.
    focus_gates: Mutex<BTreeMap<u32, Arc<Gate>>>,
    /// Scripted owner-thread selected-focus evidence per pid: the fixture's
    /// own truthful frontmost/focused pair for the lifetime it establishes
    /// (absent = unknown, never a guessed read). The pre-dispatch baseline
    /// gate and the post-dispatch foreground proof both read this.
    focus_evidence: Mutex<BTreeMap<u32, (u32, Option<u32>)>>,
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
    /// Backend-exit edge, one entry per owning-worker teardown (Drop runs
    /// on the worker thread itself, including panic unwind): the loop
    /// already exited, so no further backend dispatch is possible after
    /// the entry for a pid lands. Unbounded: sends never block teardown.
    exit_tx: mpsc::Sender<u32>,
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

impl Drop for FakeAxBackend {
    fn drop(&mut self) {
        // Whole-thread exit edge: runs on the owning worker as its last
        // user-code action (normal teardown and panic unwind alike).
        let _ = self.inner.exit_tx.send(self.pid);
    }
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
        AxCompletion::Applied {
            elapsed_ms: 0,
            readback_xywh: None,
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

    fn dispatch_focus(&mut self, cmd: &FocusCommand) -> AxCompletion {
        // Entry is signalled before any gate wait: tests rendezvous with a
        // worker that already took its latest focus command, whose
        // published outbox row therefore cannot retire yet.
        let _ = self.inner.focus_entered_tx.send(EnteredRecord {
            pid: cmd.pid,
            cmd_id: cmd.request_id,
        });
        let gate = self
            .inner
            .focus_gates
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
        // Same honest refusal as the trait default: the fake has no native
        // focus lane, so the mechanical outcome stays not-called.
        AxCompletion::Failed {
            reason: "focus dispatch unsupported by backend".to_owned(),
        }
    }

    fn selected_focus_evidence(&mut self) -> Option<(u32, Option<u32>)> {
        self.inner
            .focus_evidence
            .lock()
            .expect("mutex")
            .get(&self.pid)
            .copied()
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
        let revision = self.bound.ok_or_else(|| {
            format!(
                "pid {}: no native context bound for scoped snapshot",
                self.pid
            )
        })?;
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
    /// Input-thread exit edge (Drop runs on the owner thread, including
    /// panic unwind). `None` where the test never waits for the exit.
    exit_tx: Option<mpsc::Sender<()>>,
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
            exit: self.exit_tx.clone(),
        }))
    }

    fn describe(&self) -> &'static str {
        "fake-channel-input"
    }
}

struct FakeInputSource {
    rx: mpsc::Receiver<RawKeyEvent>,
    panic: bool,
    exit: Option<mpsc::Sender<()>>,
}

impl Drop for FakeInputSource {
    fn drop(&mut self) {
        // Input-owner exit edge (normal return and panic unwind alike).
        if let Some(exit) = self.exit.as_ref() {
            let _ = exit.send(());
        }
    }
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

struct Fixture {
    handle: RuntimeHandle,
    ax: Arc<FakeAxInner>,
    applied_rx: mpsc::Receiver<AppliedRecord>,
    entered_rx: mpsc::Receiver<EnteredRecord>,
    focus_entered_rx: mpsc::Receiver<EnteredRecord>,
    input_tx: mpsc::Sender<RawKeyEvent>,
    /// Backend-exit edges, one per owning-worker teardown.
    exit_rx: mpsc::Receiver<u32>,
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
    let (focus_entered_tx, focus_entered_rx) = mpsc::channel::<EnteredRecord>();
    let (input_tx, input_rx) = mpsc::channel::<RawKeyEvent>();
    let (exit_tx, exit_rx) = mpsc::channel::<u32>();
    let ax = Arc::new(FakeAxInner {
        applied_tx,
        entered_tx,
        focus_entered_tx,
        gates: Mutex::new(BTreeMap::new()),
        create_gates: Mutex::new(BTreeMap::new()),
        poll_gates: Mutex::new(BTreeMap::new()),
        focus_gates: Mutex::new(BTreeMap::new()),
        focus_evidence: Mutex::new(BTreeMap::new()),
        scoped: Mutex::new(BTreeMap::new()),
        snapshot_fail: Mutex::new(BTreeSet::new()),
        poll_inboxes: Mutex::new(BTreeMap::new()),
        worker_wakes: Mutex::new(BTreeMap::new()),
        panic_pids: Mutex::new(BTreeSet::new()),
        fail_create: AtomicBool::new(false),
        timeout_once: Mutex::new(BTreeSet::new()),
        fail_status_once: Mutex::new(BTreeSet::new()),
        shutdown_fail: Mutex::new(BTreeSet::new()),
        exit_tx,
    });
    let input = Arc::new(FakeInputFactory {
        rx: Mutex::new(Some(input_rx)),
        panic_on_next: AtomicBool::new(false),
        fail_create: AtomicBool::new(false),
        create_gate: Mutex::new(None),
        exit_tx: None,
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
        focus_entered_rx,
        input_tx,
        exit_rx,
    }
}

fn gate_app(fixture: &Fixture, pid: u32) -> Arc<Gate> {
    let gate = Arc::new(Gate {
        released: Mutex::new(false),
        cond: Condvar::new(),
    });
    fixture
        .ax
        .gates
        .lock()
        .expect("mutex")
        .insert(pid, Arc::clone(&gate));
    gate
}

fn release_gate(gate: &Gate) {
    *gate.released.lock().expect("mutex") = true;
    gate.cond.notify_all();
}

fn gate_create_app(fixture: &Fixture, pid: u32) -> Arc<Gate> {
    let gate = Arc::new(Gate {
        released: Mutex::new(false),
        cond: Condvar::new(),
    });
    fixture
        .ax
        .create_gates
        .lock()
        .expect("mutex")
        .insert(pid, Arc::clone(&gate));
    gate
}

fn gate_poll_app(fixture: &Fixture, pid: u32) -> Arc<Gate> {
    let gate = Arc::new(Gate {
        released: Mutex::new(false),
        cond: Condvar::new(),
    });
    fixture
        .ax
        .poll_gates
        .lock()
        .expect("mutex")
        .insert(pid, Arc::clone(&gate));
    gate
}

fn gate_focus_app(fixture: &Fixture, pid: u32) -> Arc<Gate> {
    let gate = Arc::new(Gate {
        released: Mutex::new(false),
        cond: Condvar::new(),
    });
    fixture
        .ax
        .focus_gates
        .lock()
        .expect("mutex")
        .insert(pid, Arc::clone(&gate));
    gate
}

/// Wait until the owning worker has taken a focus command and entered its
/// dispatch (the published outbox row is guaranteed to still be queued).
fn wait_focus_entered(fixture: &Fixture) -> EnteredRecord {
    fixture
        .focus_entered_rx
        .recv_timeout(WAIT_TIMEOUT)
        .expect("no focus dispatch entry")
}

/// Attest the fixture's own truthful selected-oracle read for one pid: the
/// app-local focused window the test actually observed. The pre-dispatch
/// baseline gate compares it against the observed-focus prior the core
/// published, so a match proceeds and a mismatch/absence refuses (never a
/// fabricated proof).
fn attest_focus(fixture: &Fixture, pid: u32, wid: u32) {
    fixture
        .ax
        .focus_evidence
        .lock()
        .expect("mutex")
        .insert(pid, (pid, Some(wid)));
}

/// Install explicit owner-read facts directly on a fake (for runtimes built
/// without a [`Fixture`], such as the collect-sink tests). The owner read is
/// the only carrier for a write's completion: the startup publication and
/// the post-write paired read both report exactly these facts.
fn install_snapshot(ax: &FakeAxInner, pid: u32, windows: Vec<ObservedWindow>) {
    ax.scoped
        .lock()
        .expect("mutex")
        .insert(pid, backend_snapshot(windows, None));
}

/// Explicit snapshot content for one pid (startup + readback source).
/// Configuring — even with an empty vec — is what lets the worker publish.
fn configure_snapshot(fixture: &Fixture, pid: u32, windows: Vec<ObservedWindow>) {
    install_snapshot(&fixture.ax, pid, windows);
}

/// Explicit snapshot content with known focus (startup + readback source).
/// The store legs must match what the backend stream reports for the same
/// native instant: a readback compared against the last published state
/// differs honestly when focus knowledge differs, so a focused stream needs
/// a focused store.
fn configure_snapshot_focused(
    fixture: &Fixture,
    pid: u32,
    windows: Vec<ObservedWindow>,
    focused: Option<u32>,
) {
    fixture
        .ax
        .scoped
        .lock()
        .expect("mutex")
        .insert(pid, backend_snapshot(windows, focused));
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

/// Proven-windowless observation: the app is the frontmost owner and its
/// selected-oracle read is genuine NoValue. `obs(.., None, ..)` cannot carry
/// this distinction (it reports unknown foreground), and only the proven
/// shape lets the adapter stamp `foreground_known` with empty focus, which
/// the core needs to originate a positive-close request.
fn windowless_obs(pid: u32, generation: u64, seq: u64, revision: u64) -> ScopedObservation {
    ScopedObservation {
        pid,
        generation,
        seq,
        windows: Vec::new(),
        focused_wid: None,
        revision,
        frontmost_pid: Some(pid),
        ax_focus: Some((pid, None)),
        cg_owned: false,
        meta: Vec::new(),
        cg_complete: true,
        cg_owner_wids: Vec::new(),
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

fn wait_entered(fixture: &Fixture, pid: u32) -> EnteredRecord {
    let deadline = std::time::Instant::now() + WAIT_TIMEOUT;
    loop {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        if remaining.is_zero() {
            panic!("no AX entry for pid {pid}");
        }
        match fixture.entered_rx.recv_timeout(remaining) {
            Ok(record) if record.pid == pid => return record,
            Ok(_) => continue,
            Err(_) => panic!("no AX entry for pid {pid}"),
        }
    }
}

fn drain_entered(fixture: &Fixture) {
    while fixture.entered_rx.try_recv().is_ok() {}
}

/// Poll diagnostics until `wanted` holds or the bound expires. Parks on
/// the shared condition until the awaited mutation notifies - every
/// awaited counter pairs with a ring/count/forward notification in its
/// causal chain (reply/completion counts, publications, skips, forwards,
/// ignored input, desired commits) - never a poll. The bound is a genuine
/// failure bound, never an ignored timeout.
fn wait_diagnostics(
    handle: &RuntimeHandle,
    wanted: impl Fn(&tiler_macos::runtime::RuntimeDiagnostics) -> bool,
    what: &str,
) -> tiler_macos::runtime::RuntimeDiagnostics {
    handle
        .wait_diagnostics_for_test(WAIT_TIMEOUT, wanted)
        .unwrap_or_else(|| {
            panic!(
                "diagnostics never showed {what}: {:?}",
                handle.diagnostics()
            )
        })
}

/// Park on the shared condition until the lifecycle ring shows `wanted`
/// (every ring append notifies) or the bound expires. Engine-consume
/// evidence only: worker-side counters and queued submits never satisfy
/// this.
fn wait_log_entries(
    handle: &RuntimeHandle,
    wanted: impl Fn(&[tiler_macos::runtime::LifecycleLogEntry]) -> bool,
    what: &str,
) -> Vec<tiler_macos::runtime::LifecycleLogEntry> {
    handle
        .wait_log_for_test(WAIT_TIMEOUT, wanted)
        .unwrap_or_else(|| panic!("log never showed {what}: {:?}", handle.log_snapshot()))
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

/// Collect applied records until every wanted per-PID command id has
/// arrived (deadline-bounded). Single-plan lifetimes only: every emission is
/// applied exactly once there, so the rendezvous is exact and stale reads
/// are impossible. (Multi-plan tests use rect-convergence instead, because
/// latest-wins may coalesce takes.) Records for other PIDs are kept, never
/// dropped.
fn collect_for_pids(fixture: &Fixture, wants: &[(u32, Vec<u64>)]) -> Vec<AppliedRecord> {
    let deadline = std::time::Instant::now() + WAIT_TIMEOUT;
    let mut out = Vec::new();
    let mut seen: BTreeMap<u32, BTreeSet<u64>> = BTreeMap::new();
    let satisfied = |seen: &BTreeMap<u32, BTreeSet<u64>>| {
        wants.iter().all(|(pid, ids)| {
            ids.iter()
                .all(|id| seen.get(pid).is_some_and(|set| set.contains(id)))
        })
    };
    while !satisfied(&seen) && std::time::Instant::now() < deadline {
        if let Ok(record) = fixture.applied_rx.recv_timeout(Duration::from_millis(50)) {
            seen.entry(record.pid).or_default().insert(record.cmd_id);
            out.push(record);
        }
    }
    assert!(
        satisfied(&seen),
        "wanted applies never arrived (wants {wants:?}, seen {seen:?})"
    );
    out
}

fn flags(modifier: ProbeModifier) -> u64 {
    cg_flag_bits(modifier).0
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

fn key(kind: TapKeyKind, key_flags: u64, key_code: u32) -> RawKeyEvent {
    RawKeyEvent {
        kind,
        flags: key_flags,
        key_code,
        tap_us: 0,
    }
}

fn focus_key() -> RawKeyEvent {
    key(TapKeyKind::KeyDown, flags(ProbeModifier::Ctrl), 0x04)
}

fn move_key() -> RawKeyEvent {
    key(TapKeyKind::KeyDown, flags(ProbeModifier::Ctrl), 0x05)
}

/// Wait until the input owner has classified `forwarded`/`ignored` events,
/// then flush the engine. The wait is required: input sources forward
/// asynchronously behind the test thread, so a bare flush would race
/// forwarding and prove nothing about the sent events.
fn send_input_and_flush(fixture: &Fixture, events: &[RawKeyEvent], forwarded: u64, ignored: u64) {
    for event in events {
        fixture.input_tx.send(*event).expect("input send");
    }
    wait_diagnostics(
        &fixture.handle,
        |d| d.input_forwarded >= forwarded && d.input_ignored >= ignored,
        "input classification",
    );
    flush(&fixture.handle);
}

/// Relaunch after terminate/stop: the previous generation may need a
/// moment to exit its in-flight apply even though stop is set. Retry only
/// on the honest overlap refusal, with a bounded deadline; any other
/// outcome (including success) returns immediately.
fn relaunch(handle: &RuntimeHandle, pid: u32) -> u64 {
    let deadline = std::time::Instant::now() + WAIT_TIMEOUT;
    loop {
        match handle.launch_app(pid) {
            Ok(generation) => return generation,
            Err(StartupError::PreviousGenerationRunning { .. }) => {
                if std::time::Instant::now() >= deadline {
                    panic!("previous generation for pid {pid} never exited");
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(other) => panic!("relaunch failed: {other:?}"),
        }
    }
}

fn shutdown_clean(fixture: &Fixture) {
    let report = fixture.handle.shutdown(Duration::from_secs(5));
    assert_eq!(
        report.outcome,
        ShutdownOutcome::Clean,
        "expected clean shutdown, got {report:?}"
    );
}

// -- Tests ---------------------------------------------------------------------

#[test]
fn reconcile_drives_frame_plan_to_workers() {
    let fixture = start(test_config());
    let revision = fixture
        .handle
        .update_topology_with(single_display_snapshot(), &user_space);
    let generation = fixture.handle.launch_app(APP_A).expect("launch");
    assert_eq!(fixture.handle.app_generation(APP_A), Some(generation));

    fixture.handle.submit_scoped_observation(obs(
        APP_A,
        generation,
        1,
        vec![win(11, 0, 0, 960, 1080), win(12, 960, 0, 960, 1080)],
        Some(11),
        revision,
    ));
    flush(&fixture.handle);

    // Actual core output: two desired frames, one per window.
    let desired = fixture.handle.last_desired_geometry();
    assert_eq!(desired.len(), 2, "core must plan both windows: {desired:?}");
    let mut names: Vec<&str> = desired.iter().map(|f| f.window.as_str()).collect();
    names.sort_unstable();
    assert_eq!(names, vec!["1001_11", "1001_12"]);

    // Workers actuate exactly the planned frames.
    let first = wait_applied(&fixture);
    let second = wait_applied(&fixture);
    let mut applied = [first, second];
    applied.sort_by(|a, b| a.window.cmp(&b.window));
    // Per-app command sequencing starts at 1 for the first plan.
    assert_eq!(
        applied.iter().map(|r| r.cmd_id).collect::<Vec<_>>(),
        vec![1, 2]
    );
    for (record, frame) in applied.iter().zip(desired.iter()) {
        assert_eq!(record.window, frame.window);
        assert_eq!(
            record.rect,
            (frame.x, frame.y, frame.w, frame.h),
            "worker must apply the planned rect"
        );
        assert_eq!(record.generation, generation);
    }

    let diagnostics = fixture.handle.diagnostics();
    assert!(
        diagnostics.core_replies.contains_key("reconcile-accepted")
            || diagnostics.core_replies.contains_key("reconcile-consumed"),
        "expected a reconcile plan reply: {:?}",
        diagnostics.core_replies
    );
    assert!(diagnostics.frames_emitted >= 2);
    // Reconcile plans geometry but never dispatches native focus.
    assert!(
        fixture.handle.drain_focus_requests().is_empty(),
        "reconcile must not dispatch focus"
    );
    shutdown_clean(&fixture);
}

#[test]
fn hung_app_cannot_stall_engine_input_or_other_app() {
    let fixture = start(test_config());
    let gate = gate_app(&fixture, APP_A);
    let revision = fixture
        .handle
        .update_topology_with(single_display_snapshot(), &user_space);
    let gen_a = fixture.handle.launch_app(APP_A).expect("launch A");
    let gen_b = fixture.handle.launch_app(APP_B).expect("launch B");

    // A takes its first frame set and blocks inside AX. The rendezvous is
    // deterministic: nothing else is submitted until A entered apply.
    fixture.handle.submit_scoped_observation(obs(
        APP_A,
        gen_a,
        1,
        vec![win(11, 0, 0, 480, 1080), win(12, 480, 0, 480, 1080)],
        Some(11),
        revision,
    ));
    flush(&fixture.handle);
    let entered_a = wait_entered(&fixture, APP_A);
    assert_eq!(entered_a.pid, APP_A);
    assert_eq!(entered_a.cmd_id, 1, "first plan starts the sequence");

    // While A is hung, the engine, input, and B all progress. The flush
    // itself proves the engine is not stalled by A.
    fixture.handle.submit_scoped_observation(obs(
        APP_B,
        gen_b,
        1,
        vec![win(21, 960, 0, 480, 1080), win(22, 1440, 0, 480, 1080)],
        Some(21),
        revision,
    ));
    send_input_and_flush(&fixture, &[focus_key()], 1, 0);

    // B progresses: its frames are applied while A is still blocked.
    let mut b_windows: BTreeSet<String> = BTreeSet::new();
    let deadline = std::time::Instant::now() + WAIT_TIMEOUT;
    while b_windows.len() < 2 && std::time::Instant::now() < deadline {
        if let Ok(record) = fixture.applied_rx.recv_timeout(Duration::from_millis(50)) {
            assert_eq!(record.pid, APP_B, "only B may apply while A is hung");
            b_windows.insert(record.window);
        }
    }
    assert_eq!(b_windows.len(), 2, "B must fully progress while A is hung");

    let diagnostics = fixture.handle.diagnostics();
    assert!(diagnostics.input_forwarded >= 1, "input must progress");
    assert!(diagnostics.engine_jobs_processed >= 4);

    // Release A: it finishes its in-flight set, then actuates every newer
    // set until it converges to the latest desired state.
    release_gate(&gate);
    let deadline = std::time::Instant::now() + WAIT_TIMEOUT;
    let mut seen: BTreeMap<String, (i32, i32, i32, i32)> = BTreeMap::new();
    loop {
        let desired = fixture.handle.last_desired_geometry();
        while let Ok(record) = fixture.applied_rx.try_recv() {
            if record.pid == APP_A {
                seen.insert(record.window, record.rect);
            }
        }
        let converged = !desired.is_empty()
            && desired
                .iter()
                .filter(|f| f.window.starts_with("1001_"))
                .all(|f| seen.get(&f.window) == Some(&(f.x, f.y, f.w, f.h)));
        if converged {
            break;
        }
        // No sleep or spin: block for the next backend dispatch (a channel
        // wait is causal). An empty bound means the worker stalled, which
        // is the failure the panic reports.
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        assert!(
            !remaining.is_zero(),
            "released app never converged: desired={desired:?} seen={seen:?}"
        );
        match fixture.applied_rx.recv_timeout(remaining) {
            Ok(record) => {
                if record.pid == APP_A {
                    seen.insert(record.window, record.rect);
                }
            }
            Err(_) => panic!("released app never converged: desired={desired:?} seen={seen:?}"),
        }
    }
    shutdown_clean(&fixture);
}

#[test]
fn terminate_mid_command_rejects_late_result() {
    let fixture = start(test_config());
    let gate = gate_app(&fixture, APP_A);
    let revision = fixture
        .handle
        .update_topology_with(single_display_snapshot(), &user_space);
    let gen_a = fixture.handle.launch_app(APP_A).expect("launch A");
    let gen_b = fixture.handle.launch_app(APP_B).expect("launch B");

    fixture.handle.submit_scoped_observation(obs(
        APP_A,
        gen_a,
        1,
        vec![win(11, 0, 0, 960, 1080), win(12, 960, 0, 960, 1080)],
        Some(11),
        revision,
    ));
    flush(&fixture.handle);
    // A has taken the two-command desired set and is blocked inside the
    // first apply.
    let entered = wait_entered(&fixture, APP_A);
    assert_eq!(entered.pid, APP_A);
    assert_eq!(entered.cmd_id, 1);

    let TerminateOutcome::Terminated { generation } = fixture.handle.terminate_app(APP_A) else {
        panic!("terminate must succeed");
    };
    assert_eq!(generation, gen_a);
    assert_eq!(fixture.handle.app_generation(APP_A), Some(generation));

    // Per-command fence: the in-flight first call may finish, but the
    // remainder of the taken batch must never start. Exactly one backend
    // dispatch truth arrives for A.
    release_gate(&gate);
    let late = wait_applied(&fixture);
    assert_eq!(late.pid, APP_A, "backend dispatch truth still arrives");
    // The finished call reports honestly, but the engine rejects the late
    // result for the terminated generation — and the fenced remainder is
    // invalidated worker-side. Both are asynchronous: the barrier proves the
    // result lane drained, and the counter proves the remainder never ran.
    flush(&fixture.handle);
    let diagnostics = wait_diagnostics(
        &fixture.handle,
        |d| d.terminated_invalidated >= 2,
        "late-result and fenced-remainder invalidation",
    );
    assert!(
        diagnostics.terminated_invalidated >= 2,
        "late result and fenced remainder must be invalidated: {diagnostics:?}"
    );
    assert!(
        fixture.applied_rx.try_recv().is_err(),
        "no second command from the taken batch may start after stop"
    );

    // Unaffected apps remain operational.
    fixture.handle.submit_scoped_observation(obs(
        APP_B,
        gen_b,
        1,
        vec![win(21, 0, 0, 1920, 1080)],
        Some(21),
        revision,
    ));
    flush(&fixture.handle);
    let applied_b = wait_applied(&fixture);
    assert_eq!(applied_b.pid, APP_B);
    shutdown_clean(&fixture);
}

#[test]
fn out_of_order_observations_cannot_regress_state() {
    let fixture = start(test_config());
    let revision = fixture
        .handle
        .update_topology_with(single_display_snapshot(), &user_space);
    let generation = fixture.handle.launch_app(APP_A).expect("launch");

    // Newer sequence first: two windows.
    fixture.handle.submit_scoped_observation(obs(
        APP_A,
        generation,
        2,
        vec![win(11, 0, 0, 960, 1080), win(12, 960, 0, 960, 1080)],
        Some(11),
        revision,
    ));
    flush(&fixture.handle);
    // Older sequence arrives late and must be rejected.
    fixture.handle.submit_scoped_observation(obs(
        APP_A,
        generation,
        1,
        vec![win(11, 0, 0, 1920, 1080)],
        Some(11),
        revision,
    ));
    flush(&fixture.handle);

    let diagnostics = fixture.handle.diagnostics();
    assert!(
        diagnostics.stale_dropped >= 1,
        "out-of-order observation must be rejected: {diagnostics:?}"
    );
    // Actual core state still reflects the newer observation.
    let desired = fixture.handle.last_desired_geometry();
    assert_eq!(
        desired.len(),
        2,
        "plan must still cover both windows: {desired:?}"
    );
    let applied = vec![wait_applied(&fixture), wait_applied(&fixture)];
    assert!(
        applied
            .iter()
            .all(|r| r.window == "1001_11" || r.window == "1001_12"),
        "only the newer observation may actuate: {applied:?}"
    );
    shutdown_clean(&fixture);
}

#[test]
fn stop_during_blocked_work_is_bounded_then_reaps() {
    let fixture = start(test_config());
    let gate = gate_app(&fixture, APP_A);
    let revision = fixture
        .handle
        .update_topology_with(single_display_snapshot(), &user_space);
    let generation = fixture.handle.launch_app(APP_A).expect("launch");
    fixture.handle.submit_scoped_observation(obs(
        APP_A,
        generation,
        1,
        vec![win(11, 0, 0, 1920, 1080)],
        Some(11),
        revision,
    ));
    flush(&fixture.handle);
    let _ = wait_entered(&fixture, APP_A);

    // Bounded dirty shutdown while the worker is blocked in AX.
    let start = std::time::Instant::now();
    let report = fixture.handle.shutdown(Duration::from_millis(300));
    assert_eq!(report.outcome, ShutdownOutcome::DirtyTimeout, "{report:?}");
    assert!(
        start.elapsed() < Duration::from_secs(5),
        "shutdown must respect the deadline: {:?}",
        start.elapsed()
    );
    assert!(report.retained >= 1, "timed-out handle must be retained");
    assert!(!fixture.handle.is_running());

    // Admission is closed after stop, independent of queue state.
    assert_eq!(
        fixture
            .handle
            .submit_scoped_observation(obs(APP_A, generation, 2, vec![], None, revision)),
        SubmitOutcome::AdmissionClosed
    );

    // The blocked generation still executes: replacement is refused.
    // (Admission is closed here, so this is covered by the flag; the
    // overlapping-replacement path is exercised in its own test.)

    // Release the backend; the retained handle becomes reapeable.
    release_gate(&gate);
    let deadline = std::time::Instant::now() + WAIT_TIMEOUT;
    let reap = loop {
        let reap = fixture.handle.reap();
        if reap.remaining == 0 || std::time::Instant::now() >= deadline {
            break reap;
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(reap.remaining, 0, "released handle must reap: {reap:?}");
    assert!(reap.reaped >= 1);

    // The terminal report is cached exactly: a repeated stop replays it
    // instead of hiding the timeout behind `AlreadyStopped`.
    let again = fixture.handle.shutdown(Duration::from_secs(1));
    assert_eq!(again, report, "terminal report must replay exactly");
}

#[test]
fn idle_never_terminates_and_wakes_on_new_data() {
    let fixture = start(test_config());
    let revision = fixture
        .handle
        .update_topology_with(single_display_snapshot(), &user_space);
    let generation = fixture.handle.launch_app(APP_A).expect("launch");
    // Liveness without any timing oracle: admission open plus a barrier
    // round-trip proves the idle runtime stays alive and wakes.
    assert!(fixture.handle.is_running(), "idle runtime must stay alive");
    assert!(
        fixture.handle.flush(FLUSH_TIMEOUT),
        "idle runtime must wake"
    );

    fixture.handle.submit_scoped_observation(obs(
        APP_A,
        generation,
        1,
        vec![win(11, 0, 0, 1920, 1080)],
        Some(11),
        revision,
    ));
    flush(&fixture.handle);
    let applied = wait_applied(&fixture);
    assert_eq!(applied.window, "1001_11");
    shutdown_clean(&fixture);
}

#[test]
fn ax_panic_is_never_a_clean_stop() {
    let fixture = start(test_config());
    let revision = fixture
        .handle
        .update_topology_with(single_display_snapshot(), &user_space);
    let generation = fixture.handle.launch_app(APP_A).expect("launch");
    fixture.ax.panic_pids.lock().expect("mutex").insert(APP_A);
    fixture.handle.submit_scoped_observation(obs(
        APP_A,
        generation,
        1,
        vec![win(11, 0, 0, 1920, 1080)],
        Some(11),
        revision,
    ));
    flush(&fixture.handle);
    // Deterministic rendezvous: the worker entered apply and will panic.
    let _ = wait_entered(&fixture, APP_A);

    let report = fixture.handle.shutdown(Duration::from_secs(5));
    assert_eq!(report.outcome, ShutdownOutcome::Panic, "{report:?}");
    assert!(report.panics >= 1);
}

#[test]
fn input_panic_is_never_a_clean_stop() {
    let (applied_tx, _applied_rx) = mpsc::channel::<AppliedRecord>();
    let (entered_tx, _entered_rx) = mpsc::channel::<EnteredRecord>();
    let (_input_tx, input_rx) = mpsc::channel::<RawKeyEvent>();
    let (input_exit_tx, input_exit_rx) = mpsc::channel::<()>();
    let ax = Arc::new(FakeAxInner {
        applied_tx,
        entered_tx,
        focus_entered_tx: mpsc::channel::<EnteredRecord>().0,
        gates: Mutex::new(BTreeMap::new()),
        create_gates: Mutex::new(BTreeMap::new()),
        poll_gates: Mutex::new(BTreeMap::new()),
        focus_gates: Mutex::new(BTreeMap::new()),
        focus_evidence: Mutex::new(BTreeMap::new()),
        scoped: Mutex::new(BTreeMap::new()),
        snapshot_fail: Mutex::new(BTreeSet::new()),
        poll_inboxes: Mutex::new(BTreeMap::new()),
        worker_wakes: Mutex::new(BTreeMap::new()),
        panic_pids: Mutex::new(BTreeSet::new()),
        fail_create: AtomicBool::new(false),
        timeout_once: Mutex::new(BTreeSet::new()),
        fail_status_once: Mutex::new(BTreeSet::new()),
        shutdown_fail: Mutex::new(BTreeSet::new()),
        exit_tx: mpsc::channel::<u32>().0,
    });
    let input = Arc::new(FakeInputFactory {
        rx: Mutex::new(Some(input_rx)),
        panic_on_next: AtomicBool::new(true),
        fail_create: AtomicBool::new(false),
        create_gate: Mutex::new(None),
        exit_tx: Some(input_exit_tx),
    });
    let handle = Runtime::start(test_config(), Arc::new(FakeAxFactory { inner: ax }), input)
        .expect("runtime starts");
    // The input thread panics on its first poll: its owner-exit edge
    // (Drop on unwind) proves the death without any timing oracle.
    input_exit_rx
        .recv_timeout(WAIT_TIMEOUT)
        .expect("panicked input thread must exit");
    let report = handle.shutdown(Duration::from_secs(5));
    assert_eq!(report.outcome, ShutdownOutcome::Panic, "{report:?}");
}

#[test]
fn engine_panic_is_never_a_clean_stop() {
    let fixture = start(test_config());
    let revision = fixture
        .handle
        .update_topology_with(single_display_snapshot(), &user_space);
    fixture.handle.launch_app(APP_A).expect("launch");
    assert!(fixture.handle.inject_engine_panic_for_test());
    // The engine is dead, so the FIFO barrier never completes.
    assert!(
        !fixture.handle.flush(Duration::from_secs(2)),
        "flush must fail once the engine panicked"
    );
    // Admission to a dead engine is closed, and the death reads as stopped.
    assert!(!fixture.handle.is_running(), "dead engine reads stopped");
    assert_eq!(
        fixture
            .handle
            .submit_scoped_observation(obs(APP_A, 1, 1, vec![], None, revision)),
        SubmitOutcome::AdmissionClosed,
        "admission to a dead engine stays closed"
    );
    let report = fixture.handle.shutdown(Duration::from_secs(5));
    assert_eq!(report.outcome, ShutdownOutcome::Panic, "{report:?}");
}

#[test]
fn honest_startup_failures_leave_runtime_usable() {
    let (applied_tx, _applied_rx) = mpsc::channel::<AppliedRecord>();
    let (entered_tx, _entered_rx) = mpsc::channel::<EnteredRecord>();
    let (input_tx, input_rx) = mpsc::channel::<RawKeyEvent>();
    let ax = Arc::new(FakeAxInner {
        applied_tx,
        entered_tx,
        focus_entered_tx: mpsc::channel::<EnteredRecord>().0,
        gates: Mutex::new(BTreeMap::new()),
        create_gates: Mutex::new(BTreeMap::new()),
        poll_gates: Mutex::new(BTreeMap::new()),
        focus_gates: Mutex::new(BTreeMap::new()),
        focus_evidence: Mutex::new(BTreeMap::new()),
        scoped: Mutex::new(BTreeMap::new()),
        snapshot_fail: Mutex::new(BTreeSet::new()),
        poll_inboxes: Mutex::new(BTreeMap::new()),
        worker_wakes: Mutex::new(BTreeMap::new()),
        panic_pids: Mutex::new(BTreeSet::new()),
        fail_create: AtomicBool::new(true),
        timeout_once: Mutex::new(BTreeSet::new()),
        fail_status_once: Mutex::new(BTreeSet::new()),
        shutdown_fail: Mutex::new(BTreeSet::new()),
        exit_tx: mpsc::channel::<u32>().0,
    });
    let input = Arc::new(FakeInputFactory {
        rx: Mutex::new(Some(input_rx)),
        panic_on_next: AtomicBool::new(false),
        fail_create: AtomicBool::new(false),
        create_gate: Mutex::new(None),
        exit_tx: None,
    });
    let handle = Runtime::start(
        test_config(),
        Arc::new(FakeAxFactory {
            inner: Arc::clone(&ax),
        }),
        input,
    )
    .expect("runtime starts");

    // Backend refusal fails the launch honestly. Topology is published so
    // the post-clear launch binds a real revision (startup still fails
    // closed with no scripted snapshot, honestly).
    let revision = handle.update_topology_with(single_display_snapshot(), &user_space);
    assert!(matches!(
        handle.launch_app(APP_A),
        Err(StartupError::BackendRefused(_))
    ));
    // Reserved PIDs fail before any thread exists.
    assert!(handle.launch_app(0).is_err());
    // Observations for unknown apps are refused, not queued.
    assert_eq!(
        handle.submit_scoped_observation(obs(APP_A, 0, 1, vec![], None, revision)),
        SubmitOutcome::UnknownApp
    );

    // Clearing the fault makes the same PID launchable: no leaked state.
    ax.fail_create.store(false, Ordering::SeqCst);
    handle
        .launch_app(APP_A)
        .expect("launch works after fault clears");
    let _ = input_tx;
    let report = handle.shutdown(Duration::from_secs(5));
    assert_eq!(report.outcome, ShutdownOutcome::Clean, "{report:?}");
}

#[test]
fn input_startup_failure_cleans_up_the_engine() {
    let (applied_tx, _applied_rx) = mpsc::channel::<AppliedRecord>();
    let (entered_tx, _entered_rx) = mpsc::channel::<EnteredRecord>();
    let (_input_tx, input_rx) = mpsc::channel::<RawKeyEvent>();
    let ax = Arc::new(FakeAxInner {
        applied_tx,
        entered_tx,
        focus_entered_tx: mpsc::channel::<EnteredRecord>().0,
        gates: Mutex::new(BTreeMap::new()),
        create_gates: Mutex::new(BTreeMap::new()),
        poll_gates: Mutex::new(BTreeMap::new()),
        focus_gates: Mutex::new(BTreeMap::new()),
        focus_evidence: Mutex::new(BTreeMap::new()),
        scoped: Mutex::new(BTreeMap::new()),
        snapshot_fail: Mutex::new(BTreeSet::new()),
        poll_inboxes: Mutex::new(BTreeMap::new()),
        worker_wakes: Mutex::new(BTreeMap::new()),
        panic_pids: Mutex::new(BTreeSet::new()),
        fail_create: AtomicBool::new(false),
        timeout_once: Mutex::new(BTreeSet::new()),
        fail_status_once: Mutex::new(BTreeSet::new()),
        shutdown_fail: Mutex::new(BTreeSet::new()),
        exit_tx: mpsc::channel::<u32>().0,
    });
    let input = Arc::new(FakeInputFactory {
        rx: Mutex::new(Some(input_rx)),
        panic_on_next: AtomicBool::new(false),
        fail_create: AtomicBool::new(true),
        create_gate: Mutex::new(None),
        exit_tx: None,
    });
    let failure = match Runtime::start(test_config(), Arc::new(FakeAxFactory { inner: ax }), input)
    {
        Err(failure) => failure,
        Ok(_) => panic!("refused input must fail startup"),
    };
    assert!(
        matches!(failure.error, StartupError::InputRefused(_)),
        "expected input refusal, got {:?}",
        failure.error
    );
    // Bounded cleanup already ran: the refusal is the error, and the
    // cleanup report is honest (every owner exited promptly, so the
    // teardown itself is clean) with nothing left to reap.
    assert_eq!(
        failure.report.outcome,
        ShutdownOutcome::Clean,
        "prompt refusal must tear down cleanly: {:?}",
        failure.report
    );
    let reap = failure.handle.reap();
    assert_eq!(reap.remaining, 0, "refused start must reap: {reap:?}");
}

#[test]
fn focus_saturation_drops_counted_and_survives() {
    let config = RuntimeConfig {
        focus_outbox_depth: 1,
        // v4 seed order inserts the focused leaf last spatially, so the
        // resolvable neighbour of the observed focus is on the left.
        step_direction: InputDirection::Left,
        ..test_config()
    };
    let fixture = start(config);
    let revision = fixture
        .handle
        .update_topology_with(single_display_snapshot(), &user_space);
    // APP_A's observation is the baseline report, so its three newcomers
    // emit no automatic-admission focus intent (the baseline placement
    // phase stays quiet).
    let generation = fixture.handle.launch_app(APP_A).expect("launch");
    fixture.handle.submit_scoped_observation(obs(
        APP_A,
        generation,
        1,
        vec![
            win(11, 0, 0, 640, 1080),
            win(12, 640, 0, 640, 1080),
            win(13, 1280, 0, 640, 1080),
        ],
        Some(11),
        revision,
    ));
    flush(&fixture.handle);
    drain_applied(&fixture);

    // A second live app joins the same workspace and is itself focused, so
    // its automatic-admission intent is already satisfied by the observed
    // focus (spent, never dispatched) while its tiled leaf stays behind as
    // the close survivor.
    let generation_b = fixture.handle.launch_app(APP_B).expect("launch B");
    fixture.handle.submit_scoped_observation(obs(
        APP_B,
        generation_b,
        1,
        vec![win(21, 0, 0, 640, 1080)],
        Some(21),
        revision,
    ));
    flush(&fixture.handle);
    drain_applied(&fixture);

    // Return observed focus to APP_A's window 11: the prior accepted focus
    // is then the lifetime the proven-windowless close will terminate, and
    // APP_B's known leaf is still a same-domain tiled survivor. No newcomer
    // arrives here, so this report mints no admission intent.
    fixture.handle.submit_scoped_observation(obs(
        APP_A,
        generation,
        2,
        vec![
            win(11, 0, 0, 640, 1080),
            win(12, 640, 0, 640, 1080),
            win(13, 1280, 0, 640, 1080),
        ],
        Some(11),
        revision,
    ));
    flush(&fixture.handle);
    drain_applied(&fixture);
    // The fixture establishes observed focus 11, so its own owner-thread
    // oracle read attests exactly that: the pre-dispatch baseline gate
    // proceeds (never a fabricated proof). Both owner threads read the same
    // selected oracle, so both attest the established pair whichever app
    // the explicit step resolves to.
    attest_focus(&fixture, APP_A, 11);
    {
        let mut evidence = fixture.ax.focus_evidence.lock().expect("mutex");
        evidence.insert(APP_B, (APP_A, Some(11)));
    }

    // The single explicit step dispatches; the gate holds its command's
    // outbox row queued (entry is signalled before the wait). The depth-1
    // outbox then has no free slot for a second, distinct publication.
    let focus_gate_a = gate_focus_app(&fixture, APP_A);
    let focus_gate_b = gate_focus_app(&fixture, APP_B);
    send_input_and_flush(&fixture, &[focus_key()], 1, 0);
    wait_focus_entered(&fixture);
    assert!(
        fixture.handle.diagnostics().focus_dispatched >= 1,
        "explicit focus must dispatch before the close is observed"
    );

    // A proven-windowless observation closes APP_A's focused window while
    // the explicit row still occupies the single outbox slot. The core
    // mints a distinct positive-close request (its issuing revision differs
    // from the explicit step's), so it reaches the adapter's native
    // pre-dispatch capacity fence instead of the same-id duplicate path.
    fixture
        .handle
        .submit_scoped_observation(windowless_obs(APP_A, generation, 3, revision));
    flush(&fixture.handle);
    // Wait on the ring row itself, not the counter: `no_call` bumps
    // `focus_dropped_full` directly and then emits the ring entry (the
    // notify), so the row is the causal settle marker. Pin the drop to the
    // close lane: the only `close-focus no-call` belongs to APP_A's close
    // observation report, while the explicit step runs on the input lane
    // (report pid 0). An explicit refusal would surface as a pid-0 no-call.
    let entries = wait_log_entries(
        &fixture.handle,
        |entries| {
            entries
                .iter()
                .any(|e| e.kind == "close-focus" && e.outcome == "no-call")
        },
        "positive-close capacity drop",
    );
    let no_calls: Vec<_> = entries
        .iter()
        .filter(|e| e.kind == "close-focus" && e.outcome == "no-call")
        .collect();
    assert_eq!(no_calls.len(), 1, "one close-lane drop: {entries:?}");
    assert_eq!(
        no_calls[0].pid, APP_A,
        "the drop comes from the close observation, not the input lane"
    );
    assert!(
        entries
            .iter()
            .any(|e| e.kind == "close-focus" && e.outcome == "dispatched"),
        "the explicit step dispatched into the queued slot: {entries:?}"
    );
    // The close cause is distinct, not a same-id replay: a deduped second
    // publication would emit `close-focus duplicate` instead of reaching the
    // capacity fence.
    assert!(
        !entries
            .iter()
            .any(|e| e.kind == "close-focus" && e.outcome == "duplicate"),
        "the close publication must not dedup: {entries:?}"
    );

    let diagnostics = fixture.handle.diagnostics();
    // Exactly the one explicit step reached the core on the focus lane; the
    // close reaches the adapter through its reconcile reply instead.
    assert_eq!(
        diagnostics.core_replies.get("focus-accepted"),
        Some(&1),
        "one explicit focus step reached the core: {diagnostics:?}"
    );
    assert_eq!(diagnostics.focus_dispatched, 1);
    assert_eq!(diagnostics.focus_dropped_full, 1);

    let requests = fixture.handle.drain_focus_requests();
    assert_eq!(requests.len(), 1);
    assert!(requests[0].dispatched);
    // Dispatch is never verified focus.
    assert!(!requests[0].verified);
    release_gate(&focus_gate_a);
    release_gate(&focus_gate_b);

    // The runtime survives saturation: new observations still actuate. The
    // pair swap makes the act a real geometry change (a focus-only change
    // is not the vector under test).
    fixture.handle.submit_scoped_observation(obs(
        APP_A,
        generation,
        4,
        vec![
            win(11, 640, 0, 640, 1080),
            win(12, 0, 0, 640, 1080),
            win(13, 1280, 0, 640, 1080),
        ],
        Some(13),
        revision,
    ));
    flush(&fixture.handle);
    assert!(!drain_applied(&fixture).is_empty());
    shutdown_clean(&fixture);
}

#[test]
fn admission_never_steals_focus_but_explicit_focus_dispatches() {
    // Retained-focus authority: one published focus request per cause, so
    // an admission-only reply (a newcomer arriving with no command) tiles
    // its frames AND actuates exactly one native focus for the newcomer;
    // observed focus stays with the app's own reported window (the core
    // owns the difference). An explicit focus step adds exactly one more.
    let fixture = start(RuntimeConfig {
        // The admission-built layout is insertion-anchored, not seed order:
        // the single-window seed leaves 11 as the anchored leaf and the
        // admitted newcomer 12 is inserted to its right (Left from 11 is
        // `unchanged`), so Right is the resolvable neighbour.
        step_direction: InputDirection::Right,
        ..test_config()
    });
    let revision = fixture
        .handle
        .update_topology_with(single_display_snapshot(), &user_space);
    let generation = fixture.handle.launch_app(APP_A).expect("launch");
    fixture.handle.submit_scoped_observation(obs(
        APP_A,
        generation,
        1,
        vec![win(11, 0, 0, 1920, 1080)],
        Some(11),
        revision,
    ));
    flush(&fixture.handle);
    let baseline = wait_applied(&fixture);
    assert_eq!(baseline.window, "1001_11");
    assert!(drain_applied(&fixture).is_empty());
    assert!(fixture.handle.drain_focus_requests().is_empty());
    // The fixture establishes observed focus 11; its owner-thread oracle
    // read attests exactly that pair, so the pre-dispatch baseline gate
    // proceeds truthfully instead of refusing as unproven.
    attest_focus(&fixture, APP_A, 11);

    // Admission-only: a newcomer tiles with no command in flight.
    fixture.handle.submit_scoped_observation(obs(
        APP_A,
        generation,
        2,
        vec![win(11, 0, 0, 960, 1080), win(12, 960, 0, 960, 1080)],
        Some(11),
        revision,
    ));
    flush(&fixture.handle);
    // Frames actuate for the newcomer...
    assert_eq!(
        collect_applied_exact(&fixture, &["1001_11", "1001_12"]),
        vec!["1001_11".to_owned(), "1001_12".to_owned()],
        "admission must still tile the newcomer"
    );
    // ...and admission now actuates its published focus too: the approved
    // resolution is one retained focus request per cause (admission
    // included), with candidate selection unchanged. The worker retires the
    // exact outbox row on the terminal result (retirement precedes the
    // result log), so wait for that evidence before asserting the queue is
    // empty; the counter moves exactly once either way.
    wait_log_entries(
        &fixture.handle,
        |entries| entries.iter().any(|entry| entry.kind == "focus-result"),
        "admission focus result",
    );
    flush(&fixture.handle);
    assert!(
        fixture.handle.drain_focus_requests().is_empty(),
        "the admission request is dispatched, not left queued"
    );
    assert_eq!(
        fixture.handle.diagnostics().focus_dispatched,
        1,
        "admission publishes exactly one focus request"
    );

    // Explicit focus still dispatches exactly once, to the neighbor. The
    // worker is gated inside its dispatch (entry signalled before the
    // wait), so the published row is still queued at the drain.
    let focus_gate = gate_focus_app(&fixture, APP_A);
    send_input_and_flush(&fixture, &[focus_key()], 1, 0);
    let requests = fixture.handle.drain_focus_requests();
    assert_eq!(requests.len(), 1, "{requests:?}");
    assert_eq!(requests[0].window, "1001_12");
    assert_eq!(requests[0].generation, generation);
    assert!(requests[0].dispatched);
    assert!(!requests[0].verified);
    release_gate(&focus_gate);
    shutdown_clean(&fixture);
}

#[test]
fn input_matching_forwards_only_exact_keydown() {
    let fixture = start(RuntimeConfig {
        // v4 seed order inserts the focused leaf last spatially, so the
        // resolvable neighbour of the observed focus is on the left.
        step_direction: InputDirection::Left,
        ..test_config()
    });
    let revision = fixture
        .handle
        .update_topology_with(single_display_snapshot(), &user_space);
    let generation = fixture.handle.launch_app(APP_A).expect("launch");
    fixture.handle.submit_scoped_observation(obs(
        APP_A,
        generation,
        1,
        vec![win(11, 0, 0, 960, 1080), win(12, 960, 0, 960, 1080)],
        Some(11),
        revision,
    ));
    flush(&fixture.handle);
    // The fixture establishes observed focus 11: its own owner-thread
    // oracle read attests that pair so the focus step dispatches.
    attest_focus(&fixture, APP_A, 11);
    // No applies rendezvous is needed here: the ignored-input assertions
    // below read engine-side counters only, which worker applies never
    // touch.
    let baseline = fixture.handle.diagnostics();

    // Key-up, wrong modifier, extra modifier, and wrong key are all ignored
    // with no core contact.
    let extra_modifier = flags(ProbeModifier::Ctrl) | flags(ProbeModifier::Shift);
    send_input_and_flush(
        &fixture,
        &[
            key(TapKeyKind::KeyUp, flags(ProbeModifier::Ctrl), 0x04),
            key(TapKeyKind::KeyDown, flags(ProbeModifier::Meta), 0x04),
            key(TapKeyKind::KeyDown, extra_modifier, 0x04),
            key(TapKeyKind::KeyDown, flags(ProbeModifier::Ctrl), 0x09),
            key(TapKeyKind::Other, flags(ProbeModifier::Ctrl), 0x04),
        ],
        baseline.input_forwarded,
        baseline.input_ignored + 5,
    );
    let after_ignored = fixture.handle.diagnostics();
    assert_eq!(
        after_ignored.input_ignored,
        baseline.input_ignored + 5,
        "inexact/non-down events are ignored"
    );
    assert_eq!(
        after_ignored.input_forwarded, baseline.input_forwarded,
        "nothing but exact key-down forwards"
    );
    assert_eq!(
        after_ignored.core_replies, baseline.core_replies,
        "ignored input never reaches the core"
    );

    // Exact focus chord: the core resolves the step and emits a focus
    // request (dispatched, never verified). The worker is gated inside its
    // dispatch (entry signalled before the wait), so the published row is
    // still queued at the drain: the queue read is the adapter's truth,
    // not a race with the owner.
    let focus_gate = gate_focus_app(&fixture, APP_A);
    send_input_and_flush(
        &fixture,
        &[focus_key()],
        baseline.input_forwarded + 1,
        baseline.input_ignored + 5,
    );
    wait_focus_entered(&fixture);
    let after_focus = fixture.handle.diagnostics();
    assert_eq!(after_focus.input_forwarded, baseline.input_forwarded + 1);
    let focus_replies: u64 = after_focus
        .core_replies
        .iter()
        .filter(|(k, _)| k.starts_with("focus-"))
        .map(|(_, v)| v)
        .sum();
    assert_eq!(
        focus_replies, 1,
        "focus step reaches the core: {:?}",
        after_focus.core_replies
    );
    let requests = fixture.handle.drain_focus_requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].window, "1001_12");
    assert!(requests[0].dispatched);
    assert!(!requests[0].verified);
    release_gate(&focus_gate);
    // No applies rendezvous is needed either: the focus assertions above
    // read the engine-side request queue only.

    // Exact move chord: the core resolves the move and re-plans geometry.
    let before_move = fixture.handle.last_desired_geometry();
    send_input_and_flush(
        &fixture,
        &[move_key()],
        baseline.input_forwarded + 2,
        baseline.input_ignored + 5,
    );
    let after_move = fixture.handle.diagnostics();
    let move_replies: u64 = after_move
        .core_replies
        .iter()
        .filter(|(k, _)| k.starts_with("move-"))
        .map(|(_, v)| v)
        .sum();
    assert_eq!(
        move_replies, 1,
        "move step reaches the core: {:?}",
        after_move.core_replies
    );
    let moved = fixture.handle.last_desired_geometry();
    assert!(!moved.is_empty());
    let _ = before_move;
    // Move actuation reaches the worker with the re-planned rects:
    // rendezvous on convergence with the move plan. Stale applies from
    // earlier plans share the window keys, so only the move re-plan's rects
    // converge (latest-wins coalescing is covered either way).
    let deadline = std::time::Instant::now() + WAIT_TIMEOUT;
    let mut seen: BTreeMap<String, (i32, i32, i32, i32)> = BTreeMap::new();
    loop {
        while let Ok(record) = fixture.applied_rx.try_recv() {
            seen.insert(record.window.clone(), record.rect);
        }
        let converged = moved
            .iter()
            .all(|f| seen.get(&f.window) == Some(&(f.x, f.y, f.w, f.h)));
        if converged {
            break;
        }
        // No sleep or spin: block for the next backend dispatch (a channel
        // wait is causal). An empty bound means actuation stalled, which is
        // the failure the panic reports.
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        assert!(
            !remaining.is_zero(),
            "move re-plan never actuated: moved={moved:?} seen={seen:?}"
        );
        match fixture.applied_rx.recv_timeout(remaining) {
            Ok(record) => {
                seen.insert(record.window.clone(), record.rect);
            }
            Err(_) => panic!("move re-plan never actuated: moved={moved:?} seen={seen:?}"),
        }
    }
    shutdown_clean(&fixture);
}

#[test]
fn pid_reuse_bumps_generation_and_refuses_overlap() {
    let fixture = start(test_config());
    let revision = fixture
        .handle
        .update_topology_with(single_display_snapshot(), &user_space);
    let gen1 = fixture.handle.launch_app(APP_A).expect("first launch");
    fixture.handle.submit_scoped_observation(obs(
        APP_A,
        gen1,
        1,
        vec![win(11, 0, 0, 1920, 1080)],
        Some(11),
        revision,
    ));
    flush(&fixture.handle);
    collect_for_pids(&fixture, &[(APP_A, vec![1])]);
    assert_eq!(
        fixture.handle.terminate_app(APP_A),
        TerminateOutcome::Terminated { generation: gen1 }
    );

    // Clean replacement gets a fresh monotonic generation with its own
    // sequence space: seq 1 is accepted, not stale.
    let gen2 = relaunch(&fixture.handle, APP_A);
    assert!(gen2 > gen1, "generations must be monotonic");
    fixture.handle.submit_scoped_observation(obs(
        APP_A,
        gen2,
        1,
        vec![win(11, 0, 0, 1920, 1080)],
        Some(11),
        revision,
    ));
    flush(&fixture.handle);
    assert_eq!(
        fixture.handle.diagnostics().stale_dropped,
        0,
        "fresh generation restarts the sequence space"
    );
    let applied = collect_for_pids(&fixture, &[(APP_A, vec![1])]);
    assert!(
        applied.iter().any(|r| r.generation == gen2),
        "relaunched apply must carry the new generation: {applied:?}"
    );

    // Overlapping replacement while the previous generation still executes
    // is refused.
    drain_entered(&fixture);
    let gate = gate_app(&fixture, APP_B);
    let gen_b = fixture.handle.launch_app(APP_B).expect("launch B");
    fixture.handle.submit_scoped_observation(obs(
        APP_B,
        gen_b,
        1,
        vec![win(21, 0, 0, 1920, 1080)],
        Some(21),
        revision,
    ));
    flush(&fixture.handle);
    let _ = wait_entered(&fixture, APP_B);
    assert_eq!(
        fixture.handle.terminate_app(APP_B),
        TerminateOutcome::Terminated { generation: 3 }
    );
    let err = fixture
        .handle
        .launch_app(APP_B)
        .expect_err("overlap must be refused");
    assert!(
        matches!(err, StartupError::PreviousGenerationRunning { .. }),
        "expected overlap refusal, got {err:?}"
    );
    release_gate(&gate);
    flush(&fixture.handle);
    // The exited generation no longer blocks replacement.
    let gen_b2 = relaunch(&fixture.handle, APP_B);
    assert!(gen_b2 > 3);
    shutdown_clean(&fixture);
}

#[test]
fn terminate_keeps_survivors_operational() {
    let fixture = start(test_config());
    let revision = fixture
        .handle
        .update_topology_with(single_display_snapshot(), &user_space);
    let gen_a = fixture.handle.launch_app(APP_A).expect("launch A");
    let gen_b = fixture.handle.launch_app(APP_B).expect("launch B");
    // Globally consistent rects: the skeleton domain is shared, so windows
    // from different apps must tile it without overlap.
    fixture.handle.submit_scoped_observation(obs(
        APP_A,
        gen_a,
        1,
        vec![win(11, 0, 0, 480, 1080), win(12, 480, 0, 480, 1080)],
        Some(11),
        revision,
    ));
    fixture.handle.submit_scoped_observation(obs(
        APP_B,
        gen_b,
        1,
        vec![win(21, 960, 0, 480, 1080), win(22, 1440, 0, 480, 1080)],
        Some(21),
        revision,
    ));
    flush(&fixture.handle);
    assert_eq!(fixture.handle.last_desired_geometry().len(), 4);
    // Rendezvous with the whole first plan (both apps) so nothing
    // still in-flight is later mistaken for post-terminate work. Every
    // first-plan command converges: both apps actuate the 4-window tiling.
    // (Latest-wins may coalesce per-app takes, so this waits on rects, not
    // command counts.)
    let desired_before = fixture.handle.last_desired_geometry();
    let deadline = std::time::Instant::now() + WAIT_TIMEOUT;
    let mut seen: BTreeMap<String, (i32, i32, i32, i32)> = BTreeMap::new();
    loop {
        while let Ok(record) = fixture.applied_rx.try_recv() {
            seen.insert(record.window.clone(), record.rect);
        }
        let converged = !desired_before.is_empty()
            && desired_before
                .iter()
                .all(|f| seen.get(&f.window) == Some(&(f.x, f.y, f.w, f.h)));
        if converged {
            break;
        }
        // No sleep or spin: block for the next backend dispatch (a channel
        // wait is causal). An empty bound means actuation stalled, which is
        // the failure the panic reports.
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        assert!(
            !remaining.is_zero(),
            "first plan never actuated: desired={desired_before:?} seen={seen:?}"
        );
        match fixture.applied_rx.recv_timeout(remaining) {
            Ok(record) => {
                seen.insert(record.window, record.rect);
            }
            Err(_) => {
                panic!("first plan never actuated: desired={desired_before:?} seen={seen:?}")
            }
        }
    }

    // Terminating A removes exactly A's windows from the core plan.
    let TerminateOutcome::Terminated { .. } = fixture.handle.terminate_app(APP_A) else {
        panic!("terminate A");
    };
    flush(&fixture.handle);
    let desired = fixture.handle.last_desired_geometry();
    let mut names: Vec<&str> = desired.iter().map(|f| f.window.as_str()).collect();
    names.sort_unstable();
    assert_eq!(
        names,
        vec!["1002_21", "1002_22"],
        "only survivors remain: {desired:?}"
    );

    // B actuates the survivor plan: rendezvous on convergence of B's
    // applied rects with the desired survivor geometry. Stale pre-terminate
    // applies (already-in-flight work) are observed but never mistaken for
    // the post-stop plan: only convergence with the post-terminate desired
    // set passes.
    let deadline = std::time::Instant::now() + WAIT_TIMEOUT;
    let mut seen: BTreeMap<String, (i32, i32, i32, i32)> = BTreeMap::new();
    loop {
        while let Ok(record) = fixture.applied_rx.try_recv() {
            if record.pid == APP_B {
                seen.insert(record.window, record.rect);
            }
        }
        let converged = desired
            .iter()
            .all(|f| seen.get(&f.window) == Some(&(f.x, f.y, f.w, f.h)));
        if converged {
            break;
        }
        // No sleep or spin: block for the next backend dispatch (a channel
        // wait is causal). An empty bound means the survivor stalled, which
        // is the failure the panic reports.
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        assert!(
            !remaining.is_zero(),
            "survivor never actuated the post-terminate plan: desired={desired:?} seen={seen:?}"
        );
        match fixture.applied_rx.recv_timeout(remaining) {
            Ok(record) => {
                if record.pid == APP_B {
                    seen.insert(record.window, record.rect);
                }
            }
            Err(_) => panic!(
                "survivor never actuated the post-terminate plan: desired={desired:?} seen={seen:?}"
            ),
        }
    }
    shutdown_clean(&fixture);
}

#[test]
fn backend_timeout_completion_is_honest_not_truth() {
    let fixture = start(test_config());
    // The fake's scoped store is the owner thread's real read: startup
    // publishes it (the first core plan) and the post-write read pairs the
    // timeout with equal fresh facts. Configured before launch so no read
    // can race the scripted state.
    configure_snapshot(&fixture, APP_A, vec![win(11, 0, 0, 1920, 1080)]);
    fixture
        .handle
        .update_topology_with(single_display_snapshot(), &user_space);
    fixture.ax.timeout_once.lock().expect("mutex").insert(APP_A);
    fixture.handle.launch_app(APP_A).expect("launch");
    flush(&fixture.handle);
    // The timeout completion arrives as a result, and the engine logs it
    // without treating it as observed truth: the desired plan is unchanged
    // and no frame was applied.
    let diagnostics = wait_diagnostics(
        &fixture.handle,
        |d| d.completions.get("timeout").copied().unwrap_or(0) >= 1,
        "timeout completion",
    );
    assert_eq!(
        diagnostics.completions.get("timeout").copied().unwrap_or(0),
        1,
        "timeout completion must be recorded honestly: {diagnostics:?}"
    );
    // Fence the paired round before the absence check: the completion and
    // its owner observation are engine-consumed, and nothing may re-actuate
    // after them.
    settle_known(&fixture.handle, std::time::Instant::now() + WAIT_TIMEOUT);
    flush(&fixture.handle);
    assert!(
        drain_applied(&fixture).is_empty(),
        "a timeout must not fabricate an applied frame"
    );
    assert_eq!(fixture.handle.last_desired_geometry().len(), 1);
    shutdown_clean(&fixture);
}

#[test]
fn structured_log_reconstructs_lifecycle() {
    let fixture = start(test_config());
    // One truthful owner read drives the whole lifecycle: startup publishes
    // it, and the post-write read pairs the applied completion with the same
    // fresh facts.
    configure_snapshot(&fixture, APP_A, vec![win(11, 0, 0, 1920, 1080)]);
    fixture
        .handle
        .update_topology_with(single_display_snapshot(), &user_space);
    let generation = fixture.handle.launch_app(APP_A).expect("launch");
    flush(&fixture.handle);
    let _ = wait_applied(&fixture);
    // The applied completion is processed asynchronously; rendezvous with
    // the engine-logged `ax-result/applied` (every ring append notifies,
    // so this parks instead of polling) before terminating so the log
    // shows the full lifecycle. Neither backend dispatch truth
    // (`wait_applied`) nor the `completions["applied"]` counter proves it:
    // the counter increments even for late results the engine then logs
    // as `terminated-invalidated`, so only the ring entry itself orders
    // the completion ahead of terminate.
    wait_log_entries(
        &fixture.handle,
        |log| {
            log.iter()
                .any(|e| e.kind == "ax-result" && e.outcome == "applied")
        },
        "ax-result/applied",
    );
    let TerminateOutcome::Terminated { .. } = fixture.handle.terminate_app(APP_A) else {
        panic!("terminate");
    };
    flush(&fixture.handle);

    let log = fixture.handle.log_snapshot();
    let kinds: Vec<(&str, &str)> = log.iter().map(|e| (e.kind, e.outcome)).collect();
    for expected in [
        ("lifecycle", "launched"),
        ("observation", "applied"),
        ("ax-result", "applied"),
        ("lifecycle", "terminated"),
    ] {
        assert!(
            kinds.contains(&expected),
            "log must reconstruct {expected:?}: {kinds:?}"
        );
    }
    assert!(
        log.iter()
            .filter(|e| e.pid == APP_A)
            .all(|e| e.generation == generation),
        "entries carry the app generation"
    );
    // No user content in the log: kinds/outcomes are static tokens and
    // reference IDs are numeric.
    shutdown_clean(&fixture);
    let _ = InputDirection::Left;
}

#[test]
fn stale_generation_observation_rejected_after_relaunch() {
    let fixture = start(test_config());
    let revision = fixture
        .handle
        .update_topology_with(single_display_snapshot(), &user_space);
    let gen1 = fixture.handle.launch_app(APP_A).expect("first launch");
    fixture.handle.submit_scoped_observation(obs(
        APP_A,
        gen1,
        1,
        vec![win(11, 0, 0, 1920, 1080)],
        Some(11),
        revision,
    ));
    flush(&fixture.handle);
    // Rendezvous with the first lifetime's apply so it cannot leak into
    // the post-relaunch oracle.
    collect_for_pids(&fixture, &[(APP_A, vec![1])]);
    let plan_before = fixture.handle.last_desired_geometry();
    assert_eq!(plan_before.len(), 1);

    assert_eq!(
        fixture.handle.terminate_app(APP_A),
        TerminateOutcome::Terminated { generation: gen1 }
    );
    flush(&fixture.handle);
    // Terminate reconciles the survivors: A is gone from the plan.
    assert!(fixture.handle.last_desired_geometry().is_empty());

    let gen2 = relaunch(&fixture.handle, APP_A);
    assert!(gen2 > gen1);
    // A late observation from the old lifetime is refused, not stamped with
    // the new generation: the plan is untouched.
    assert_eq!(
        fixture.handle.submit_scoped_observation(obs(
            APP_A,
            gen1,
            2,
            vec![win(11, 0, 0, 1, 1)],
            Some(11),
            revision
        )),
        SubmitOutcome::StaleGeneration
    );
    flush(&fixture.handle);
    let diagnostics = fixture.handle.diagnostics();
    assert!(
        diagnostics.stale_dropped >= 1,
        "stale lifetime must be rejected: {diagnostics:?}"
    );
    assert!(
        fixture.handle.last_desired_geometry().is_empty(),
        "stale observation must not move the new lifetime"
    );

    // The new lifetime has its own sequence space: seq 1 is fresh.
    assert_eq!(
        fixture.handle.submit_scoped_observation(obs(
            APP_A,
            gen2,
            1,
            vec![win(11, 0, 0, 1920, 1080)],
            Some(11),
            revision,
        )),
        SubmitOutcome::Accepted
    );
    flush(&fixture.handle);
    assert_eq!(
        fixture.handle.diagnostics().stale_dropped,
        diagnostics.stale_dropped
    );
    assert_eq!(fixture.handle.last_desired_geometry().len(), 1);
    // Fresh lifetime, fresh sequence space: the apply carries gen2.
    let applied = collect_for_pids(&fixture, &[(APP_A, vec![1])]);
    assert!(
        applied.iter().any(|r| r.generation == gen2),
        "post-relaunch apply must carry the new generation: {applied:?}"
    );
    shutdown_clean(&fixture);
}

#[test]
fn worker_not_ready_leaves_runtime_usable_and_late_launch_is_stale() {
    let config = RuntimeConfig {
        worker_ready_timeout: Duration::from_millis(100),
        ..test_config()
    };
    let fixture = start(config);
    // Block backend creation so the sync launch times out waiting for it.
    let create_gate = gate_create_app(&fixture, APP_A);
    let revision = fixture
        .handle
        .update_topology_with(single_display_snapshot(), &user_space);
    assert_eq!(
        fixture.handle.launch_app(APP_A),
        Err(StartupError::WorkerNotReady)
    );
    // The timed-out launch removes its entry without leaking it, and the
    // runtime stays usable: admission open, engine wakes.
    assert_eq!(fixture.handle.app_generation(APP_A), None);
    assert_eq!(
        fixture.handle.worker_ready(APP_A),
        WorkerReadiness::UnknownPid
    );
    assert!(fixture.handle.is_running());
    assert!(fixture.handle.flush(FLUSH_TIMEOUT));

    // Releasing lets the old worker finish creation and report its Launch —
    // but its entry is gone, so the engine rejects the late lifecycle as
    // stale instead of resurrecting old-lifetime state.
    release_gate(&create_gate);
    wait_diagnostics(
        &fixture.handle,
        |d| d.stale_dropped >= 1,
        "stale late launch",
    );
    // The counter can become visible before the ring append; park on the
    // log itself rather than sampling it once.
    wait_log_entries(
        &fixture.handle,
        |entries| {
            entries
                .iter()
                .any(|e| e.kind == "launch" && e.outcome == "stale-rejected")
        },
        "late launch from the timed-out generation stale-rejected",
    );
    // The exited generation no longer blocks replacement.
    let gen2 = relaunch(&fixture.handle, APP_A);
    assert!(gen2 >= 2);
    fixture.handle.submit_scoped_observation(obs(
        APP_A,
        gen2,
        1,
        vec![win(11, 0, 0, 1920, 1080)],
        Some(11),
        revision,
    ));
    flush(&fixture.handle);
    let applied = collect_for_pids(&fixture, &[(APP_A, vec![1])]);
    assert!(
        applied.iter().any(|r| r.generation == gen2),
        "replacement apply must carry the new generation: {applied:?}"
    );
    shutdown_clean(&fixture);
}

#[test]
fn async_launch_reports_readiness_without_blocking() {
    let fixture = start(test_config());
    // The nonblocking path admits immediately and reports readiness once
    // the worker creates its backend inside the owning thread.
    let revision = fixture
        .handle
        .update_topology_with(single_display_snapshot(), &user_space);
    let generation = fixture
        .handle
        .launch_app_async(APP_A)
        .expect("async admits");
    // The worker queues its engine Launch and marks ready under the
    // readiness lock, and the engine logs registration synchronously after
    // dequeuing it - so the ring entry proves readiness without polling the
    // record. (No sleep: every ring append notifies the parked waiter.)
    wait_log_entries(
        &fixture.handle,
        |log| {
            log.iter().any(|e| {
                e.pid == APP_A
                    && e.generation == generation
                    && e.kind == "launch"
                    && e.outcome == "registered"
            })
        },
        "launch registration",
    );
    assert_eq!(
        fixture.handle.worker_ready(APP_A),
        WorkerReadiness::Ready,
        "registered launch must read ready"
    );
    // The worker reported its own Launch before marking ready, so the
    // engine already knows this generation: observations actuate.
    fixture.handle.submit_scoped_observation(obs(
        APP_A,
        generation,
        1,
        vec![win(11, 0, 0, 1920, 1080)],
        Some(11),
        revision,
    ));
    flush(&fixture.handle);
    let applied = wait_applied(&fixture);
    assert_eq!((applied.pid, applied.generation), (APP_A, generation));
    assert_eq!(
        fixture.handle.worker_ready(9999),
        WorkerReadiness::UnknownPid
    );
    shutdown_clean(&fixture);
}

#[test]
fn input_eos_is_observed_not_spun() {
    let fixture = start(test_config());
    fixture.handle.launch_app(APP_A).expect("launch");
    // Disconnecting the source is unexpected EOS: the input thread exits
    // (counted and logged) instead of busy-spinning on `None`. The death
    // is observable: admission closes and the terminal shutdown is unclean,
    // never a false clean.
    drop(fixture.input_tx);
    wait_diagnostics(
        &fixture.handle,
        |d| d.unexpected_eos >= 1,
        "unexpected input EOS",
    );
    // The counter and its log entry are published from *inside* the exiting
    // owner thread (`runtime_input.rs` EOS arm) before that thread returns,
    // so they prove the disconnect was observed but not that the join edge
    // `RuntimeHandle::is_running` reads (`input_handle.is_finished()`) has
    // landed. Settle on the join-visible death under a genuine failure bound
    // (never an ignored timeout), then assert the stop once.
    let deadline = std::time::Instant::now() + WAIT_TIMEOUT;
    while fixture.handle.is_running() {
        if std::time::Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(
        !fixture.handle.is_running(),
        "dead input owner must read as stopped"
    );
    // The engine is unaffected and still wakes for the barrier, but the
    // shutdown reports the EOS honestly.
    assert!(fixture.handle.flush(FLUSH_TIMEOUT));
    let report = fixture.handle.shutdown(Duration::from_secs(5));
    assert_eq!(report.outcome, ShutdownOutcome::Unclean, "{report:?}");
}

#[test]
fn focus_plans_never_advance_observed_truth() {
    let fixture = start(RuntimeConfig {
        // v4 seed order inserts the focused leaf last spatially, so the
        // resolvable neighbour of observed focus 11 is on the left.
        step_direction: InputDirection::Left,
        ..test_config()
    });
    let revision = fixture
        .handle
        .update_topology_with(single_display_snapshot(), &user_space);
    let generation = fixture.handle.launch_app(APP_A).expect("launch");
    fixture.handle.submit_scoped_observation(obs(
        APP_A,
        generation,
        1,
        vec![
            win(11, 0, 0, 640, 1080),
            win(12, 640, 0, 640, 1080),
            win(13, 1280, 0, 640, 1080),
        ],
        Some(11),
        revision,
    ));
    flush(&fixture.handle);
    drain_applied(&fixture);
    // The fixture establishes observed focus 11; its owner-thread oracle
    // read attests that pair so the pre-dispatch baseline gate proceeds.
    attest_focus(&fixture, APP_A, 11);

    // Two focus steps with no new observation: both resolve from observed
    // focus 11, so both dispatch 1001_12. A planned (dispatched but
    // unobserved) focus must not become the next step's subject.
    //
    // The first row is inspected while the worker is gated inside its first
    // dispatch (entry signalled before the wait), so it stays queued. The
    // second row is inspected after that first attempt settles: while a
    // core focus request is unsettled the core re-emits the same request id
    // and the adapter correctly dedups it (`CloseEnvelope::Duplicate`), so
    // two *distinct* queued rows cannot coexist mid-flight; each step still
    // publishes its own row under its own id once the previous result
    // landed.
    let focus_gate = gate_focus_app(&fixture, APP_A);
    send_input_and_flush(&fixture, &[focus_key()], 1, 0);
    wait_focus_entered(&fixture);
    assert!(
        fixture.handle.diagnostics().focus_dispatched >= 1,
        "first focus must dispatch before the drain"
    );
    let first = fixture.handle.drain_focus_requests();
    assert_eq!(first.len(), 1, "{first:?}");
    for request in &first {
        assert_eq!(request.window, "1001_12", "{first:?}");
        assert_eq!(request.generation, generation);
        assert!(request.dispatched);
        assert!(!request.verified);
    }

    release_gate(&focus_gate);
    // Retirement precedes the result log; the wait is the evidence that the
    // first attempt settled, so the next step is a new command.
    wait_log_entries(
        &fixture.handle,
        |entries| entries.iter().any(|entry| entry.kind == "focus-result"),
        "first focus result",
    );

    let second_gate = gate_focus_app(&fixture, APP_A);
    send_input_and_flush(&fixture, &[focus_key()], 2, 0);
    assert!(
        fixture.handle.diagnostics().focus_dispatched >= 2,
        "second focus must dispatch before the drain"
    );
    let second = fixture.handle.drain_focus_requests();
    assert_eq!(second.len(), 1, "{second:?}");
    for request in &second {
        assert_eq!(request.window, "1001_12", "{second:?}");
        assert_eq!(request.generation, generation);
        assert!(request.dispatched);
        assert!(!request.verified);
    }
    assert_ne!(first[0].request_id, second[0].request_id);
    release_gate(&second_gate);
    shutdown_clean(&fixture);
}

#[test]
fn terminated_focus_is_purged_and_drain_stays_fresh() {
    let fixture = start(RuntimeConfig {
        // v4 seed order inserts the focused leaf last spatially, so the
        // resolvable neighbour of the observed focus is on the left.
        step_direction: InputDirection::Left,
        ..test_config()
    });
    let revision = fixture
        .handle
        .update_topology_with(single_display_snapshot(), &user_space);
    let generation = fixture.handle.launch_app(APP_A).expect("launch");
    fixture.handle.submit_scoped_observation(obs(
        APP_A,
        generation,
        1,
        vec![win(11, 0, 0, 960, 1080), win(12, 960, 0, 960, 1080)],
        Some(11),
        revision,
    ));
    flush(&fixture.handle);
    drain_applied(&fixture);
    // The fixture establishes observed focus 11; attest that pair so the
    // step actually dispatches, then gate the owner inside its dispatch so
    // the published row cannot retire before the purge.
    attest_focus(&fixture, APP_A, 11);
    let focus_gate = gate_focus_app(&fixture, APP_A);
    send_input_and_flush(&fixture, &[focus_key()], 1, 0);
    wait_focus_entered(&fixture);

    // Terminating purges the queued request: dispatch never outlives the
    // app lifetime it was planned for.
    assert_eq!(
        fixture.handle.terminate_app(APP_A),
        TerminateOutcome::Terminated { generation }
    );
    assert!(fixture.handle.drain_focus_requests().is_empty());
    let diagnostics = fixture.handle.diagnostics();
    assert!(
        diagnostics.terminated_invalidated >= 1,
        "purged focus must be invalidated: {diagnostics:?}"
    );
    release_gate(&focus_gate);
    shutdown_clean(&fixture);
}

#[test]
fn concurrent_terminate_and_shutdown_with_queued_focus_cannot_deadlock() {
    use std::sync::Barrier;
    let fixture = start(RuntimeConfig {
        // v4 seed order inserts the focused leaf last spatially, so each
        // step resolves to the left neighbour.
        step_direction: InputDirection::Left,
        ..test_config()
    });
    let revision = fixture
        .handle
        .update_topology_with(single_display_snapshot(), &user_space);
    let generation = fixture.handle.launch_app(APP_A).expect("launch");
    fixture.handle.submit_scoped_observation(obs(
        APP_A,
        generation,
        1,
        vec![win(11, 0, 0, 960, 1080), win(12, 960, 0, 960, 1080)],
        Some(11),
        revision,
    ));
    flush(&fixture.handle);
    drain_applied(&fixture);
    // The fixture establishes observed focus 11; attest that pair so the
    // steps dispatch. Leave a focus request queued so both sides contend on
    // the focus queue: terminate purges it while shutdown invalidates it.
    attest_focus(&fixture, APP_A, 11);
    let focus_gate = gate_focus_app(&fixture, APP_A);
    send_input_and_flush(&fixture, &[focus_key()], 1, 0);
    wait_focus_entered(&fixture);
    assert_eq!(fixture.handle.drain_focus_requests().len(), 1);
    send_input_and_flush(&fixture, &[focus_key()], 2, 0);
    // Release before the race: a parked owner would hold shutdown's join
    // bound, while the contention under test is queue purge/invalidation.
    release_gate(&focus_gate);

    // Race terminate against shutdown from two threads behind a barrier.
    // Completion travels over channels with a deadline: a lock-order
    // regression fails the test instead of hanging the suite.
    let barrier = Arc::new(Barrier::new(2));
    let (done_tx, done_rx) = mpsc::channel::<&'static str>();
    std::thread::scope(|scope| {
        let handle = &fixture.handle;
        let barrier_terminate = Arc::clone(&barrier);
        let done_terminate = done_tx.clone();
        scope.spawn(move || {
            barrier_terminate.wait();
            let _ = handle.terminate_app(APP_A);
            let _ = done_terminate.send("terminate");
        });
        let barrier_shutdown = Arc::clone(&barrier);
        let done_shutdown = done_tx.clone();
        scope.spawn(move || {
            barrier_shutdown.wait();
            let _ = handle.shutdown(Duration::from_secs(5));
            let _ = done_shutdown.send("shutdown");
        });
        drop(done_tx);
        let deadline = std::time::Instant::now() + Duration::from_secs(15);
        let mut finished = Vec::new();
        while finished.len() < 2 {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            match done_rx.recv_timeout(remaining) {
                Ok(side) => finished.push(side),
                Err(_) => panic!("terminate/shutdown deadlocked: finished={finished:?}"),
            }
        }
        assert!(finished.contains(&"terminate") && finished.contains(&"shutdown"));
    });
}

// -- Backend-generated observation handoff -----------------------------------
// These tests prove the thread-local AX observation path: the backend (on
// its owner thread) emits typed observations that reach the actual core
// with worker-stamped generation/sequence, without the main thread ever
// calling `submit_observation`.

/// Wait until the engine's desired geometry covers exactly `names`, then
/// return it. Deadline-bounded; the rendezvous is exact, not timing luck.
fn wait_desired_names(fixture: &Fixture, names: &[&str]) -> Vec<String> {
    // Parks on the shared condition until the engine's desired-plan commit
    // notifies - the plan commit and the reply that caused it share one
    // critical section, so no fence-then-check race. The bound is a
    // genuine failure bound, never an ignored timeout.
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

#[test]
fn backend_observations_reach_core_without_main_submit() {
    let fixture = start(test_config());
    // Startup snapshot content: the worker publishes it on its own thread.
    configure_snapshot(&fixture, APP_A, vec![win(11, 0, 0, 960, 1080)]);
    let obs_tx = autonomous_app(&fixture, APP_A);
    fixture
        .handle
        .update_topology_with(single_display_snapshot(), &user_space);
    let generation = fixture.handle.launch_app(APP_A).expect("launch");

    // No `submit_scoped_observation` call anywhere in this test: the startup
    // observation alone must drive the first core plan.
    wait_desired_names(&fixture, &["1001_11"]);
    let applied = wait_applied(&fixture);
    assert_eq!((applied.pid, applied.generation), (APP_A, generation));

    // A backend-streamed change (same channel a native notification pump
    // would feed) reaches the core and actuates, still with no main submit.
    let changed = vec![win(11, 0, 0, 960, 1080), win(12, 960, 0, 960, 1080)];
    configure_snapshot(&fixture, APP_A, changed.clone());
    obs_tx
        .send(Ok(backend_snapshot(changed, Some(11))))
        .expect("backend send");
    wait_desired_names(&fixture, &["1001_11", "1001_12"]);

    let diagnostics = wait_diagnostics(
        &fixture.handle,
        |d| d.observations_published >= 2,
        "backend-published observations",
    );
    assert!(
        diagnostics.observations_published >= 2,
        "both backend observations must publish: {diagnostics:?}"
    );
    shutdown_clean(&fixture);
}

#[test]
fn observation_failure_preserves_retained_state() {
    let fixture = start(test_config());
    configure_snapshot(&fixture, APP_A, vec![win(11, 0, 0, 1920, 1080)]);
    let obs_tx = autonomous_app(&fixture, APP_A);
    fixture
        .handle
        .update_topology_with(single_display_snapshot(), &user_space);
    fixture.handle.launch_app(APP_A).expect("launch");
    wait_desired_names(&fixture, &["1001_11"]);
    // The owner turns event-driven now, so its paired post-write readback
    // is not ordered w.r.t. this test thread. Settle every startup attempt
    // and its publication before sampling, or a legitimate readback racing
    // the scripted failure would be mistaken for a failure publication.
    settle_known(&fixture.handle, std::time::Instant::now() + WAIT_TIMEOUT);
    let plan_before = fixture.handle.last_desired_geometry();
    let published_before = fixture.handle.diagnostics().observations_published;

    // A backend observation failure must not clobber retained state: the
    // plan is untouched and the failure is counted honestly.
    obs_tx
        .send(Err("fake hung app".to_owned()))
        .expect("backend send");
    let diagnostics = wait_diagnostics(
        &fixture.handle,
        |d| d.observation_failures >= 1,
        "observation failure",
    );
    flush(&fixture.handle);
    assert_eq!(
        fixture.handle.last_desired_geometry(),
        plan_before,
        "failed observation must preserve the retained plan"
    );
    assert_eq!(
        fixture.handle.diagnostics().observations_published,
        published_before,
        "failures never publish"
    );
    assert!(diagnostics.observation_failures >= 1, "{diagnostics:?}");
    shutdown_clean(&fixture);
}

#[test]
fn startup_change_and_readback_converge_without_replay() {
    let fixture = start(test_config());
    let v1 = vec![win(11, 0, 0, 960, 1080), win(12, 960, 0, 960, 1080)];
    configure_snapshot(&fixture, APP_A, v1.clone());
    let obs_tx = autonomous_app(&fixture, APP_A);
    fixture
        .handle
        .update_topology_with(single_display_snapshot(), &user_space);
    let generation = fixture.handle.launch_app(APP_A).expect("launch");

    // Startup handoff: worker-published, core-planned, worker-actuated.
    wait_desired_names(&fixture, &["1001_11", "1001_12"]);
    let first = wait_applied(&fixture);
    assert_eq!(first.generation, generation);

    // A frame receipt does not beat its owner observation: the paired report
    // follows the dispatch. Park on that send (ring order proves it follows
    // a dispatch) before scripting the change, so the publication
    // accounting below has no race. The read equals the startup send, so
    // this also proves equal facts are published when feedback is owed.
    wait_log_entries(
        &fixture.handle,
        |log| {
            let mut dispatched = false;
            for entry in log {
                if entry.kind == "frame" && entry.outcome == "dispatched" {
                    dispatched = true;
                } else if dispatched && entry.kind == "observation" && entry.outcome == "published"
                {
                    return true;
                }
            }
            false
        },
        "paired owner observation after frame dispatch",
    );
    let paired = wait_diagnostics(
        &fixture.handle,
        |d| d.observations_published >= 2,
        "startup and paired post-write publications",
    );
    assert_eq!(
        paired.observations_published, 2,
        "startup plus the paired post-write report: {paired:?}"
    );
    drain_applied(&fixture);

    // Change handoff: backend streams v2 (snapshot store updated alongside,
    // as live native state would be), the core re-plans, the worker
    // actuates the re-planned rects.
    let v2 = vec![win(11, 0, 0, 1920, 1080)];
    // The store is the readback source: it must carry the same focus
    // knowledge the stream reports, or the post-apply re-read honestly
    // differs from the last published state and republishes.
    configure_snapshot_focused(&fixture, APP_A, v2.clone(), Some(11));
    obs_tx
        .send(Ok(backend_snapshot(v2, Some(11))))
        .expect("backend send");
    wait_desired_names(&fixture, &["1001_11"]);
    flush(&fixture.handle);

    // Readback handoff: post-apply re-reads match the last published state,
    // so a matching read with no owed feedback is deduplicated. A report
    // that carries write feedback is published even with equal facts: it is
    // the completion's only carrier, so the count is not the pre-pair
    // startup+change baseline. Causal quiescence below still proves no
    // replay.
    let diagnostics = wait_diagnostics(
        &fixture.handle,
        |d| d.observations_published >= 3,
        "change publication",
    );
    assert!(
        diagnostics.observations_published >= 3,
        "startup, paired write feedback, and the change must publish: {diagnostics:?}"
    );
    // Causal quiescence instead of an absence window: the per-app worker
    // fence plus engine barriers repeat only while the watermark moves
    // (new work actually appearing). A replaying readback would keep
    // publishing and never let the fence rest.
    settle_known(&fixture.handle, std::time::Instant::now() + WAIT_TIMEOUT);
    flush(&fixture.handle);
    // Every genuinely dispatched write batch owes one paired report (its
    // completion carrier), so the settled count is startup + change + one
    // per batch. A redundant skip owes none. Exact equality proves the
    // readbacks reached a fixed point instead of replaying.
    let change_applied = drain_applied(&fixture);
    let expected = 3 + u64::from(!change_applied.is_empty());
    assert_eq!(
        fixture.handle.diagnostics().observations_published,
        expected,
        "no replay after convergence: {:?}",
        fixture.handle.diagnostics()
    );
    shutdown_clean(&fixture);
}

/// Wait until the engine has consumed worker-stamped observation `seq`
/// for (`pid`, `generation`). Engine-consume evidence only: the
/// `observation/applied` ring entry. Worker-send counters
/// (`observations_published`), queued submits, frame counts, and bare
/// flushes never satisfy this: the worker publishes asynchronously behind
/// the test thread, so a barrier queued before the publish proves nothing
/// about focus establishment. Discriminates by `seq` so startup (seq 1,
/// one window, unfocused) can never satisfy readiness for the focused
/// change (seq 2).
fn wait_observation_applied(fixture: &Fixture, pid: u32, generation: u64, seq: u64) {
    // Parks on the shared condition until the engine-consumed observation
    // lands in the ring (every append notifies) - never a poll, so no
    // wake is missed and no cadence is assumed. Discriminates by `seq`
    // (startup seq 1 can never satisfy readiness for the focused change
    // seq 2) and by the ring entry itself (worker send counters, queued
    // submits, frame counts, and bare flushes never satisfy this).
    wait_log_entries(
        &fixture.handle,
        |log| {
            log.iter().any(|e| {
                e.pid == pid
                    && e.generation == generation
                    && e.ref_id == seq
                    && e.kind == "observation"
                    && e.outcome == "applied"
            })
        },
        &format!("engine-applied observation pid={pid} gen={generation} seq={seq}"),
    );
}

#[test]
fn hung_observation_pump_cannot_stall_others() {
    let fixture = start(test_config());
    // A is gated inside its observation pump; B streams freely. A's
    // snapshot stays unconfigured until release, so only B drives the plan
    // while A is hung (its startup honestly fails instead of publishing
    // an unconfigured empty list as truth).
    let poll_gate = gate_poll_app(&fixture, APP_A);
    configure_snapshot(&fixture, APP_B, vec![win(21, 0, 0, 960, 1080)]);
    let obs_tx_b = autonomous_app(&fixture, APP_B);
    // Worker-lane focus need: the worker stamps published evidence at poll
    // time, so publish before the launches (nothing in flight to fence)
    // for B's focused backend observations to promote observed focus.
    fixture
        .handle
        .update_focus_evidence(tiler_macos::runtime::FocusEvidence {
            frontmost_pid: Some(APP_B),
            frontmost_bundle: None,
            ax_focus: Some((APP_B, Some(21))),
        });
    fixture
        .handle
        .update_topology_with(single_display_snapshot(), &user_space);
    let gen_b = fixture.handle.launch_app(APP_B).expect("launch B");
    let _gen_a = fixture.handle.launch_app(APP_A).expect("launch A");

    // While A sits in its pump, B's backend observation plus input both
    // progress (the rendezvous below proves the engine is not stalled).
    // Rendezvous on engine-consumed seq 2 (two windows, focused 21) before
    // the input step: the worker publishes asynchronously behind the test
    // thread, so a bare flush queued before the publish would race focus
    // establishment and the oracle would honestly refuse with no focus.
    obs_tx_b
        .send(Ok(backend_snapshot(
            vec![win(21, 0, 0, 480, 1080), win(22, 480, 0, 480, 1080)],
            Some(21),
        )))
        .expect("backend send");
    configure_snapshot(
        &fixture,
        APP_B,
        vec![win(21, 0, 0, 480, 1080), win(22, 480, 0, 480, 1080)],
    );
    wait_observation_applied(&fixture, APP_B, gen_b, 2);
    send_input_and_flush(&fixture, &[focus_key()], 1, 0);
    wait_desired_names(&fixture, &["1002_21", "1002_22"]);

    let diagnostics = fixture.handle.diagnostics();
    assert!(diagnostics.input_forwarded >= 1, "input must progress");
    assert_eq!(
        fixture.handle.app_generation(APP_B),
        Some(gen_b),
        "B keeps its lifetime while A is hung"
    );

    // Release A: configure its snapshot before releasing the pump, so the
    // post-release readback (startup already failed honestly) deterministically
    // sees truth; the pump drains, the readback publishes, and the runtime
    // shuts down clean (no panic, no retained handle).
    configure_snapshot(&fixture, APP_A, vec![win(11, 0, 0, 960, 1080)]);
    release_gate(&poll_gate);
    wait_desired_names(&fixture, &["1001_11", "1002_21", "1002_22"]);
    shutdown_clean(&fixture);
}

// -- Structured normal observability + honest teardown ----------------------
// These tests cover the normal-log sink seam and the no-false-clean rules:
// failed starts stay reaped, teardown failures and EOS poison the outcome,
// and a slow sink never stalls the engine.

struct CollectSink {
    events: Mutex<Vec<LogEvent>>,
    wake: Condvar,
}

impl CollectSink {
    fn new() -> Self {
        Self {
            events: Mutex::new(Vec::new()),
            wake: Condvar::new(),
        }
    }
}

impl LogSink for CollectSink {
    fn write(&self, event: &LogEvent) {
        self.events.lock().expect("mutex").push(event.clone());
        // Wake any parked `wait_sink`: the write itself is the causal edge.
        self.wake.notify_all();
    }
}

fn collected_kinds(sink: &CollectSink) -> Vec<(String, String)> {
    sink.events
        .lock()
        .expect("mutex")
        .iter()
        .map(|e| (e.kind.to_owned(), e.outcome.to_owned()))
        .collect()
}

/// Rendezvous with the async sink: park on the sink's own condition
/// (each `write` notifies) until an event matches or the bound expires.
/// Diagnostics-only waits race the logger thread, so sink assertions must
/// wait on the sink itself, never on counters alone. The bound is genuine.
fn wait_sink(sink: &CollectSink, wanted: impl Fn(&LogEvent) -> bool, what: &str) {
    let deadline = std::time::Instant::now() + WAIT_TIMEOUT;
    let mut events = sink.events.lock().expect("mutex");
    loop {
        if events.iter().any(&wanted) {
            return;
        }
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        assert!(!remaining.is_zero(), "sink never showed {what}");
        events = sink
            .wake
            .wait_timeout(events, remaining)
            .unwrap_or_else(|poison| poison.into_inner())
            .0;
    }
}

/// True when `wanted` appears as an ordered subsequence of `got`.
fn contains_ordered(got: &[(String, String)], wanted: &[(&str, &str)]) -> bool {
    let mut index = 0;
    for entry in got {
        if index < wanted.len() && entry.0 == wanted[index].0 && entry.1 == wanted[index].1 {
            index += 1;
        }
    }
    index == wanted.len()
}

fn start_with_collect(
    config: RuntimeConfig,
    sink: Arc<CollectSink>,
) -> (
    RuntimeHandle,
    Arc<FakeAxInner>,
    mpsc::Receiver<AppliedRecord>,
    mpsc::Receiver<EnteredRecord>,
    mpsc::Sender<RawKeyEvent>,
) {
    let (applied_tx, applied_rx) = mpsc::channel::<AppliedRecord>();
    let (entered_tx, entered_rx) = mpsc::channel::<EnteredRecord>();
    let (input_tx, input_rx) = mpsc::channel::<RawKeyEvent>();
    let ax = Arc::new(FakeAxInner {
        applied_tx,
        entered_tx,
        focus_entered_tx: mpsc::channel::<EnteredRecord>().0,
        gates: Mutex::new(BTreeMap::new()),
        create_gates: Mutex::new(BTreeMap::new()),
        poll_gates: Mutex::new(BTreeMap::new()),
        focus_gates: Mutex::new(BTreeMap::new()),
        focus_evidence: Mutex::new(BTreeMap::new()),
        scoped: Mutex::new(BTreeMap::new()),
        snapshot_fail: Mutex::new(BTreeSet::new()),
        poll_inboxes: Mutex::new(BTreeMap::new()),
        worker_wakes: Mutex::new(BTreeMap::new()),
        panic_pids: Mutex::new(BTreeSet::new()),
        fail_create: AtomicBool::new(false),
        timeout_once: Mutex::new(BTreeSet::new()),
        fail_status_once: Mutex::new(BTreeSet::new()),
        shutdown_fail: Mutex::new(BTreeSet::new()),
        exit_tx: mpsc::channel::<u32>().0,
    });
    let input = Arc::new(FakeInputFactory {
        rx: Mutex::new(Some(input_rx)),
        panic_on_next: AtomicBool::new(false),
        fail_create: AtomicBool::new(false),
        create_gate: Mutex::new(None),
        exit_tx: None,
    });
    let handle = Runtime::start_with_sink(
        config,
        Arc::new(FakeAxFactory {
            inner: Arc::clone(&ax),
        }),
        input,
        sink.clone(),
    )
    .expect("runtime starts");
    (handle, ax, applied_rx, entered_rx, input_tx)
}

#[test]
fn structured_sink_reconstructs_start_to_stop() {
    let sink = Arc::new(CollectSink::new());
    let (handle, ax, applied_rx, _entered_rx, _input_tx) =
        start_with_collect(test_config(), Arc::clone(&sink));
    // The owner read is the only completion carrier: startup publishes this
    // scripted truth and the post-write read pairs the applied result with
    // equal fresh facts.
    install_snapshot(&ax, APP_A, vec![win(11, 0, 0, 1920, 1080)]);
    handle.update_topology_with(single_display_snapshot(), &user_space);
    handle.launch_app(APP_A).expect("launch");
    assert!(handle.flush(FLUSH_TIMEOUT));
    let applied = applied_rx
        .recv_timeout(WAIT_TIMEOUT)
        .expect("applied frame arrives");
    assert_eq!(applied.pid, APP_A);
    // The async completion lands engine-side; rendezvous before stopping so
    // the sink sees the full chain.
    wait_diagnostics(
        &handle,
        |d| d.completions.get("applied").copied().unwrap_or(0) >= 1,
        "applied completion",
    );
    // Completion detail is preserved, not dropped: elapsed millis ride the
    // count and the outcome stays a static token. Rendezvous on the sink
    // itself: the diagnostics wait above races the logger thread.
    wait_sink(
        &sink,
        |e| e.kind == "ax-result" && e.outcome == "applied",
        "applied completion in the sink",
    );
    let report = handle.shutdown(Duration::from_secs(5));
    assert_eq!(report.outcome, ShutdownOutcome::Clean, "{report:?}");
    // The logger drains under shutdown; park on the sink's own condition
    // for the stop-signalled entry instead of assuming write timing. The
    // bound is a genuine failure bound. (Only entries queued while the
    // logger lives can be awaited: terminal report entries may drop when
    // the queue is full, but everything the assertions below need precedes
    // stop-signalled in FIFO order.)
    let deadline = std::time::Instant::now() + WAIT_TIMEOUT;
    let mut events = sink.events.lock().expect("mutex");
    loop {
        if events
            .iter()
            .any(|e| e.kind == "shutdown" && e.outcome == "stop-signalled")
        {
            break;
        }
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        assert!(
            !remaining.is_zero(),
            "sink never showed shutdown stop-signalled"
        );
        events = sink
            .wake
            .wait_timeout(events, remaining)
            .unwrap_or_else(|poison| poison.into_inner())
            .0;
    }
    drop(events);
    let kinds = collected_kinds(&sink);
    for wanted in [
        ("runtime", "started"),
        ("lifecycle", "launched"),
        ("observation", "applied"),
        ("ax-result", "applied"),
        ("shutdown", "stop-signalled"),
    ] {
        assert!(
            contains_ordered(&kinds, &[wanted]),
            "sink must see {wanted:?}: {kinds:?}"
        );
    }
    // The world plan reply proves the core step ran between observation
    // and frame (one complete reply per dispatch, never domain fragments).
    assert!(
        contains_ordered(&kinds, &[("core-reply", "reconcile-accepted")]),
        "sink must see the core reply: {kinds:?}"
    );
    assert!(
        contains_ordered(
            &kinds,
            &[
                ("runtime", "started"),
                ("lifecycle", "launched"),
                ("observation", "applied"),
            ]
        ) && contains_ordered(
            &kinds,
            &[
                ("frame", "emitted"),
                ("ax-result", "applied"),
                ("shutdown", "stop-signalled"),
            ]
        ),
        "sink must order start->launch->obs->core->frame->completion->stop: {kinds:?}"
    );
    // No user content in the sink: every kind/outcome is a static token and
    // every event carries numeric identity plus a monotonic timestamp.
    let events = sink.events.lock().expect("mutex").clone();
    assert!(!events.is_empty());
    let mut last_seq = 0;
    for event in &events {
        assert!(event.seq > last_seq, "correlation must be monotonic");
        last_seq = event.seq;
        assert!(!event.kind.is_empty() && !event.outcome.is_empty());
    }
}

#[test]
fn failed_completion_reason_is_sanitized_not_leaked() {
    let sink = Arc::new(CollectSink::new());
    let (handle, ax, applied_rx, _entered_rx, _input_tx) =
        start_with_collect(test_config(), Arc::clone(&sink));
    // A refused apply still owes one owner read: the scripted store carries
    // the same facts so the timeout pairs instead of being retained forever.
    install_snapshot(&ax, APP_A, vec![win(11, 0, 0, 1920, 1080)]);
    handle.update_topology_with(single_display_snapshot(), &user_space);
    // A refused apply reports dispatch truth with a sanitized static token;
    // the raw backend string never reaches the sink.
    ax.timeout_once.lock().expect("mutex").insert(APP_A);
    let generation = handle.launch_app(APP_A).expect("launch");
    assert!(handle.flush(FLUSH_TIMEOUT));
    wait_diagnostics(
        &handle,
        |d| d.completions.get("timeout").copied().unwrap_or(0) >= 1,
        "timeout completion",
    );
    // Fence the paired round before the absence check: the completion and
    // its owner observation are engine-consumed, and nothing may re-actuate
    // after them.
    assert!(
        handle.wait_app_settled_for_test(APP_A, generation, WAIT_TIMEOUT),
        "timeout round must settle before the absence check"
    );
    assert!(
        applied_rx.try_recv().is_err(),
        "a timeout must not fabricate an applied frame"
    );
    // Same sink race as above: rendezvous on the sink event itself.
    wait_sink(
        &sink,
        |e| e.kind == "ax-result" && e.outcome == "timeout" && e.count == 2000,
        "timeout completion with elapsed in the sink",
    );
    let report = handle.shutdown(Duration::from_secs(5));
    assert_eq!(report.outcome, ShutdownOutcome::Clean, "{report:?}");
}

#[test]
fn slow_sink_never_stalls_engine_or_input() {
    // A sink that blocks until released: the bounded queue must saturate
    // (counted drops) while the engine and input keep progressing.
    struct SlowSink {
        gate: Arc<Gate>,
        events: Mutex<Vec<LogEvent>>,
    }
    impl LogSink for SlowSink {
        fn write(&self, event: &LogEvent) {
            let released = self.gate.released.lock().expect("mutex");
            let mut released = released;
            while !*released {
                released = self.gate.cond.wait(released).expect("mutex");
            }
            self.events.lock().expect("mutex").push(event.clone());
        }
    }
    let gate = Arc::new(Gate {
        released: Mutex::new(false),
        cond: Condvar::new(),
    });
    let sink = Arc::new(SlowSink {
        gate: Arc::clone(&gate),
        events: Mutex::new(Vec::new()),
    });
    let config = RuntimeConfig {
        log_queue_depth: 4,
        engine_queue_depth: 128,
        ..test_config()
    };
    let (applied_tx, applied_rx) = mpsc::channel::<AppliedRecord>();
    let (entered_tx, _entered_rx) = mpsc::channel::<EnteredRecord>();
    let (input_tx, input_rx) = mpsc::channel::<RawKeyEvent>();
    let ax = Arc::new(FakeAxInner {
        applied_tx,
        entered_tx,
        focus_entered_tx: mpsc::channel::<EnteredRecord>().0,
        gates: Mutex::new(BTreeMap::new()),
        create_gates: Mutex::new(BTreeMap::new()),
        poll_gates: Mutex::new(BTreeMap::new()),
        focus_gates: Mutex::new(BTreeMap::new()),
        focus_evidence: Mutex::new(BTreeMap::new()),
        scoped: Mutex::new(BTreeMap::new()),
        snapshot_fail: Mutex::new(BTreeSet::new()),
        poll_inboxes: Mutex::new(BTreeMap::new()),
        worker_wakes: Mutex::new(BTreeMap::new()),
        panic_pids: Mutex::new(BTreeSet::new()),
        fail_create: AtomicBool::new(false),
        timeout_once: Mutex::new(BTreeSet::new()),
        fail_status_once: Mutex::new(BTreeSet::new()),
        shutdown_fail: Mutex::new(BTreeSet::new()),
        exit_tx: mpsc::channel::<u32>().0,
    });
    let input = Arc::new(FakeInputFactory {
        rx: Mutex::new(Some(input_rx)),
        panic_on_next: AtomicBool::new(false),
        fail_create: AtomicBool::new(false),
        create_gate: Mutex::new(None),
        exit_tx: None,
    });
    let handle = Runtime::start_with_sink(
        config,
        Arc::new(FakeAxFactory { inner: ax }),
        input,
        sink.clone(),
    )
    .expect("runtime starts");
    let revision = handle.update_topology_with(single_display_snapshot(), &user_space);
    let generation = handle.launch_app(APP_A).expect("launch");
    // Flood observations while the sink is blocked: the engine must still
    // drain them (barrier proves it) and the saturated log queue must drop
    // counted instead of stalling anyone.
    for seq in 1..=20u64 {
        handle.submit_scoped_observation(obs(
            APP_A,
            generation,
            seq,
            vec![win(11, 0, 0, 1920, 1080)],
            Some(11),
            revision,
        ));
    }
    input_tx.send(focus_key()).expect("input send");
    assert!(handle.flush(FLUSH_TIMEOUT), "engine must not stall on sink");
    wait_diagnostics(
        &handle,
        |d| d.input_forwarded >= 1,
        "input classification behind a blocked sink",
    );
    assert!(
        applied_rx.recv_timeout(WAIT_TIMEOUT).is_ok(),
        "frames must actuate behind a blocked sink"
    );
    let diagnostics = handle.diagnostics();
    assert!(
        diagnostics.logger_dropped >= 1,
        "saturation must drop counted: {diagnostics:?}"
    );
    // Bounded shutdown while the logger is still blocked: the logger handle
    // is retained (dirty, never a false clean), never an unbounded wait.
    let start = std::time::Instant::now();
    let report = handle.shutdown(Duration::from_millis(300));
    assert!(
        start.elapsed() < Duration::from_secs(5),
        "shutdown must respect the deadline: {:?}",
        start.elapsed()
    );
    assert_eq!(report.outcome, ShutdownOutcome::DirtyTimeout, "{report:?}");
    assert!(report.retained >= 1, "slow logger must be retained");
    // Release the sink: the retained logger drains and reaps to empty.
    release_gate(&gate);
    let deadline = std::time::Instant::now() + WAIT_TIMEOUT;
    let reap = loop {
        let reap = handle.reap();
        if reap.remaining == 0 || std::time::Instant::now() >= deadline {
            break reap;
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(reap.remaining, 0, "released logger must reap: {reap:?}");
}

#[test]
fn teardown_failure_is_unclean_not_clean() {
    let fixture = start(test_config());
    let revision = fixture
        .handle
        .update_topology_with(single_display_snapshot(), &user_space);
    let generation = fixture.handle.launch_app(APP_A).expect("launch");
    fixture
        .ax
        .shutdown_fail
        .lock()
        .expect("mutex")
        .insert(APP_A);
    fixture.handle.submit_scoped_observation(obs(
        APP_A,
        generation,
        1,
        vec![win(11, 0, 0, 1920, 1080)],
        Some(11),
        revision,
    ));
    flush(&fixture.handle);
    let report = fixture.handle.shutdown(Duration::from_secs(5));
    assert_eq!(report.outcome, ShutdownOutcome::Unclean, "{report:?}");
    // Single accounting: the live teardown error is logged, and the join
    // adds the persistent evidence exactly once — never both.
    assert_eq!(
        report.unclean, 1,
        "teardown failure counts once: {report:?}"
    );
    let diagnostics = fixture.handle.diagnostics();
    assert_eq!(
        diagnostics.worker_unclean_observed, 1,
        "teardown evidence persists exactly once: {diagnostics:?}"
    );
    assert!(
        fixture
            .handle
            .log_snapshot()
            .iter()
            .any(|e| e.kind == "observer" && e.outcome == "teardown-failed"),
        "teardown failure must be logged"
    );
    // The terminal report replays exactly: no false clean on repeat.
    let again = fixture.handle.shutdown(Duration::from_secs(1));
    assert_eq!(again, report, "terminal report must replay exactly");
}

#[test]
fn reaped_worker_panic_still_poisons_shutdown() {
    let fixture = start(test_config());
    let revision = fixture
        .handle
        .update_topology_with(single_display_snapshot(), &user_space);
    fixture.handle.launch_app(APP_A).expect("launch");
    fixture.ax.panic_pids.lock().expect("mutex").insert(APP_A);
    fixture.handle.submit_scoped_observation(obs(
        APP_A,
        1,
        1,
        vec![win(11, 0, 0, 1920, 1080)],
        Some(11),
        revision,
    ));
    flush(&fixture.handle);
    let _ = wait_entered(&fixture, APP_A);
    // The panicked generation exited: a replacement launch reaps the panic
    // (bounded retry on the honest overlap refusal) and the evidence
    // persists past the reap.
    let deadline = std::time::Instant::now() + WAIT_TIMEOUT;
    let gen2 = loop {
        match fixture.handle.launch_app_async(APP_A) {
            Ok(generation) => break generation,
            Err(StartupError::PreviousGenerationRunning { .. }) => {
                assert!(
                    std::time::Instant::now() < deadline,
                    "panicked worker never exited"
                );
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(other) => panic!("unexpected launch outcome: {other:?}"),
        }
    };
    assert!(gen2 > 1);
    assert!(
        fixture.handle.diagnostics().worker_panics_observed >= 1,
        "reaped panic must persist"
    );
    let report = fixture.handle.shutdown(Duration::from_secs(5));
    assert_eq!(report.outcome, ShutdownOutcome::Panic, "{report:?}");
}

#[test]
fn blocked_input_startup_retains_handle_for_reap() {
    // The input factory blocks inside creation; the bounded startup timeout
    // fails fast with a dirty report while keeping the handle reachable.
    let (applied_tx, _applied_rx) = mpsc::channel::<AppliedRecord>();
    let (entered_tx, _entered_rx) = mpsc::channel::<EnteredRecord>();
    let (_input_tx, input_rx) = mpsc::channel::<RawKeyEvent>();
    let ax = Arc::new(FakeAxInner {
        applied_tx,
        entered_tx,
        focus_entered_tx: mpsc::channel::<EnteredRecord>().0,
        gates: Mutex::new(BTreeMap::new()),
        create_gates: Mutex::new(BTreeMap::new()),
        poll_gates: Mutex::new(BTreeMap::new()),
        focus_gates: Mutex::new(BTreeMap::new()),
        focus_evidence: Mutex::new(BTreeMap::new()),
        scoped: Mutex::new(BTreeMap::new()),
        snapshot_fail: Mutex::new(BTreeSet::new()),
        poll_inboxes: Mutex::new(BTreeMap::new()),
        worker_wakes: Mutex::new(BTreeMap::new()),
        panic_pids: Mutex::new(BTreeSet::new()),
        fail_create: AtomicBool::new(false),
        timeout_once: Mutex::new(BTreeSet::new()),
        fail_status_once: Mutex::new(BTreeSet::new()),
        shutdown_fail: Mutex::new(BTreeSet::new()),
        exit_tx: mpsc::channel::<u32>().0,
    });
    let create_gate = Arc::new(Gate {
        released: Mutex::new(false),
        cond: Condvar::new(),
    });
    let input = Arc::new(FakeInputFactory {
        rx: Mutex::new(Some(input_rx)),
        panic_on_next: AtomicBool::new(false),
        fail_create: AtomicBool::new(false),
        create_gate: Mutex::new(Some(Arc::clone(&create_gate))),
        exit_tx: None,
    });
    let config = RuntimeConfig {
        startup_ready_timeout: Duration::from_millis(150),
        ..test_config()
    };
    let start = std::time::Instant::now();
    let failure = match Runtime::start(config, Arc::new(FakeAxFactory { inner: ax }), input) {
        Err(failure) => failure,
        Ok(_) => panic!("blocked input must fail startup"),
    };
    assert!(
        start.elapsed() < Duration::from_secs(5),
        "startup must respect its bound: {:?}",
        start.elapsed()
    );
    assert!(
        matches!(failure.error, StartupError::InputRefused(_)),
        "expected input not-ready, got {:?}",
        failure.error
    );
    assert_ne!(
        failure.report.outcome,
        ShutdownOutcome::Clean,
        "blocked start must not report clean: {:?}",
        failure.report
    );
    assert!(
        failure.report.retained >= 1,
        "blocked owner must be retained: {:?}",
        failure.report
    );
    assert!(!failure.handle.is_running());
    // Releasing lets the blocked creation finish and the owner exit; the
    // retained handle then reaps to empty with no false clean.
    release_gate(&create_gate);
    let deadline = std::time::Instant::now() + WAIT_TIMEOUT;
    let reap = loop {
        let reap = failure.handle.reap();
        if reap.remaining == 0 || std::time::Instant::now() >= deadline {
            break reap;
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(reap.remaining, 0, "released start must reap: {reap:?}");
    let again = failure.handle.shutdown(Duration::from_secs(1));
    assert_eq!(again, failure.report, "terminal report must replay exactly");
}

#[test]
fn failed_ax_status_reaches_sink_as_allowlisted_token() {
    let sink = Arc::new(CollectSink::new());
    let (handle, ax, _applied_rx, _entered_rx, _input_tx) =
        start_with_collect(test_config(), Arc::clone(&sink));
    // One refused apply carrying a specific OS status: the completion must
    // preserve the cause as an allowlisted token instead of collapsing it
    // into the coarse `failed-set` bucket. The owner read carries it, so the
    // scripted truth is installed before launch.
    install_snapshot(&ax, APP_A, vec![win(11, 0, 0, 1920, 1080)]);
    handle.update_topology_with(single_display_snapshot(), &user_space);
    ax.fail_status_once.lock().expect("mutex").insert(APP_A);
    handle.launch_app(APP_A).expect("launch");
    assert!(handle.flush(FLUSH_TIMEOUT));
    wait_diagnostics(
        &handle,
        |d| {
            d.completions
                .get("failed-ax-cannot-complete")
                .copied()
                .unwrap_or(0)
                >= 1
        },
        "allowlisted completion",
    );
    wait_sink(
        &sink,
        |e| e.kind == "ax-result" && e.outcome == "failed-ax-cannot-complete",
        "allowlisted completion in the sink",
    );
    // The raw backend string never reaches the sink: every outcome is a
    // static token with no status text, separators, or content.
    assert!(
        sink.events
            .lock()
            .expect("mutex")
            .iter()
            .all(|e| !e.outcome.contains(':') && !e.outcome.contains("kAX")),
        "no raw reason leaks: {:?}",
        sink.events.lock().expect("mutex")
    );
    let report = handle.shutdown(Duration::from_secs(5));
    assert_eq!(report.outcome, ShutdownOutcome::Clean, "{report:?}");
}

#[test]
fn observation_failure_outcome_is_sanitized_token() {
    let fixture = start(test_config());
    fixture.handle.launch_app(APP_A).expect("launch");
    // The startup snapshot is refused: the worker logs the sanitized token
    // for the refusal, never the raw backend string, and publishes nothing
    // (an error is never an empty observation).
    fixture
        .ax
        .snapshot_fail
        .lock()
        .expect("mutex")
        .insert(APP_A);
    wait_diagnostics(
        &fixture.handle,
        |d| d.observation_failures >= 1,
        "observation failure",
    );
    flush(&fixture.handle);
    let log = fixture.handle.log_snapshot();
    let outcomes: Vec<&str> = log
        .iter()
        .filter(|e| e.kind == "observation")
        .map(|e| e.outcome)
        .collect();
    assert!(!outcomes.is_empty(), "failure must be logged: {log:?}");
    assert!(
        outcomes.iter().all(|o| *o == "failed-snapshot"),
        "refusal sanitizes to its bucket: {outcomes:?}"
    );
    assert!(
        log.iter()
            .all(|e| !e.outcome.contains("fake") && !e.outcome.contains("1001")),
        "no backend strings leak into outcomes: {log:?}"
    );
    assert!(
        fixture.handle.last_desired_geometry().is_empty(),
        "a failed observation publishes nothing"
    );
    shutdown_clean(&fixture);
}

#[test]
fn dropped_handle_exits_workers_without_join() {
    let fixture = start(test_config());
    let gate = gate_app(&fixture, APP_A);
    let revision = fixture
        .handle
        .update_topology_with(single_display_snapshot(), &user_space);
    let generation = fixture.handle.launch_app(APP_A).expect("launch");
    // Two windows so the taken batch holds two commands: the first is
    // provably inflight (entered rendezvous) while the second is still
    // taken-but-unstarted when the handle drops.
    fixture.handle.submit_scoped_observation(obs(
        APP_A,
        generation,
        1,
        vec![win(11, 0, 0, 960, 1080), win(12, 960, 0, 960, 1080)],
        Some(11),
        revision,
    ));
    flush(&fixture.handle);
    let entered = wait_entered(&fixture, APP_A);
    assert_eq!(entered.cmd_id, 1, "first command is inflight");
    // Dropping the handle signals every app stop plus the frame slot (no
    // join): the worker must observe it without any shutdown call.
    // The exit edge is captured before the drop (a terminal mark alone
    // would not prove teardown or whole-thread exit).
    let Fixture {
        handle,
        applied_rx,
        exit_rx,
        ..
    } = fixture;
    drop(handle);
    release_gate(&gate);
    // The inflight call may finish (taken is not inflight): exactly one
    // dispatch truth arrives...
    let first = applied_rx
        .recv_timeout(WAIT_TIMEOUT)
        .expect("inflight call finishes");
    assert_eq!(first.cmd_id, 1);
    // ...but the taken second command never starts. The owning worker's
    // exit edge proves its loop already exited (no further command can
    // start after it), so the empty drain below is exact rather than a
    // timing oracle. Before the Drop fix no stop ever arrived: the second
    // record would appear and the worker would park forever retaining
    // `Shared`.
    exit_rx
        .recv_timeout(WAIT_TIMEOUT)
        .expect("stopped worker must exit");
    assert!(
        applied_rx.try_recv().is_err(),
        "a stopped worker starts no further commands"
    );
}

#[test]
fn borrowed_clone_drop_leaves_engine_and_workers_usable() {
    // Regression for the inverse-leg `outcome=noreply-engine-down`: the
    // managed-send effect backend is constructed with a per-leg
    // `handle.clone()`, and once its owner thread already exists the send
    // controller drops the next leg's factory without spawning — dropping
    // that borrowed clone. The old `Drop` signalled
    // stop_engine/all-app stop/frames on EVERY clone drop, so the second
    // leg killed the live engine before its facts query. Borrowed drops
    // must leave the engine and observers usable; only the final owning
    // handle drop tears down.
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
            vec![win(11, 0, 0, 960, 1080)],
            Some(11),
            revision,
        )),
        SubmitOutcome::Accepted
    );
    flush(&fixture.handle);
    // First leg's effect owner holds a clone for its lifetime ...
    let _effect_backend_handle = fixture.handle.clone();
    // ... while the second leg's factory (and its clone) drops without
    // spawning because the owner thread already exists.
    {
        let handle_clone = fixture.handle.clone();
        let factory = move || handle_clone;
        drop(factory);
    }
    // No sleep: the barrier, submit, and facts query below are the
    // deterministic oracles. Post-fix the engine never stops, so they
    // answer at once; pre-fix the drop signals stop synchronously and
    // the engine exits promptly, so at least one of them fails.
    assert!(
        fixture.handle.is_running(),
        "borrowed clone drop must not stop the engine"
    );
    assert!(
        fixture.handle.flush(FLUSH_TIMEOUT),
        "engine still answers barriers after borrowed drop"
    );
    assert_eq!(
        fixture.handle.submit_scoped_observation(obs(
            APP_A,
            generation,
            2,
            vec![win(11, 0, 0, 960, 1080)],
            Some(11),
            revision,
        )),
        SubmitOutcome::Accepted,
        "observers stay admitted after borrowed drop"
    );
    flush(&fixture.handle);
    assert!(
        fixture
            .handle
            .query_managed_facts("1001_11", WAIT_TIMEOUT)
            .is_some(),
        "engine still answers managed-facts queries after borrowed drop"
    );
    drop(_effect_backend_handle);
    assert!(
        fixture.handle.is_running(),
        "effect-backend clone drop must not stop the engine either"
    );
    shutdown_clean(&fixture);
}

#[cfg(unix)]
#[test]
fn intent_store_mode_is_disabled_by_default_and_isolated_reaches_engine() {
    use std::os::unix::fs::PermissionsExt;

    // Default test config inherits `IntentStoreMode::Disabled`: start must
    // open no store, so nothing in the process can read or write the real
    // per-user intent store.
    let fixture = start(test_config());
    assert!(
        fixture.handle.diagnostics().intent_store_dir.is_none(),
        "disabled default must not open an intent store"
    );
    shutdown_clean(&fixture);

    // Opt-in isolated mode reaches engine startup and publishes the exact
    // directory the engine opened.
    let dir = std::env::temp_dir().join(format!(
        "omnitiler-intent-integration-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock after epoch")
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).expect("create isolated intent dir");
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))
        .expect("isolated intent dir mode");
    let config = RuntimeConfig {
        intent_store: IntentStoreMode::Isolated(dir.clone()),
        ..test_config()
    };
    let fixture = start(config);
    let reported = fixture.handle.diagnostics().intent_store_dir;
    if tiler_macos::ffi::audit_self().is_ok() {
        assert_eq!(
            reported.as_deref(),
            Some(dir.to_string_lossy().as_ref()),
            "engine publishes the exact isolated store dir"
        );
    } else {
        assert_eq!(reported, None, "no live namespace: store refuses closed");
    }
    shutdown_clean(&fixture);
    let _ = std::fs::remove_dir_all(&dir);
}
