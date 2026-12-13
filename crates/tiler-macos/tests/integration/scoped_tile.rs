//! Scoped-tile integration tests (offline, portable).
//!
//! Fakes drive the runtime through the native surface: revision-fenced
//! topology contexts, membership-carrying scoped snapshots, per-domain core
//! sessions over actual work areas, owner-dispatched focus, partial-write
//! completions, and the float-toggle input path. No live AX, no taps, no
//! Spaces, no desktop effects.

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
use tiler_macos::runtime::{
    AxCompletion, EngineManagedFacts, FocusCommand, FocusEvidence, FocusRoute,
    NativeCreationRequest, ObservedWindow, Runtime, RuntimeConfig, RuntimeHandle,
    ScopedBackendSnapshot, ScopedObservation, ScopedWindowMeta, ShutdownOutcome, SubmitOutcome,
    TopologyMode,
};
use tiler_macos::runtime_backend::{
    AxBackend, AxBackendFactory, InputSource, InputSourceFactory, RawKeyEvent,
};
use tiler_macos::topology;

const APP_A: u32 = 1001;
const APP_B: u32 = 1002;
const APP_C: u32 = 1003;
const FLUSH: Duration = Duration::from_secs(5);
const WAIT: Duration = Duration::from_secs(5);

// -- Scripted host inventory -------------------------------------------------

/// One scripted native world per app: the single owner read lane. The test
/// mutates host state only; each owning worker snapshots its own windows,
/// membership and focus on its next poll. A landed frame write updates this
/// inventory before the owner's paired post-write read, so every readback is
/// the host's actual retained frame, never the requested plan.
#[derive(Default)]
struct ScriptedHost {
    state: Mutex<HostState>,
    /// Owner-worker runloop wakes registered at backend creation. Every
    /// scripted mutation pokes the affected owner explicitly: the worker
    /// parks event-driven and never samples a poll cadence.
    wakes: Mutex<BTreeMap<u32, MainWakeSignal>>,
}

#[derive(Default)]
struct HostState {
    windows: BTreeMap<u32, Vec<HostWindow>>,
    /// App-local focused window, as its own toolkit would report it.
    focus: BTreeMap<u32, u32>,
    /// Per-app read generation consumed by exactly one owner poll.
    epochs: BTreeMap<u32, u64>,
}

#[derive(Clone)]
struct HostWindow {
    window: ObservedWindow,
    spaces: Vec<u64>,
}

impl ScriptedHost {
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

    fn add_window(&self, pid: u32, window: ObservedWindow, spaces: &[u64]) {
        {
            let mut state = self.state.lock().expect("mutex");
            state.windows.entry(pid).or_default().push(HostWindow {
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
            if state.focus.get(&pid) == Some(&wid) {
                state.focus.remove(&pid);
            }
            bump_epoch(&mut state, pid);
        }
        self.wake_owner(pid);
    }

    /// Replace this app's whole inventory (an app-side frame/membership
    /// change) and wake its owner exactly once.
    fn set_windows(&self, pid: u32, rows: Vec<(ObservedWindow, Vec<u64>)>) {
        {
            let mut state = self.state.lock().expect("mutex");
            let windows: Vec<HostWindow> = rows
                .into_iter()
                .map(|(window, spaces)| HostWindow { window, spaces })
                .collect();
            let focused = state.focus.get(&pid).copied();
            if focused.is_some_and(|wid| !windows.iter().any(|row| row.window.wid == wid)) {
                state.focus.remove(&pid);
            }
            state.windows.insert(pid, windows);
            bump_epoch(&mut state, pid);
        }
        self.wake_owner(pid);
    }

    /// An exogenous native move: the app's own frame changes without any
    /// tile write, so the next owner read reports exactly this rect.
    fn set_window_rect(&self, pid: u32, wid: u32, rect: (i32, i32, i32, i32)) {
        {
            let mut state = self.state.lock().expect("mutex");
            let row = state
                .windows
                .get_mut(&pid)
                .and_then(|windows| windows.iter_mut().find(|row| row.window.wid == wid))
                .unwrap_or_else(|| panic!("scripted window {pid}_{wid} is not hosted"));
            row.window.x = rect.0;
            row.window.y = rect.1;
            row.window.w = rect.2;
            row.window.h = rect.3;
            bump_epoch(&mut state, pid);
        }
        self.wake_owner(pid);
    }

    fn set_focus(&self, pid: u32, wid: Option<u32>) {
        {
            let mut state = self.state.lock().expect("mutex");
            match wid {
                Some(wid) => {
                    state.focus.insert(pid, wid);
                }
                None => {
                    state.focus.remove(&pid);
                }
            }
            bump_epoch(&mut state, pid);
        }
        self.wake_owner(pid);
    }

    /// Wake one owner for an ordinary poll whose world did not change. An
    /// equal snapshot without frame feedback must deduplicate, never
    /// republish.
    fn bump(&self, pid: u32) {
        {
            let mut state = self.state.lock().expect("mutex");
            bump_epoch(&mut state, pid);
        }
        self.wake_owner(pid);
    }

    /// Geometry the host actually holds (the native truth a later read
    /// reports), keyed by `pid_wid`.
    fn actual_geometry(&self) -> BTreeMap<String, (i32, i32, i32, i32)> {
        let state = self.state.lock().expect("mutex");
        state
            .windows
            .iter()
            .flat_map(|(pid, windows)| {
                windows.iter().map(move |row| {
                    (
                        format!("{pid}_{}", row.window.wid),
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
            .get(&pid)
            .copied()
            .filter(|wid| windows.iter().any(|row| row.window.wid == *wid));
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
            // reports, and a fresh complete CG read for this PID.
            focus_cg_owned: focused.is_some(),
            focus_evidence: None,
            sys_focus: focused.map(|wid| (pid, Some(wid))),
            global_focus: None,
            meta: meta_rows,
            excluded: 0,
            excluded_reasons: Vec::new(),
            cg_complete: true,
            cg_owner_wids,
            cg_alive: Vec::new(),
            revision: 0,
        }
    }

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

    /// Record the frame the write actually left behind. A completion
    /// readback, when present, is the host's clamped truth and wins over the
    /// requested rect. No epoch bump: the owning worker's paired post-write
    /// read publishes it, and no other owner observes this app's windows.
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

fn bump_epoch(state: &mut HostState, pid: u32) {
    *state.epochs.entry(pid).or_default() += 1;
}

// -- Fakes -------------------------------------------------------------------

/// One applied frame: pid, cmd id, window id, rect, topology revision.
type AppliedRecord = (u32, u64, String, (i32, i32, i32, i32), u64);

struct FakeInner {
    applied_tx: mpsc::Sender<AppliedRecord>,
    /// Scripted scoped snapshots per pid (absent = read fails closed, so
    /// manually driven tests keep their own sequence space).
    scoped: Mutex<BTreeMap<u32, ScopedBackendSnapshot>>,
    /// Owner-lane world for the hosted tests; absent keeps the legacy static
    /// snapshot lane used by direct-submission tests.
    host: Option<Arc<ScriptedHost>>,
    /// Autonomous scoped inboxes, one per pid, installed before launch.
    poll_inboxes: Mutex<BTreeMap<u32, mpsc::Receiver<ScopedBackendSnapshot>>>,
    /// Latest-wins focus dispatches observed per pid.
    focus_tx: mpsc::Sender<FocusCommand>,
    gates: Mutex<BTreeMap<u32, Arc<Gate>>>,
    partial_once: Mutex<BTreeSet<u32>>,
    /// Every bound effect hook's frontmost leg, in bind order. The worker
    /// rebinds every multiplex iteration, so a frontmost update must show up
    /// here without any topology drift. Pushed under `hooks`; `hooks_wake`
    /// notifies the same-guard waiter (no polling).
    hooks: Mutex<Vec<HookFrontmost>>,
    hooks_wake: Condvar,
}

struct Gate {
    released: Mutex<bool>,
    cond: std::sync::Condvar,
}

/// Bound hook frontmost leg: PID plus bundle (`None` = unknown session).
type HookFrontmost = Option<(u32, Option<String>)>;

struct FakeFactory {
    inner: Arc<FakeInner>,
}

impl AxBackendFactory for FakeFactory {
    fn create(&self, pid: u32) -> Result<Box<dyn AxBackend>, String> {
        Ok(Box::new(FakeBackend {
            pid,
            inner: Arc::clone(&self.inner),
            bound: None,
            poll_rx: self.inner.poll_inboxes.lock().expect("mutex").remove(&pid),
            host: self.inner.host.clone(),
            polled_epoch: 0,
            polled_revision: None,
        }))
    }
}

struct FakeBackend {
    pid: u32,
    inner: Arc<FakeInner>,
    bound: Option<u64>,
    poll_rx: Option<mpsc::Receiver<ScopedBackendSnapshot>>,
    host: Option<Arc<ScriptedHost>>,
    /// Last scripted-host read generation this owner consumed.
    polled_epoch: u64,
    /// Last bound revision this owner read under; a change forces exactly
    /// one reread (native observer semantics), never a timer.
    polled_revision: Option<u64>,
}

impl AxBackend for FakeBackend {
    fn apply_frame(&mut self, cmd: &tiler_macos::runtime::FrameCommand) -> AxCompletion {
        // Clone the gate out of the map in its own statement: the map
        // guard must drop BEFORE the condvar wait below, or every other
        // worker deadlocks on the map lock while this one sleeps.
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
            .partial_once
            .lock()
            .expect("mutex")
            .remove(&self.pid)
        {
            return AxCompletion::PartialApplied {
                elapsed_ms: 4,
                size_first_applied: true,
                position_applied: true,
                size_applied: false,
                readback_xywh: Some((cmd.x, cmd.y, cmd.w, cmd.h)),
                readback_unreadable: false,
            };
        }
        let _ = self.inner.applied_tx.send((
            cmd.pid,
            cmd.cmd_id,
            cmd.window.clone(),
            (cmd.x, cmd.y, cmd.w, cmd.h),
            cmd.topology_revision,
        ));
        // The accepted call reports exactly the frame it left behind: the
        // core needs the bounded readback to tell a successful-but-clamped
        // write from a setter that never landed.
        let completion = AxCompletion::Applied {
            elapsed_ms: 0,
            readback_xywh: Some((cmd.x, cmd.y, cmd.w, cmd.h)),
        };
        if let (
            Some(host),
            AxCompletion::Applied {
                readback_xywh: Some(rect),
                ..
            },
        ) = (self.host.as_ref(), &completion)
        {
            // The owner's paired post-write read must report the host's
            // actual retained frame, not the requested plan.
            host.record_applied(self.pid, cmd.wid, *rect);
        }
        completion
    }

    fn snapshot(&mut self) -> Result<Vec<ObservedWindow>, String> {
        Err(format!(
            "legacy snapshot refused for pid {} (native tests use scoped reads)",
            self.pid
        ))
    }

    fn bind_effect_hook(&mut self, hook: &tiler_macos::runtime_backend::EffectHook) {
        self.bound = hook.cell.load().map(|ctx| ctx.revision);
        let mut hooks = self.inner.hooks.lock().expect("mutex");
        hooks.push(hook.frontmost.clone());
        drop(hooks);
        self.inner.hooks_wake.notify_one();
    }

    fn selected_focus_evidence(&mut self) -> Option<(u32, Option<u32>)> {
        // Truthful owner-thread read: the scripted snapshot's own attested
        // selected-oracle pair; absent means unreadable (never a guess).
        if let Some(host) = &self.host {
            return host.snapshot(self.pid).sys_focus;
        }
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
            .ok_or_else(|| format!("pid {}: no native context bound", self.pid))?;
        if let Some(host) = &self.host {
            // The worker's post-write read: actual retained host geometry
            // plus the current revision, never the pre-write shape.
            let mut snapshot = host.snapshot(self.pid);
            snapshot.revision = revision;
            return Ok(snapshot);
        }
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
        if let Some(host) = &self.host {
            host.attach_worker_wake(self.pid, wake);
        }
    }

    fn poll_scoped(&mut self, stop: &AtomicBool) -> Option<Result<ScopedBackendSnapshot, String>> {
        if stop.load(Ordering::SeqCst) {
            return None;
        }
        if let Some(host) = &self.host {
            let revision = self.bound?;
            // A revision change requests one whole-owner reread on this
            // pump (native observer semantics), never a timer.
            if self.polled_revision != Some(revision) {
                self.polled_revision = Some(revision);
                let mut snapshot = host.snapshot(self.pid);
                snapshot.revision = revision;
                return Some(Ok(snapshot));
            }
            let mut snapshot = host.poll(self.pid, &mut self.polled_epoch)?;
            snapshot.revision = revision;
            return Some(Ok(snapshot));
        }
        let rx = self.poll_rx.as_ref()?;
        match rx.try_recv() {
            Ok(mut snapshot) => {
                if let Some(revision) = self.bound {
                    snapshot.revision = revision;
                }
                Some(Ok(snapshot))
            }
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.poll_rx = None;
                None
            }
        }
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
                    if stop.load(Ordering::SeqCst) {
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
    host: Option<Arc<ScriptedHost>>,
    applied_rx: mpsc::Receiver<AppliedRecord>,
    focus_rx: mpsc::Receiver<FocusCommand>,
    input_tx: mpsc::Sender<RawKeyEvent>,
}

fn scoped_config() -> RuntimeConfig {
    RuntimeConfig {
        topology_mode: TopologyMode::Native,
        ..RuntimeConfig::default()
    }
}

fn start(config: RuntimeConfig) -> Fixture {
    start_with(config, None)
}

/// Hosted native fixture: the scripted host inventory is the single owner
/// read lane, so every observation is a real retained-frame readback.
fn start_hosted(config: RuntimeConfig) -> Fixture {
    start_with(config, Some(Arc::new(ScriptedHost::new())))
}

fn start_with(config: RuntimeConfig, host: Option<Arc<ScriptedHost>>) -> Fixture {
    let (applied_tx, applied_rx) = mpsc::channel();
    let (focus_tx, focus_rx) = mpsc::channel();
    let (input_tx, input_rx) = mpsc::channel();
    let inner = Arc::new(FakeInner {
        applied_tx,
        scoped: Mutex::new(BTreeMap::new()),
        host: host.clone(),
        poll_inboxes: Mutex::new(BTreeMap::new()),
        focus_tx,
        gates: Mutex::new(BTreeMap::new()),
        partial_once: Mutex::new(BTreeSet::new()),
        hooks: Mutex::new(Vec::new()),
        hooks_wake: Condvar::new(),
    });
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
        host,
        applied_rx,
        focus_rx,
        input_tx,
    }
}

fn host(fixture: &Fixture) -> &ScriptedHost {
    fixture.host.as_deref().expect("hosted fixture")
}

fn win(wid: u32) -> ObservedWindow {
    win_at(wid, 0, 0, 100, 100)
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

/// Scripted worker-published snapshot: windows plus exact Space membership
/// (the engine homes by this — never by geometry). Revision stamps at
/// publish time from the bound context.
fn scripted(
    windows: Vec<ObservedWindow>,
    spaces: Vec<Vec<u64>>,
    focused: Option<u32>,
) -> ScopedBackendSnapshot {
    assert_eq!(windows.len(), spaces.len());
    let meta: Vec<ScopedWindowMeta> = windows
        .iter()
        .zip(spaces.iter())
        .map(|(w, s)| {
            let mut row = meta(w.wid, s);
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
    // app-local focused window, never a guessed one. `None` stays unreadable.
    snapshot.sys_focus = snapshot.focused_wid.map(|wid| (pid, Some(wid)));
    fixture
        .inner
        .scoped
        .lock()
        .expect("mutex")
        .insert(pid, snapshot);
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

fn two_display_snapshot() -> topology::TopologySnapshot {
    topology::build_snapshot(
        &[
            ns(1, "uuid-1", 0.0, 0.0, 1440.0, 900.0),
            ns(2, "uuid-2", 1440.0, 0.0, 1440.0, 900.0),
        ],
        &[
            row(Some("uuid-1"), &[11], Some(11)),
            row(Some("uuid-2"), &[21], Some(21)),
        ],
        Some(true),
    )
}

/// Work areas in integer units, mirroring the runtime derivation
/// (visible frames convert 1:1 here: primary at the origin).
fn work_areas() -> [(i32, i32, i32, i32); 2] {
    [(0, 0, 1440, 900), (1440, 0, 1440, 900)]
}

fn within(rect: (i32, i32, i32, i32), area: (i32, i32, i32, i32)) -> bool {
    let (x, y, w, h) = rect;
    let (ax, ay, aw, ah) = area;
    w > 0 && h > 0 && x >= ax && y >= ay && x + w <= ax + aw && y + h <= ay + ah
}

fn scoped_obs(
    pid: u32,
    generation: u64,
    seq: u64,
    members: Vec<(ObservedWindow, Vec<u64>)>,
    focused_wid: Option<u32>,
    revision: u64,
) -> ScopedObservation {
    let windows: Vec<ObservedWindow> = members.iter().map(|(w, _)| *w).collect();
    // Agreeing global evidence: frontmost + AX + CG all name the reporter.
    let (frontmost_pid, ax_focus) = match focused_wid {
        Some(wid) => (Some(pid), Some((pid, Some(wid)))),
        None => (None, None),
    };
    // Fake attests a fresh complete CG read for its own windows.
    let mut cg_owner_wids: Vec<u32> = windows.iter().map(|w| w.wid).collect();
    cg_owner_wids.sort_unstable();
    cg_owner_wids.dedup();
    let meta: Vec<ScopedWindowMeta> = members
        .iter()
        .map(|(w, spaces)| {
            let mut row = meta(w.wid, spaces);
            row.fullscreen = w.fullscreen;
            row
        })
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

fn agreeing_evidence(pid: u32, wid: u32) -> FocusEvidence {
    FocusEvidence {
        frontmost_pid: Some(pid),
        frontmost_bundle: None,
        ax_focus: Some((pid, Some(wid))),
    }
}

fn wait_applied(fixture: &Fixture, window: &str) -> AppliedRecord {
    let deadline = std::time::Instant::now() + WAIT;
    loop {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        if remaining.is_zero() {
            panic!("no applied frame for {window}");
        }
        match fixture.applied_rx.recv_timeout(remaining) {
            Ok(record) if record.2 == window => return record,
            Ok(_) => continue,
            Err(_) => panic!("no applied frame for {window}"),
        }
    }
}

/// Bounded condition wait over the read-only creation surface (the field
/// commits with the applied reply that publishes it, and the reply wakes
/// test waiters). Returns exactly `expected` rows.
fn wait_creation_requests(fixture: &Fixture, expected: usize) -> Vec<NativeCreationRequest> {
    let matched = fixture.handle.wait_diagnostics_for_test(WAIT, |_| {
        fixture.handle.native_creation_requests().len() == expected
    });
    assert!(
        matched.is_some(),
        "creation requests never reached {expected}: {:?}",
        fixture.handle.native_creation_requests()
    );
    fixture.handle.native_creation_requests()
}

/// Wait for applied frames for two windows regardless of arrival order
/// (deadline-bounded). Sequential `wait_applied` calls race when two
/// workers apply concurrently: the first wait discards the second
/// window's only record and the second wait starves. Returns both
/// records in the requested order.
fn wait_applied_pair(
    fixture: &Fixture,
    first: &str,
    second: &str,
) -> (AppliedRecord, AppliedRecord) {
    let deadline = std::time::Instant::now() + WAIT;
    let mut seen: [Option<AppliedRecord>; 2] = [None, None];
    while seen[0].is_none() || seen[1].is_none() {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        if remaining.is_zero() {
            panic!("no applied frames for {first} and {second}");
        }
        match fixture.applied_rx.recv_timeout(remaining) {
            Ok(record) if record.2 == first && seen[0].is_none() => seen[0] = Some(record),
            Ok(record) if record.2 == second && seen[1].is_none() => seen[1] = Some(record),
            Ok(_) => continue,
            Err(_) => panic!("no applied frames for {first} and {second}"),
        }
    }
    (
        seen[0].clone().expect("seen"),
        seen[1].clone().expect("seen"),
    )
}

/// Observed window at one retained native frame.
fn retained(
    rects: &BTreeMap<String, (i32, i32, i32, i32)>,
    window: &str,
    wid: u32,
) -> ObservedWindow {
    let (x, y, w, h) = rects[window];
    win_at(wid, x, y, w, h)
}

/// Wait for the next applied frame for `window` whose rect equals
/// `expected`: superseded records from pre-drain dispatches (same window,
/// older geometry landing after the test's channel drain — flush fences
/// engine jobs, not worker applies, so a slow worker's apply can arrive
/// late under load) are skipped instead of poisoning exact-frame oracles.
/// Bounded by WAIT like [`wait_applied`]; a genuine never-convergence
/// times out loudly with the skip count instead of asserting on stale
/// geometry.
fn wait_applied_to(
    fixture: &Fixture,
    window: &str,
    expected: (i32, i32, i32, i32),
    what: &str,
) -> AppliedRecord {
    let deadline = std::time::Instant::now() + WAIT;
    let mut skipped = 0u32;
    loop {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        if remaining.is_zero() {
            panic!(
                "no applied frame for {window} converging to {expected:?} ({what}; skipped {skipped} stale)"
            );
        }
        match fixture.applied_rx.recv_timeout(remaining) {
            Ok(record) if record.2 == window && record.3 == expected => return record,
            Ok(record) if record.2 == window => skipped += 1,
            Ok(_) => continue,
            Err(_) => panic!(
                "no applied frame for {window} converging to {expected:?} ({what}; skipped {skipped} stale)"
            ),
        }
    }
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

/// Settlement fence over every fixture app (A/B/C): one engine barrier
/// plus one per-app worker drain-mark round each, then repeat full rounds
/// ONLY while the causal watermark above moved (a later app's engine tail
/// must never silently leave an earlier app's work outstanding). Every
/// fence and every flush MUST succeed: a `false` fence, a failed flush,
/// or a deadline expiry is a genuine failure, never an ignored timeout.
/// Repeats park on worker drain-mark events and engine barriers; the loop
/// body never sleeps and never polls.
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
/// `since`. A publish is emitted after the inbox enqueue, so the following
/// flush is a causal proof that this exact owner read was queued.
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

/// Park until the engine admits a fresh observation for `pid` after `since`.
/// The applied line is emitted only after every admission gate passed, so a
/// scripted read can never advance on mailbox completion alone.
fn wait_owner_admitted(handle: &RuntimeHandle, pid: u32, since: u64, what: &str) {
    handle
        .wait_log_for_test(WAIT, |log| {
            log.iter().any(|entry| {
                entry.seq > since
                    && entry.pid == pid
                    && entry.kind == "observation"
                    && entry.outcome == "applied"
            })
        })
        .unwrap_or_else(|| {
            panic!(
                "{what}: engine never admitted owner {pid}'s fresh observation; log {:?}",
                handle.log_snapshot()
            )
        });
}

/// Apply one scripted host change and prove both causal steps before the
/// script advances: the owning worker published the new read, then the
/// engine admitted it. The trailing settlement drains the frames and paired
/// post-write readbacks the admission caused.
fn scripted_change(fixture: &Fixture, pid: u32, what: &str, change: impl FnOnce(&ScriptedHost)) {
    settle_known(&fixture.handle, std::time::Instant::now() + WAIT);
    let mark = log_mark(&fixture.handle);
    change(host(fixture));
    wait_owner_published(&fixture.handle, pid, mark, what);
    assert!(fixture.handle.flush(FLUSH), "{what}: flush never completed");
    wait_owner_admitted(&fixture.handle, pid, mark, what);
    settle_known(&fixture.handle, std::time::Instant::now() + WAIT);
}

/// A topology change makes every launched owner reread once under the new
/// revision. Returns once all those reads were engine-admitted and every
/// resulting frame/readback tail settled.
fn topology_change_hosted(
    fixture: &Fixture,
    what: &str,
    change: impl FnOnce(&RuntimeHandle) -> u64,
) -> u64 {
    settle_known(&fixture.handle, std::time::Instant::now() + WAIT);
    let mark = log_mark(&fixture.handle);
    let revision = change(&fixture.handle);
    settle_known(&fixture.handle, std::time::Instant::now() + WAIT);
    for pid in [APP_A, APP_B, APP_C] {
        if fixture.handle.app_generation(pid).is_some() {
            wait_owner_admitted(&fixture.handle, pid, mark, what);
        }
    }
    revision
}

/// Publish the focus change through both production legs: the owner's own
/// read reports the app-local selected window (host state), and the main
/// thread supplies the frontmost/AX evidence. The owner's revision-stable
/// refresh is the causal arrival; settle proves the engine consumed it.
fn observe_focused_hosted(fixture: &Fixture, pid: u32, wid: u32, what: &str) {
    settle_known(&fixture.handle, std::time::Instant::now() + WAIT);
    let mark = log_mark(&fixture.handle);
    host(fixture).set_focus(pid, Some(wid));
    fixture.handle.update_focus_evidence(FocusEvidence {
        frontmost_pid: Some(pid),
        frontmost_bundle: None,
        ax_focus: Some((pid, Some(wid))),
    });
    wait_owner_published(&fixture.handle, pid, mark, what);
    assert!(fixture.handle.flush(FLUSH), "{what}: flush never completed");
    wait_owner_admitted(&fixture.handle, pid, mark, what);
    settle_known(&fixture.handle, std::time::Instant::now() + WAIT);
}

fn wait_diagnostics(
    handle: &RuntimeHandle,
    wanted: impl Fn(&tiler_macos::runtime::RuntimeDiagnostics) -> bool,
    what: &str,
) -> tiler_macos::runtime::RuntimeDiagnostics {
    // Parks on the shared condition until the awaited mutation notifies
    // (reply/completion counts, publications, input forwards) — never a
    // poll. The bound is a genuine failure bound.
    handle
        .wait_diagnostics_for_test(WAIT, wanted)
        .unwrap_or_else(|| {
            panic!(
                "diagnostics never showed {what}: {:?}",
                handle.diagnostics()
            )
        })
}

fn wait_focus(fixture: &Fixture) -> FocusCommand {
    fixture
        .focus_rx
        .recv_timeout(WAIT)
        .expect("no owner focus dispatch arrived")
}

fn shutdown_clean(fixture: &Fixture) {
    let report = fixture.handle.shutdown(Duration::from_secs(5));
    assert_eq!(report.outcome, ShutdownOutcome::Clean, "{report:?}");
}

#[test]
fn send_effect_owner_topology_never_touches_main_thread_displays() {
    // Display legs arrive as startup/notification publications; the owner
    // joins them with fresh SLS rows on its own thread.
    use tiler_macos::workspace_send_native::{OsSendReaders, SendNativeReaders};
    let fixture = start(scoped_config());
    let probe = fixture.handle.clone();
    let err = std::thread::spawn(move || {
        let mut readers = OsSendReaders::live(probe);
        readers.fresh_topology().unwrap_err()
    })
    .join()
    .expect("owner joins");
    assert!(
        err.contains("unpublished"),
        "unpublished display inputs refuse by name: {err}"
    );
    assert!(
        !err.contains("requires the main thread"),
        "effect owner never invokes the main-thread-only display read: {err}"
    );
    // Steady-state topology publishes never move the notification slot.
    fixture
        .handle
        .update_topology_with(two_space_snapshot(), &user_space);
    assert!(
        fixture.handle.published_display_inputs().is_none(),
        "poll-path topology publish leaves display inputs unpublished"
    );
    // Startup/notification publication is latest-wins.
    fixture.handle.publish_display_inputs(&two_space_snapshot());
    let first = fixture
        .handle
        .published_display_inputs()
        .expect("display inputs published");
    assert_eq!(first.displays.len(), 1);
    assert_eq!(first.separate, Some(true));
    fixture
        .handle
        .publish_display_inputs(&two_display_snapshot());
    let second = fixture
        .handle
        .published_display_inputs()
        .expect("display inputs republished");
    assert_eq!(second.displays.len(), 2);
    // A later poll-path publish with different legs leaves the slot alone.
    fixture
        .handle
        .update_topology_with(two_space_snapshot(), &user_space);
    assert_eq!(
        fixture
            .handle
            .published_display_inputs()
            .expect("slot intact")
            .displays
            .len(),
        2,
        "poll-path publish never overwrites notification slot"
    );
    // Published inputs: the display leg passes on the spawned thread. Any
    // refusal names only the fresh SLS legs, never the display snapshot.
    let probe = fixture.handle.clone();
    let outcome = std::thread::spawn(move || {
        let mut readers = OsSendReaders::live(probe);
        readers.fresh_topology().map(|topo| topo.revision)
    })
    .join()
    .expect("owner joins");
    match outcome {
        Ok(_) => {}
        Err(err) => {
            assert!(
                !err.contains("display snapshot"),
                "display leg passes off-main; only fresh SLS legs may refuse: {err}"
            );
            assert!(
                err.contains("space rows"),
                "an off-main refusal names the fresh SLS legs: {err}"
            );
        }
    }
    // Invalidation clears back to refusal: stale inputs never authorize.
    fixture.handle.invalidate_topology();
    assert!(
        fixture.handle.published_display_inputs().is_none(),
        "invalidation clears published display inputs"
    );
    shutdown_clean(&fixture);
}

#[test]
fn send_display_slot_recovers_after_invalidation_without_notification() {
    // Transient unreadable snapshot clears the slot; the next good snapshot
    // restores it with no screen notification, or numbered sends would
    // refuse forever in a static session. The test drives the producer's
    // own condition (absent slot republishes, populated quiet poll does
    // not) rather than the setter alone.
    let fixture = start(scoped_config());
    fixture
        .handle
        .publish_display_inputs(&two_display_snapshot());
    assert!(
        fixture.handle.has_display_inputs(),
        "startup publish fills the slot"
    );
    fixture.handle.invalidate_topology();
    assert!(
        !fixture.handle.has_display_inputs(),
        "unreadable snapshot clears the slot"
    );
    // Next good snapshot, no notification: the absent slot republishes.
    if !fixture.handle.has_display_inputs() {
        fixture
            .handle
            .publish_display_inputs(&two_display_snapshot());
    }
    assert_eq!(
        fixture
            .handle
            .published_display_inputs()
            .expect("slot recovered")
            .displays
            .len(),
        2,
        "cleared slot recovers from the next good snapshot"
    );
    // Quiet poll with a populated slot leaves it untouched.
    fixture
        .handle
        .update_topology_with(two_space_snapshot(), &user_space);
    assert!(
        fixture.handle.has_display_inputs(),
        "quiet poll keeps the recovered slot"
    );
    assert_eq!(
        fixture
            .handle
            .published_display_inputs()
            .expect("slot intact")
            .displays
            .len(),
        2,
        "quiet poll never moves a populated slot"
    );
    shutdown_clean(&fixture);
}

// -- Tests -------------------------------------------------------------------

#[test]
fn native_plans_land_inside_actual_work_areas_divided_per_domain() {
    // Two displays, one window each, homed by exact Space membership (not
    // geometry: both observed rects start at the same integers).
    let fixture = start(scoped_config());
    let revision = fixture
        .handle
        .update_topology_with(two_display_snapshot(), &user_space);
    install(
        &fixture,
        APP_A,
        scripted(vec![win(1)], vec![vec![11]], None),
    );
    fixture.handle.launch_app(APP_A).expect("launch A");
    // Causal startup fence (no sleep): the two workers publish
    // concurrently, and the engine's emission-coherence gate refuses the
    // first dispatch as stale when the second observation is already
    // queued (`spend_if_coherent`/`will_incorporate`). Fencing A's dispatch
    // before B publishes pins startup-then-startup order so each
    // observation dispatches independently (the `>= 2` oracle below).
    // Parks on the shared condition; the WAIT bound only fails wedges.
    wait_diagnostics(
        &fixture.handle,
        |d| d.observations_published >= 1,
        "first startup observation published",
    );
    assert!(fixture.handle.flush(FLUSH));
    wait_diagnostics(
        &fixture.handle,
        |d| {
            d.core_replies
                .get("reconcile-accepted")
                .copied()
                .unwrap_or(0)
                >= 1
        },
        "first observation dispatches",
    );
    install(
        &fixture,
        APP_B,
        scripted(vec![win(2)], vec![vec![21]], None),
    );
    fixture.handle.launch_app(APP_B).expect("launch B");
    assert!(fixture.handle.flush(FLUSH));

    // Both domains plan into their own actual work areas: the frames the
    // workers actuate prove per-domain core sessions (a skeleton session
    // would tile both windows into one 1920x1080 domain instead).
    let (a, b) = wait_applied_pair(&fixture, "1001_1", "1002_2");
    let areas = work_areas();
    assert_eq!((a.0, a.4), (APP_A, revision));
    assert_eq!((b.0, b.4), (APP_B, revision));
    assert!(
        within(a.3, areas[0]),
        "display-1 window must stay in its work area: {:?} vs {:?}",
        a.3,
        areas[0]
    );
    assert!(
        within(b.3, areas[1]),
        "display-2 window must stay in its work area: {:?} vs {:?}",
        b.3,
        areas[1]
    );
    // The engine's own plan agrees (not just the actuation): exactly the
    // two homed windows, each inside its domain's work area — no skeleton.
    let desired = fixture.handle.last_desired_geometry();
    assert_eq!(desired.len(), 2);
    for frame in &desired {
        let rect = (frame.x, frame.y, frame.w, frame.h);
        let home = if frame.window == "1001_1" {
            areas[0]
        } else if frame.window == "1002_2" {
            areas[1]
        } else {
            panic!("unhomed window in native plan: {}", frame.window);
        };
        assert!(within(rect, home), "planned {:?} escapes {:?}", rect, home);
    }
    // Divided, never overlapping across domains.
    assert!(
        a.3.0 + a.3.2 <= b.3.0 || b.3.0 + b.3.2 <= a.3.0,
        "domains must not overlap: {:?} vs {:?}",
        a.3,
        b.3
    );
    // Both observations dispatch (one complete world reply each — no
    // domain fragments).
    let diagnostics = fixture.handle.diagnostics();
    assert!(
        diagnostics
            .core_replies
            .get("reconcile-accepted")
            .copied()
            .unwrap_or(0)
            >= 2,
        "each observation dispatches independently: {diagnostics:?}"
    );
    shutdown_clean(&fixture);
}

#[test]
fn engine_omits_without_membership_never_infers_geometry() {
    // A window whose observed rect sits inside display 1's work area but
    // whose membership names a Space no domain homes (and a sticky window
    // spanning both currents) must omit: Space is never inferred from
    // geometry, and omission is counted evidence, never destruction.
    let fixture = start(scoped_config());
    let revision = fixture
        .handle
        .update_topology_with(two_display_snapshot(), &user_space);
    let gen_a = fixture.handle.launch_app(APP_A).expect("launch");
    assert_eq!(
        fixture.handle.submit_scoped_observation(scoped_obs(
            APP_A,
            gen_a,
            1,
            vec![
                (win_at(1, 100, 100, 200, 200), vec![99]),
                (win_at(2, 100, 100, 200, 200), vec![11, 21]),
                (win_at(3, 100, 100, 200, 200), vec![11]),
            ],
            None,
            revision
        )),
        SubmitOutcome::Accepted
    );
    assert!(fixture.handle.flush(FLUSH));
    // Only the exactly-homed member actuates.
    let applied = wait_applied(&fixture, "1001_3");
    assert_eq!(applied.2, "1001_3");
    assert!(
        fixture.applied_rx.try_recv().is_err(),
        "unhomed windows must never actuate"
    );
    let diagnostics = wait_diagnostics(
        &fixture.handle,
        |d| {
            d.core_replies
                .get("reconcile-accepted")
                .copied()
                .unwrap_or(0)
                >= 1
        },
        "domain plan",
    );
    let _ = diagnostics;
    // The desired plan holds exactly the homed member.
    let desired = fixture.handle.last_desired_geometry();
    assert_eq!(
        desired
            .iter()
            .map(|f| f.window.as_str())
            .collect::<Vec<_>>(),
        vec!["1001_3"]
    );
    shutdown_clean(&fixture);
}

#[test]
fn managed_facts_query_serves_current_engine_truth() {
    // The dedicated effect owner's authority over the control lane (strict
    // FIFO with observations): current generation, homing source plus
    // actuation, retained fullscreen, minimized exclusion, and the retained
    // revision. Unknown windows, unhomed windows, and terminated lifetimes
    // publish nothing — native OS reads supplement these facts on the
    // owner, never replace them.
    let fixture = start(scoped_config());
    let revision = fixture
        .handle
        .update_topology_with(two_space_snapshot(), &user_space);
    let gen_a = fixture.handle.launch_app(APP_A).expect("launch");
    // Unknown before any observation: never guessed.
    assert!(
        fixture.handle.query_managed_facts("1001_1", WAIT).is_none(),
        "no facts before observation"
    );
    let mut hidden_full = win_at(2, 100, 100, 200, 200);
    hidden_full.fullscreen = true;
    assert_eq!(
        fixture.handle.submit_scoped_observation(scoped_obs(
            APP_A,
            gen_a,
            1,
            vec![
                (win_at(1, 100, 100, 200, 200), vec![11]),
                (hidden_full, vec![12]),
                (win_at(3, 100, 100, 200, 200), vec![99]),
            ],
            Some(1),
            revision
        )),
        SubmitOutcome::Accepted
    );
    assert!(fixture.handle.flush(FLUSH));
    // Current-domain member: full facts, actuated.
    let facts: EngineManagedFacts = fixture
        .handle
        .query_managed_facts("1001_1", WAIT)
        .expect("homed window publishes");
    assert_eq!(facts.generation, gen_a);
    assert_eq!(facts.source.workspace.0, "space-11");
    assert!(facts.source_current, "Space 11 is current");
    assert!(!facts.fullscreen);
    assert!(!facts.minimized);
    assert_eq!(facts.revision, revision);
    // Hidden-domain member publishes but withholds actuation; retained
    // fullscreen rides truthfully.
    let hidden = fixture
        .handle
        .query_managed_facts("1001_2", WAIT)
        .expect("hidden member publishes");
    assert!(!hidden.source_current, "Space 12 is hidden");
    assert!(hidden.fullscreen);
    // Unhomed window: nothing.
    assert!(
        fixture.handle.query_managed_facts("1001_3", WAIT).is_none(),
        "unhomed window publishes nothing"
    );
    // Terminate retires the lifetime: nothing publishes afterward.
    let _ = fixture.handle.terminate_app(APP_A);
    assert!(fixture.handle.flush(FLUSH));
    assert!(
        fixture.handle.query_managed_facts("1001_1", WAIT).is_none(),
        "terminated lifetime publishes nothing"
    );
    shutdown_clean(&fixture);
}

#[test]
fn partial_readback_converges_without_retry_storm() {
    // Worker-driven: the startup snapshot plans two windows; the first
    // apply goes partial; the post-apply readback (updated scripted truth)
    // converges instead of reasserting endlessly.
    let fixture = start(scoped_config());
    fixture
        .handle
        .update_topology_with(two_display_snapshot(), &user_space);
    install(
        &fixture,
        APP_A,
        scripted(vec![win(1), win(2)], vec![vec![11], vec![11]], None),
    );
    fixture
        .inner
        .partial_once
        .lock()
        .expect("mutex")
        .insert(APP_A);
    fixture.handle.launch_app(APP_A).expect("launch");
    assert!(fixture.handle.flush(FLUSH));
    // The partial completion is honest dispatch truth: counted under its own
    // token, never a pretend applied.
    let diagnostics = wait_diagnostics(
        &fixture.handle,
        |d| d.completions.get("partial-applied").copied().unwrap_or(0) >= 1,
        "partial completion",
    );
    assert_eq!(diagnostics.completions.get("partial-applied"), Some(&1));
    // Quiesce: no storm follows (the count stays exactly 1 while the
    // readback converges the plan instead of refighting it). The
    // settlement fence proves the worker drained every pass through the
    // causal marks, so a repeat would already be counted — no fixed
    // window.
    settle_known(&fixture.handle, std::time::Instant::now() + WAIT);
    assert_eq!(
        fixture
            .handle
            .diagnostics()
            .completions
            .get("partial-applied"),
        Some(&1),
        "partial must not repeat: {:?}",
        fixture.handle.diagnostics()
    );
    shutdown_clean(&fixture);
}

#[test]
fn live_topology_path_degrades_closed() {
    // The live `update_topology` entry resolves Space types through the
    // real read-only SLS path: with fixture Space IDs it degrades to
    // skipped displays (never a guessed domain, never a panic) on every
    // platform, while the revision fence still arms.
    let fixture = start(scoped_config());
    let snapshot = two_display_snapshot();
    let revision = fixture.handle.update_topology(snapshot);
    assert_eq!(fixture.handle.topology_revision(), Some(revision));
    shutdown_clean(&fixture);
}

#[test]
fn observer_reread_publishes_fresh_truth_without_storm() {
    // Worker-driven streaming: the startup read plans, then an observer
    // notification delivers a reread with moved geometry. Every read is the
    // host's actual retained frame, so the publication a completed attempt
    // owes is one bounded feedback read — never a republish loop. An equal
    // poll without an outstanding attempt must deduplicate instead.
    let fixture = start_hosted(scoped_config());
    fixture
        .handle
        .update_topology_with(two_display_snapshot(), &user_space);
    host(&fixture).add_window(APP_A, win_at(1, 0, 0, 100, 100), &[11]);
    fixture.handle.launch_app(APP_A).expect("launch");
    settle_known(&fixture.handle, std::time::Instant::now() + WAIT);
    let startup = wait_applied(&fixture, "1001_1");
    let baseline = fixture.handle.diagnostics().observations_published;
    assert!(baseline >= 1, "startup read must publish");
    assert!(within(startup.3, work_areas()[0]));
    assert_eq!(
        host(&fixture).actual_geometry()["1001_1"],
        startup.3,
        "startup attempt must leave actual tiled geometry"
    );

    // Ordinary equal poll: the owner rereads an unchanged world and must
    // deduplicate it (no busy republish).
    host(&fixture).bump(APP_A);
    settle_known(&fixture.handle, std::time::Instant::now() + WAIT);
    assert_eq!(
        fixture.handle.diagnostics().observations_published,
        baseline,
        "an equal poll without frame feedback must not republish"
    );

    // Live change: the window moves. The host truth moves first, and its
    // owner's next read publishes it; any write this causes is paired with
    // a fresh retained-frame readback.
    scripted_change(&fixture, APP_A, "observer move", |host| {
        host.set_window_rect(APP_A, 1, (300, 300, 100, 100));
    });
    let moved_publications = fixture.handle.diagnostics().observations_published;
    let fresh = moved_publications - baseline;
    assert_eq!(
        fresh,
        2,
        "one fresh reread plus exactly one equal feedback readback (the feedback-owed \
         publish that distinguishes a completed attempt from an ordinary poll), got {fresh}: {:?}",
        fixture.handle.diagnostics()
    );
    // Settles: the publication count holds (fresh truth consumed once),
    // and the plan still covers exactly the homed member. The settlement
    // fence proves every worker pass drained, so a storm would already be
    // counted — no fixed window.
    settle_known(&fixture.handle, std::time::Instant::now() + WAIT);
    assert_eq!(
        fixture.handle.diagnostics().observations_published,
        moved_publications,
        "reread must not storm: {:?}",
        fixture.handle.diagnostics()
    );
    assert_eq!(
        fixture
            .handle
            .last_desired_geometry()
            .iter()
            .map(|f| f.window.as_str())
            .collect::<Vec<_>>(),
        vec!["1001_1"]
    );
    assert!(
        within(host(&fixture).actual_geometry()["1001_1"], work_areas()[0]),
        "settled readback must report the actual tiled frame"
    );
    shutdown_clean(&fixture);
}

#[test]
fn hung_app_isolates_while_other_app_progresses() {
    let fixture = start(scoped_config());
    fixture
        .handle
        .update_topology_with(two_display_snapshot(), &user_space);
    let gate = Arc::new(Gate {
        released: Mutex::new(false),
        cond: std::sync::Condvar::new(),
    });
    fixture
        .inner
        .gates
        .lock()
        .expect("mutex")
        .insert(APP_A, Arc::clone(&gate));
    install(
        &fixture,
        APP_A,
        scripted(vec![win(1)], vec![vec![11]], None),
    );
    install(
        &fixture,
        APP_B,
        scripted(vec![win(2)], vec![vec![21]], None),
    );
    fixture.handle.launch_app(APP_A).expect("launch A");
    fixture.handle.launch_app(APP_B).expect("launch B");
    assert!(fixture.handle.flush(FLUSH));
    // B progresses while A is hung inside AX.
    let b = wait_applied(&fixture, "1002_2");
    assert_eq!(b.0, APP_B);
    *gate.released.lock().expect("mutex") = true;
    gate.cond.notify_all();
    let a = wait_applied(&fixture, "1001_1");
    assert_eq!(a.0, APP_A);
    shutdown_clean(&fixture);
}

#[test]
fn display_change_mid_plan_supersedes_frames_and_queued_focus() {
    let fixture = start(scoped_config());
    let first = two_display_snapshot();
    let revision = fixture.handle.update_topology_with(first, &user_space);
    let gen_a = fixture.handle.launch_app(APP_A).expect("launch");
    // Three windows so a focus step resolves; focus queues one outbox
    // record and one owner-slot command.
    assert_eq!(
        fixture.handle.submit_scoped_observation(scoped_obs(
            APP_A,
            gen_a,
            1,
            vec![(win(1), vec![11]), (win(2), vec![11]), (win(3), vec![11]),],
            Some(1),
            revision
        )),
        SubmitOutcome::Accepted
    );
    assert!(fixture.handle.flush(FLUSH));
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
    wait_diagnostics(
        &fixture.handle,
        |d| d.input_forwarded >= 1,
        "focus chord forwarded",
    );
    assert!(fixture.handle.flush(FLUSH));
    // Display change before any drain: the queued outbox record is stale,
    // and the owner-slot command supersedes without dispatching.
    let mut moved = two_display_snapshot();
    moved.displays[0].scale = 3.0;
    let revision2 =
        topology::fingerprint_snapshot(&moved.displays, &moved.rows, moved.separate_spaces);
    moved.revision = revision2;
    fixture.handle.update_topology_with(moved, &user_space);
    let drained = fixture.handle.drain_focus_requests();
    assert!(
        drained.is_empty(),
        "superseded focus must drain stale, got {drained:?}"
    );
    // Stale-revision observations fence too: the old revision no longer
    // admits.
    assert_eq!(
        fixture.handle.submit_scoped_observation(scoped_obs(
            APP_A,
            gen_a,
            2,
            vec![(win(1), vec![11])],
            Some(1),
            revision
        )),
        SubmitOutcome::StaleGeneration
    );
    shutdown_clean(&fixture);
}

#[test]
fn space_switch_preserves_hidden_layout_without_retirement() {
    // Display 1 knows Spaces 11+12 (11 current); display 2 stays on 21.
    // Two windows tile on 11 with a moved (nontrivial) layout; switching
    // current to 12 tiles the newly-visible window there while 11 keeps
    // its exact session (no retirement, no frames or focus into the
    // hidden Space); switching back restores the exact moved frames.
    let fixture = start_hosted(scoped_config());
    let mut first = two_display_snapshot();
    first.rows[0].spaces = vec![11, 12];
    first.rows[0].current = Some(11);
    first.revision =
        topology::fingerprint_snapshot(&first.displays, &first.rows, first.separate_spaces);
    fixture.handle.update_topology_with(first, &user_space);
    // A tiles three windows on 11 (a real tree, not a single split); B
    // holds display 2's witness on 21. The host inventory is the only
    // observation lane, so every startup/readback is a real retained frame.
    host(&fixture).add_window(APP_A, win(1), &[11]);
    host(&fixture).add_window(APP_A, win(2), &[11]);
    host(&fixture).add_window(APP_A, win(4), &[11]);
    host(&fixture).add_window(APP_B, win(9), &[21]);
    fixture.handle.launch_app(APP_A).expect("launch");
    fixture.handle.launch_app(APP_B).expect("launch B");
    settle_known(&fixture.handle, std::time::Instant::now() + WAIT);
    let applied: BTreeSet<_> = fixture
        .applied_rx
        .try_iter()
        .map(|record| record.2)
        .collect();
    let birth = host(&fixture).actual_geometry();
    for window in ["1001_1", "1001_2", "1001_4"] {
        assert!(
            applied.contains(window),
            "startup must apply a frame to {window}: {applied:?}"
        );
    }
    // Nontrivial layout: focus the leftmost window and move it right.
    // Leftmost-picked (never assumed order) so the move always has a
    // right neighbor; with three windows grouping/swapping always
    // reflows frames (a two-window group would be a geometry no-op).
    let leftmost = fixture
        .handle
        .last_desired_geometry()
        .iter()
        .filter(|f| f.window.starts_with("1001_"))
        .min_by_key(|f| f.x)
        .map(|f| f.window.clone())
        .expect("three tiled windows");
    let focus_wid: u32 = leftmost
        .split('_')
        .nth(1)
        .and_then(|s| s.parse().ok())
        .expect("numeric wid");
    let before: Vec<(String, (i32, i32, i32, i32))> = fixture
        .handle
        .last_desired_geometry()
        .iter()
        .filter(|f| f.window.starts_with("1001_"))
        .map(|f| (f.window.clone(), (f.x, f.y, f.w, f.h)))
        .collect();
    // Focus enters through the owner's own read plus the main thread's
    // frontmost leg, exactly like the live owner-slot handoff.
    observe_focused_hosted(&fixture, APP_A, focus_wid, "focus leftmost");
    while fixture.applied_rx.try_recv().is_ok() {}
    // Fence the input thread's handoff first: its engine job can queue
    // behind the flush barrier otherwise, and the flush below would prove
    // nothing about the move.
    let baseline = fixture.handle.diagnostics().input_forwarded;
    let flags = cg_flag_bits(ProbeModifier::Ctrl).0;
    fixture
        .input_tx
        .send(RawKeyEvent {
            kind: TapKeyKind::KeyDown,
            flags,
            key_code: 0x05,
            tap_us: 0,
        })
        .expect("send move chord");
    wait_diagnostics(
        &fixture.handle,
        |d| d.input_forwarded > baseline,
        "move chord forwarded",
    );
    assert!(fixture.handle.flush(FLUSH));
    // Expected frames read from engine state (deterministic post-barrier
    // truth); the channel waits below converge to exactly these, skipping
    // superseded pre-drain records from slow workers instead of poisoning
    // the oracle with stale geometry.
    let planned_by_window = |window: &str| {
        fixture
            .handle
            .last_desired_geometry()
            .iter()
            .find(|f| f.window == window)
            .map(|f| (f.x, f.y, f.w, f.h))
            .expect("planned window")
    };
    let mut moved_plan: Vec<(String, (i32, i32, i32, i32))> = fixture
        .handle
        .last_desired_geometry()
        .iter()
        .map(|f| (f.window.clone(), (f.x, f.y, f.w, f.h)))
        .collect();
    moved_plan.sort();
    let m1 = wait_applied_to(
        &fixture,
        "1001_1",
        planned_by_window("1001_1"),
        "moved layout",
    );
    let m2 = wait_applied_to(
        &fixture,
        "1001_2",
        planned_by_window("1001_2"),
        "moved layout",
    );
    let m4 = wait_applied_to(
        &fixture,
        "1001_4",
        planned_by_window("1001_4"),
        "moved layout",
    );
    let mut moved_rects: Vec<(String, (i32, i32, i32, i32))> =
        [m1, m2, m4].iter().map(|r| (r.2.clone(), r.3)).collect();
    moved_rects.sort();
    let mut before_sorted = before.clone();
    before_sorted.sort();
    assert_ne!(moved_rects, before_sorted, "move must rearrange the layout");
    // Exact moved frames per window for the return-trip oracle below.
    let moved_by_window = |window: &str| {
        moved_rects
            .iter()
            .find(|(w, _)| w == window)
            .map(|(_, r)| *r)
            .expect("moved window")
    };
    while fixture.applied_rx.try_recv().is_ok() {}
    // Switch display 1 to 12 (11 stays known): A reports its triple
    // hidden plus a new window on 12; B is undisturbed.
    let mut moved = two_display_snapshot();
    moved.rows[0].spaces = vec![11, 12];
    moved.rows[0].current = Some(12);
    moved.revision =
        topology::fingerprint_snapshot(&moved.displays, &moved.rows, moved.separate_spaces);
    let revision2 = topology_change_hosted(&fixture, "switch to 12", |handle| {
        handle.update_topology_with(moved, &user_space)
    });
    // A new helper becomes visible on the now-current Space. The hidden
    // triple reports its retained moved frames and stays silent.
    scripted_change(&fixture, APP_A, "new window on 12", |host| {
        host.add_window(APP_A, win(3), &[12]);
    });
    // Only the current Space actuates: the newly-visible window tiles in
    // display 1's work area; the hidden triple takes no writes.
    let c = wait_applied(&fixture, "1001_3");
    let areas = work_areas();
    assert!(
        within(c.3, areas[0]),
        "switched-to Space tiles d1: {:?}",
        c.3
    );
    // Settlement fence proves every worker pass drained through the causal
    // marks (superseded pre-switch batches accounted, never actuated late),
    // so the single drain below is exact — no fixed window.
    settle_known(&fixture.handle, std::time::Instant::now() + WAIT);
    let mut hidden_writes = Vec::new();
    while let Ok(record) = fixture.applied_rx.try_recv() {
        // Generation-gated: only frames planned under the switched
        // revision count.
        if record.2.starts_with("1001_") && record.2 != "1001_3" && record.4 == revision2 {
            hidden_writes.push(record);
        }
    }
    assert!(
        hidden_writes.is_empty(),
        "hidden windows take no writes: {hidden_writes:?}"
    );
    assert!(
        fixture.focus_rx.try_recv().is_err(),
        "no focus dispatches around a switch"
    );
    // A mere switch retires nothing (the space-11 session survives).
    assert!(
        !fixture
            .handle
            .log_snapshot()
            .iter()
            .any(|e| e.kind == "domain" && e.outcome == "retired"),
        "switch must not retire the hidden domain"
    );
    // The desired plan covers exactly the current Spaces (hidden
    // reconciles silently, never desired).
    let mut desired: Vec<String> = fixture
        .handle
        .last_desired_geometry()
        .iter()
        .map(|f| f.window.clone())
        .collect();
    desired.sort();
    assert_eq!(desired, vec!["1001_3".to_owned(), "1002_9".to_owned()]);
    // The hidden triple's app-side frames drift while parked (the host
    // remains the app's only truth); switching back reports those stale
    // shapes, so the retained session must rewrite its exact moved layout.
    scripted_change(&fixture, APP_A, "hidden frames drift", |host| {
        host.set_windows(
            APP_A,
            vec![
                (retained(&birth, "1001_1", 1), vec![11]),
                (retained(&birth, "1001_2", 2), vec![11]),
                (retained(&birth, "1001_4", 4), vec![11]),
                (win_at(3, c.3.0, c.3.1, c.3.2, c.3.3), vec![12]),
            ],
        );
    });
    // Switch back to 11: the triple returns with its exact moved frames.
    let mut back = two_display_snapshot();
    back.rows[0].spaces = vec![11, 12];
    back.rows[0].current = Some(11);
    back.revision =
        topology::fingerprint_snapshot(&back.displays, &back.rows, back.separate_spaces);
    topology_change_hosted(&fixture, "switch back to 11", |handle| {
        handle.update_topology_with(back, &user_space)
    });
    let r1 = wait_applied_to(
        &fixture,
        "1001_1",
        moved_by_window("1001_1"),
        "return converges to moved layout",
    );
    let r2 = wait_applied_to(
        &fixture,
        "1001_2",
        moved_by_window("1001_2"),
        "return converges to moved layout",
    );
    let r4 = wait_applied_to(
        &fixture,
        "1001_4",
        moved_by_window("1001_4"),
        "return converges to moved layout",
    );
    assert_eq!(
        r1.3,
        moved_by_window("1001_1"),
        "return restores exact moved layout"
    );
    assert_eq!(
        r2.3,
        moved_by_window("1001_2"),
        "return restores exact moved layout"
    );
    assert_eq!(
        r4.3,
        moved_by_window("1001_4"),
        "return restores exact moved layout"
    );
    // Engine-state round-trip proof (channel-free): the return plan over
    // the parked session is exactly the moved plan — same tree survived
    // the switch, not a reseed. Compared on display 1's windows: the move
    // plan snapshot covers only its own domain (last-writer-wins desired),
    // while the return plan also carries display 2's undisturbed witness.
    let display1_frames = |frames: Vec<(String, (i32, i32, i32, i32))>| {
        let mut v: Vec<_> = frames
            .into_iter()
            .filter(|(w, _)| w.starts_with("1001_"))
            .collect();
        v.sort();
        v
    };
    let returned_plan: Vec<(String, (i32, i32, i32, i32))> = fixture
        .handle
        .last_desired_geometry()
        .iter()
        .map(|f| (f.window.clone(), (f.x, f.y, f.w, f.h)))
        .collect();
    assert_eq!(
        display1_frames(returned_plan),
        display1_frames(moved_plan),
        "return plan equals moved plan: session survived the switch"
    );
    assert!(
        !fixture
            .handle
            .log_snapshot()
            .iter()
            .any(|e| e.kind == "domain" && e.outcome == "retired"),
        "round trip retires nothing"
    );
    shutdown_clean(&fixture);
}

#[test]
fn deleted_space_retires_domain_and_reseeds() {
    // Display 1's Space 11 is DELETED (row drops it, the backed trailing
    // Space 12 becomes current): the space-11 session must retire (ring
    // evidence) and the reseeded Space must tile inside display 1's actual
    // work area. Display 2 (Space 21) is undisturbed. Companion to the
    // switch test above, which proves a mere current change retires
    // nothing.
    let fixture = start(scoped_config());
    fixture
        .handle
        .update_topology_with(two_display_snapshot(), &user_space);
    install(
        &fixture,
        APP_A,
        scripted(vec![win(1)], vec![vec![11]], None),
    );
    install(
        &fixture,
        APP_B,
        scripted(vec![win(2)], vec![vec![21]], None),
    );
    fixture.handle.launch_app(APP_A).expect("launch A");
    fixture.handle.launch_app(APP_B).expect("launch B");
    assert!(fixture.handle.flush(FLUSH));
    let (a0, b0) = wait_applied_pair(&fixture, "1001_1", "1002_2");
    while fixture.applied_rx.try_recv().is_ok() {}
    // The applied rectangles are the native facts the fake AX layer holds.
    // Echo them on the birth Spaces so creation-settlement re-reads stay
    // truthful instead of reverting to the pre-write launch shapes.
    install(
        &fixture,
        APP_A,
        scripted(
            vec![win_at(1, a0.3.0, a0.3.1, a0.3.2, a0.3.3)],
            vec![vec![11]],
            None,
        ),
    );
    install(
        &fixture,
        APP_B,
        scripted(
            vec![win_at(2, b0.3.0, b0.3.1, b0.3.2, b0.3.3)],
            vec![vec![21]],
            None,
        ),
    );
    let gen_a = fixture.handle.app_generation(APP_A).expect("gen A");
    let gen_b = fixture.handle.app_generation(APP_B).expect("gen B");

    // The core authorizes native backing for each output's trailing spare.
    // Execute that create leg exactly as the product does: append one
    // Space in the fake host's own topology, report the mechanical facts
    // (the live pre-order, the first observed post-order, the Accepted
    // setter and the dispatch stamp; causal identity stays unknown, M5),
    // then publish the appended readback so a full report settles it
    // against fresh state.
    let requests = wait_creation_requests(&fixture, 2);
    let mut spaced = two_display_snapshot();
    for request in &requests {
        let (row, created) = match request.target_output.as_str() {
            "macos-display-1" => (0usize, 12u64),
            "macos-display-2" => (1usize, 22u64),
            other => panic!("unexpected creation output {other}"),
        };
        let pre = spaced.rows[row].spaces.clone();
        assert_eq!(
            request.order_before, pre,
            "authorization baseline is the live pre-order"
        );
        let mut post = pre.clone();
        post.push(created);
        fixture.handle.report_creation_attempt(
            &request.operation_id,
            &request.logical_workspace,
            &request.target_output,
            tiler_core::world_report::FrameSetter::Accepted,
            &pre,
            &post,
            None,
            tiler_macos::input_eligibility::now_ms(),
            tiler_macos::runtime_types::CreationWitness::acquired_now(),
        );
        spaced.rows[row].spaces = post;
    }
    spaced.revision =
        topology::fingerprint_snapshot(&spaced.displays, &spaced.rows, spaced.separate_spaces);
    let revision2 = fixture
        .handle
        .update_topology_with(spaced.clone(), &user_space);
    // A full report under the appended readback settles both create legs.
    // Both windows report the frames their setters left (the retained
    // native facts), never their pre-write launch shapes.
    assert_eq!(
        fixture.handle.submit_scoped_observation(scoped_obs(
            APP_A,
            gen_a,
            10,
            vec![(win_at(1, a0.3.0, a0.3.1, a0.3.2, a0.3.3), vec![11])],
            None,
            revision2
        )),
        SubmitOutcome::Accepted
    );
    assert_eq!(
        fixture.handle.submit_scoped_observation(scoped_obs(
            APP_B,
            gen_b,
            10,
            vec![(win_at(2, b0.3.0, b0.3.1, b0.3.2, b0.3.3), vec![21])],
            None,
            revision2
        )),
        SubmitOutcome::Accepted
    );
    assert!(fixture.handle.flush(FLUSH));
    assert!(
        wait_creation_requests(&fixture, 0).is_empty(),
        "create legs settle both authorizations"
    );
    // Settlement bound each appended Space to the authorized logical (the
    // applied reply's own native bindings, not just an empty desire list).
    let bindings = fixture.handle.last_pager_bindings();
    for request in &requests {
        let native = match request.target_output.as_str() {
            "macos-display-1" => "space-12",
            "macos-display-2" => "space-22",
            other => panic!("unexpected creation output {other}"),
        };
        assert!(
            bindings.iter().any(|row| {
                row.output == request.target_output
                    && row.workspace == request.logical_workspace
                    && row.native.as_deref() == Some(native)
            }),
            "create leg binds {native} to {}::{bindings:?}",
            request.logical_workspace
        );
    }
    while fixture.applied_rx.try_recv().is_ok() {}

    // Delete Space 11: the host-appended Space 12 survives and becomes the
    // current Space.
    let mut moved = spaced.clone();
    moved.rows[0].spaces = vec![12];
    moved.rows[0].current = Some(12);
    moved.revision =
        topology::fingerprint_snapshot(&moved.displays, &moved.rows, moved.separate_spaces);
    let revision3 = fixture.handle.update_topology_with(moved, &user_space);
    // Returning to the reseeded Space, A reports the native frame its setter
    // left at birth, now on Space 12: the reseed target already holds, so the
    // core must converge from readback instead of another write. B reports
    // its retained frame unchanged on Space 21.
    install(
        &fixture,
        APP_A,
        scripted(
            vec![win_at(1, a0.3.0, a0.3.1, a0.3.2, a0.3.3)],
            vec![vec![12]],
            None,
        ),
    );
    install(
        &fixture,
        APP_B,
        scripted(
            vec![win_at(2, b0.3.0, b0.3.1, b0.3.2, b0.3.3)],
            vec![vec![21]],
            None,
        ),
    );
    assert_eq!(
        fixture.handle.submit_scoped_observation(scoped_obs(
            APP_A,
            gen_a,
            20,
            vec![(win_at(1, a0.3.0, a0.3.1, a0.3.2, a0.3.3), vec![12])],
            None,
            revision3
        )),
        SubmitOutcome::Accepted
    );
    // Settle A's re-observation before B submits: both riders share one
    // engine lane, and a second report advances the freshness watermark,
    // refusing A's in-flight reply as stale before it can emit (see
    // `prove_coherent` / the sequencer's `stale-observation` verdict).
    assert!(fixture.handle.flush(FLUSH));
    assert_eq!(
        fixture.handle.submit_scoped_observation(scoped_obs(
            APP_B,
            gen_b,
            20,
            // Display 2 is undisturbed: B's retained native frame is still
            // the frame its setter left at birth.
            vec![(win_at(2, b0.3.0, b0.3.1, b0.3.2, b0.3.3), vec![21])],
            None,
            revision3
        )),
        SubmitOutcome::Accepted
    );
    // No redundant AX call is required when the readback says both native
    // frames already equal the settled plan. The settlement fence proves
    // every worker pass drained before the plan and write drain below.
    settle_known(&fixture.handle, std::time::Instant::now() + WAIT);
    let desired = fixture.handle.last_desired_geometry();
    let planned = |window: &str| {
        desired
            .iter()
            .find(|f| f.window == window)
            .map(|f| (f.x, f.y, f.w, f.h))
            .unwrap_or_else(|| panic!("{window} missing from final plan: {desired:?}"))
    };
    let a_final = planned("1001_1");
    let b_final = planned("1002_2");
    assert_eq!(
        a_final, a0.3,
        "reseeded A must keep its independently captured birth frame"
    );
    assert_eq!(
        b_final, b0.3,
        "undisturbed B must keep its independently captured birth frame"
    );
    let areas = work_areas();
    assert!(
        within(a_final, areas[0]),
        "reseeded domain tiles d1: {a_final:?}"
    );
    assert!(
        within(b_final, areas[1]),
        "stable domain tiles d2: {b_final:?}"
    );
    while let Ok(record) = fixture.applied_rx.try_recv() {
        let target = match record.2.as_str() {
            "1001_1" => a0.3,
            "1002_2" => b0.3,
            other => panic!("post-delete write to unexpected window {other}"),
        };
        assert_eq!(
            record.3, target,
            "any post-delete write must land exactly on the retained frame"
        );
    }
    // The ring confirms adoption of the topology with Space 11 removed;
    // the converged geometry above confirms the reseeded domain tiles.
    assert!(
        fixture
            .handle
            .log_snapshot()
            .iter()
            .any(|e| e.kind == "domain" && e.outcome == "topology-adopted"),
        "deleted Space must converge its removal"
    );
    shutdown_clean(&fixture);
}

/// Shared setup for the creation-receipt ordering regressions: two apps on
/// two displays, each display's trailing spare authorized into one create
/// desire, and the appended native topology the create legs report.
struct PendingCreationRig {
    fixture: Fixture,
    revision1: u64,
    spaced: topology::TopologySnapshot,
    requests: Vec<NativeCreationRequest>,
    gen_a: u64,
    gen_b: u64,
    a0: AppliedRecord,
    b0: AppliedRecord,
}

fn pending_creation_rig() -> PendingCreationRig {
    let fixture = start(scoped_config());
    let revision1 = fixture
        .handle
        .update_topology_with(two_display_snapshot(), &user_space);
    install(
        &fixture,
        APP_A,
        scripted(vec![win(1)], vec![vec![11]], None),
    );
    install(
        &fixture,
        APP_B,
        scripted(vec![win(2)], vec![vec![21]], None),
    );
    fixture.handle.launch_app(APP_A).expect("launch A");
    fixture.handle.launch_app(APP_B).expect("launch B");
    assert!(fixture.handle.flush(FLUSH));
    let (a0, b0) = wait_applied_pair(&fixture, "1001_1", "1002_2");
    while fixture.applied_rx.try_recv().is_ok() {}
    // Echo the applied frames on the birth Spaces so creation settlement
    // re-reads stay truthful instead of reverting to launch shapes.
    install(
        &fixture,
        APP_A,
        scripted(
            vec![win_at(1, a0.3.0, a0.3.1, a0.3.2, a0.3.3)],
            vec![vec![11]],
            None,
        ),
    );
    install(
        &fixture,
        APP_B,
        scripted(
            vec![win_at(2, b0.3.0, b0.3.1, b0.3.2, b0.3.3)],
            vec![vec![21]],
            None,
        ),
    );
    let gen_a = fixture.handle.app_generation(APP_A).expect("gen A");
    let gen_b = fixture.handle.app_generation(APP_B).expect("gen B");
    let requests = wait_creation_requests(&fixture, 2);
    let mut spaced = two_display_snapshot();
    for request in &requests {
        let (row, created) = match request.target_output.as_str() {
            "macos-display-1" => (0usize, 12u64),
            "macos-display-2" => (1usize, 22u64),
            other => panic!("unexpected creation output {other}"),
        };
        let pre = spaced.rows[row].spaces.clone();
        assert_eq!(
            request.order_before, pre,
            "authorization baseline is the live pre-order"
        );
        let mut post = pre;
        post.push(created);
        spaced.rows[row].spaces = post;
    }
    spaced.revision =
        topology::fingerprint_snapshot(&spaced.displays, &spaced.rows, spaced.separate_spaces);
    PendingCreationRig {
        fixture,
        revision1,
        spaced,
        requests,
        gen_a,
        gen_b,
        a0,
        b0,
    }
}

/// Report one genuine create leg per authorized desire against the appended
/// topology whose after-image the leg observed.
fn report_rig_creations(
    rig: &PendingCreationRig,
    witness: tiler_macos::runtime_types::CreationWitness,
) {
    for request in &rig.requests {
        let (row, created) = match request.target_output.as_str() {
            "macos-display-1" => (0usize, 12u64),
            "macos-display-2" => (1usize, 22u64),
            other => panic!("unexpected creation output {other}"),
        };
        let mut post = two_display_snapshot().rows[row].spaces.clone();
        post.push(created);
        rig.fixture.handle.report_creation_attempt(
            &request.operation_id,
            &request.logical_workspace,
            &request.target_output,
            tiler_core::world_report::FrameSetter::Accepted,
            &request.order_before,
            &post,
            None,
            tiler_macos::input_eligibility::now_ms(),
            witness,
        );
    }
}

fn rig_bindings(rig: &PendingCreationRig) -> bool {
    let bindings = rig.fixture.handle.last_pager_bindings();
    ["macos-display-1", "macos-display-2"]
        .iter()
        .zip(["space-12", "space-22"])
        .all(|(output, native)| {
            let request = rig
                .requests
                .iter()
                .find(|request| request.target_output == *output)
                .expect("authorized output");
            bindings.iter().any(|row| {
                row.output == request.target_output
                    && row.workspace == request.logical_workspace
                    && row.native.as_deref() == Some(native)
            })
        })
}

#[test]
fn creation_receipt_before_append_topology_never_consumed_by_old_report() {
    // A captured old-context report (revision 1, pre-append native order)
    // is queued while the create legs have already reported their appended
    // after-image. The receipt must stay ineligible until the topology that
    // covers the after-image is published: consuming it against the old
    // readback latches core ambiguity, which no later stale-reply filter can
    // undo.
    let rig = pending_creation_rig();
    // The create legs completed their after-image reads before the appended
    // topology publishes; the same witness rides both reports.
    let witness = tiler_macos::runtime_types::CreationWitness::acquired_now();
    report_rig_creations(&rig, witness);
    assert_eq!(
        rig.fixture.handle.submit_scoped_observation(scoped_obs(
            APP_A,
            rig.gen_a,
            9,
            vec![(
                win_at(1, rig.a0.3.0, rig.a0.3.1, rig.a0.3.2, rig.a0.3.3),
                vec![11]
            )],
            None,
            rig.revision1
        )),
        SubmitOutcome::Accepted
    );
    assert_eq!(
        rig.fixture.handle.submit_scoped_observation(scoped_obs(
            APP_B,
            rig.gen_b,
            9,
            vec![(
                win_at(2, rig.b0.3.0, rig.b0.3.1, rig.b0.3.2, rig.b0.3.3),
                vec![21]
            )],
            None,
            rig.revision1
        )),
        SubmitOutcome::Accepted
    );
    assert!(rig.fixture.handle.flush(FLUSH));
    // Publish the appended readback and let fresh reports carry the
    // receipts against the topology that proves their after-image.
    let revision2 = rig
        .fixture
        .handle
        .update_topology_with(rig.spaced.clone(), &user_space);
    assert_eq!(
        rig.fixture.handle.submit_scoped_observation(scoped_obs(
            APP_A,
            rig.gen_a,
            10,
            vec![(
                win_at(1, rig.a0.3.0, rig.a0.3.1, rig.a0.3.2, rig.a0.3.3),
                vec![11]
            )],
            None,
            revision2
        )),
        SubmitOutcome::Accepted
    );
    assert_eq!(
        rig.fixture.handle.submit_scoped_observation(scoped_obs(
            APP_B,
            rig.gen_b,
            10,
            vec![(
                win_at(2, rig.b0.3.0, rig.b0.3.1, rig.b0.3.2, rig.b0.3.3),
                vec![21]
            )],
            None,
            revision2
        )),
        SubmitOutcome::Accepted
    );
    assert!(rig.fixture.handle.flush(FLUSH));
    settle_known(&rig.fixture.handle, std::time::Instant::now() + WAIT);
    assert!(
        rig_bindings(&rig),
        "receipts must bind under the covering topology: {:?}",
        rig.fixture.handle.last_pager_bindings()
    );
    assert!(
        wait_creation_requests(&rig.fixture, 0).is_empty(),
        "both create legs settle exactly once"
    );
    shutdown_clean(&rig.fixture);
}

#[test]
fn creation_receipt_reported_after_fresh_report_still_settles() {
    // The covering topology and its fresh reports already ran before the
    // delayed receipt was reported. Staging must trigger the report that
    // consumes it; otherwise the desire drains with no binding and only a
    // later unrelated report could settle it.
    let rig = pending_creation_rig();
    // The completed after-image read predates the appended publication and
    // the fresh reports under it; the receipt is reported only afterwards.
    let witness = tiler_macos::runtime_types::CreationWitness::acquired_now();
    let revision2 = rig
        .fixture
        .handle
        .update_topology_with(rig.spaced.clone(), &user_space);
    assert_eq!(
        rig.fixture.handle.submit_scoped_observation(scoped_obs(
            APP_A,
            rig.gen_a,
            10,
            vec![(
                win_at(1, rig.a0.3.0, rig.a0.3.1, rig.a0.3.2, rig.a0.3.3),
                vec![11]
            )],
            None,
            revision2
        )),
        SubmitOutcome::Accepted
    );
    assert_eq!(
        rig.fixture.handle.submit_scoped_observation(scoped_obs(
            APP_B,
            rig.gen_b,
            10,
            vec![(
                win_at(2, rig.b0.3.0, rig.b0.3.1, rig.b0.3.2, rig.b0.3.3),
                vec![21]
            )],
            None,
            revision2
        )),
        SubmitOutcome::Accepted
    );
    assert!(rig.fixture.handle.flush(FLUSH));
    settle_known(&rig.fixture.handle, std::time::Instant::now() + WAIT);
    // Fresh reports settled against the appended order, but the create
    // receipts had not been reported yet: the desires still stand.
    assert_eq!(wait_creation_requests(&rig.fixture, 2).len(), 2);
    report_rig_creations(&rig, witness);
    assert!(rig.fixture.handle.flush(FLUSH));
    assert!(
        rig_bindings(&rig),
        "a report must follow receipt staging: {:?}",
        rig.fixture.handle.last_pager_bindings()
    );
    assert!(
        wait_creation_requests(&rig.fixture, 0).is_empty(),
        "both create legs settle exactly once"
    );
    shutdown_clean(&rig.fixture);
}

#[test]
fn deferred_immediate_receipt_drains_on_same_fingerprint_causal_republish() {
    // The append is already visible in the published topology when the
    // immediate drain completes, but its completed read (`acquired`) is
    // later than that publication's causal start. The exact supplier is
    // unknown for an immediate receipt, so the report is deferred. A later
    // same-fingerprint read must advance the publication identity and open
    // the receipt-triggered reconcile without rebuilding the context or
    // waiting for an observation.
    let rig = pending_creation_rig();
    let revision2 = rig
        .fixture
        .handle
        .update_topology_with(rig.spaced.clone(), &user_space);
    for (app, generation, window, a0) in [
        (APP_A, rig.gen_a, 1u32, &rig.a0),
        (APP_B, rig.gen_b, 2u32, &rig.b0),
    ] {
        assert_eq!(
            rig.fixture.handle.submit_scoped_observation(scoped_obs(
                app,
                generation,
                10,
                vec![(
                    win_at(window, a0.3.0, a0.3.1, a0.3.2, a0.3.3),
                    vec![if app == APP_A { 11 } else { 21 }]
                )],
                None,
                revision2
            )),
            SubmitOutcome::Accepted
        );
    }
    assert!(rig.fixture.handle.flush(FLUSH));
    settle_known(&rig.fixture.handle, std::time::Instant::now() + WAIT);
    assert_eq!(wait_creation_requests(&rig.fixture, 2).len(), 2);
    assert!(!rig_bindings(&rig), "no binding before the receipt");
    // The immediate drain proved the after-image after this publication
    // began; no exact supplier is known, so the current capture is not
    // proof even though its content already lists the append.
    let witness = tiler_macos::runtime_types::CreationWitness::acquired_now();
    report_rig_creations(&rig, witness);
    assert!(rig.fixture.handle.flush(FLUSH));
    assert!(
        !rig_bindings(&rig),
        "a publication begun before the completed read must not carry it"
    );
    // A same-fingerprint publication is only a causal stamp: it begins
    // after the completed read, so the pending hint makes the publication
    // enqueue the scope-limited reconcile and the receipt drains without
    // any observation rebuild.
    rig.fixture
        .handle
        .update_topology_with(rig.spaced.clone(), &user_space);
    assert!(
        rig.fixture
            .handle
            .wait_diagnostics_for_test(WAIT, |_| rig_bindings(&rig))
            .is_some(),
        "same-fingerprint causal publication must drain the deferred receipt: {:?}",
        rig.fixture.handle.last_pager_bindings()
    );
    assert!(
        wait_creation_requests(&rig.fixture, 0).is_empty(),
        "both create legs settle exactly once"
    );
    shutdown_clean(&rig.fixture);
}

/// Opt-in macOS proof: an unchanged native topology reread releases a
/// deferred immediate receipt without replacing the published context.
/// Run in an unlocked session via a bounded live runner:
/// `cargo test -p tiler-macos --test integration -- --ignored deferred_immediate_receipt_drains_on_real_sls`
///
/// The existing read-only `spaces-diagnose` CLI supplies the live ordered
/// Space rows from its main thread; the test thread does not call SLS
/// directly because it can stall in this harness. The chosen row must be
/// `[current, trailing]` with the first Space current, unchanged through
/// exit. Space types, display geometry, the pre-image without the trailing
/// Space, and the immediate receipt are scripted. Authorization, refresh,
/// reconcile, and binding use production code. This does not exercise a
/// native append, Space switch, or AppKit notification delivery.
#[test]
#[ignore = "opt-in live SLS-rows proof: reads real topology rows read-only; run explicitly with --ignored"]
#[cfg(target_os = "macos")]
fn deferred_immediate_receipt_drains_on_real_sls_same_fingerprint_reread() {
    let read_displays = || -> Vec<tiler_macos::ffi::SlsDisplay> {
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_tiler-macos"))
            .arg("spaces-diagnose")
            .output()
            .expect("spaces-diagnose subprocess");
        assert!(
            output.status.success(),
            "spaces-diagnose exited {:?}",
            output.status.code()
        );
        let value: serde_json::Value =
            serde_json::from_slice(&output.stdout).expect("spaces-diagnose JSON");
        let displays = value
            .get("displays")
            .expect("spaces-diagnose displays field");
        serde_json::from_value(displays.clone()).expect("spaces-diagnose displays shape")
    };
    let entry_displays = read_displays();
    let chosen = entry_displays.iter().find(|row| {
        row.uuid.as_deref().is_some_and(|uuid| !uuid.is_empty())
            && row.spaces.len() == 2
            && row.current == Some(row.spaces[0])
            && row.spaces[0] != row.spaces[1]
    });
    let chosen = chosen.unwrap_or_else(|| {
        let shapes: Vec<(usize, Option<usize>)> = entry_displays
            .iter()
            .map(|row| {
                (
                    row.spaces.len(),
                    row.current
                        .and_then(|c| row.spaces.iter().position(|sid| *sid == c)),
                )
            })
            .collect();
        panic!(
            "live proof precondition: need one CLI row shaped exactly [current, trailing] with uuid; row shapes (spaces, current index) = {shapes:?}"
        )
    });
    let [current, trailing] = [chosen.spaces[0], chosen.spaces[1]];
    let entry_spaces = chosen.spaces.clone();
    let identifier = chosen.uuid.clone().expect("chosen row uuid");
    // Published-topology projection only (native state never mutated):
    // post is the read [current, trailing] row, pre omits the trailing
    // Desktop. Space types stay scripted (`user_space`): the CLI reports
    // none.
    let post_row = SlsDisplayRow {
        identifier: Some(identifier.clone()),
        spaces: vec![current, trailing],
        current: Some(current),
    };
    let pre_row = SlsDisplayRow {
        identifier: Some(identifier.clone()),
        spaces: vec![current],
        current: Some(current),
    };
    let display = [ns(1, &identifier, 0.0, 0.0, 1440.0, 900.0)];
    let pre = topology::build_snapshot(&display, &[pre_row], Some(true));
    let post = topology::build_snapshot(&display, std::slice::from_ref(&post_row), Some(true));
    assert_ne!(pre.revision, post.revision);

    let fixture = start(scoped_config());
    fixture.handle.update_topology_with(pre, &user_space);
    install(
        &fixture,
        APP_A,
        scripted(vec![win(1)], vec![vec![current]], None),
    );
    fixture.handle.launch_app(APP_A).expect("launch A");
    assert!(fixture.handle.flush(FLUSH));
    let a0 = wait_applied(&fixture, "1001_1");
    while fixture.applied_rx.try_recv().is_ok() {}
    install(
        &fixture,
        APP_A,
        scripted(
            vec![win_at(1, a0.3.0, a0.3.1, a0.3.2, a0.3.3)],
            vec![vec![current]],
            None,
        ),
    );
    let gen_a = fixture.handle.app_generation(APP_A).expect("gen A");
    // Genuine pending authorization minted under the synthetic pre-image.
    let requests = wait_creation_requests(&fixture, 1);
    let request = &requests[0];
    assert_eq!(request.target_output, "macos-display-1");
    assert_eq!(request.order_before, vec![current]);
    // Publish the real post-image before acquiring the witness stamp.
    let revision2 = fixture
        .handle
        .update_topology_with(post.clone(), &user_space);
    assert_eq!(
        fixture.handle.submit_scoped_observation(scoped_obs(
            APP_A,
            gen_a,
            10,
            vec![(win_at(1, a0.3.0, a0.3.1, a0.3.2, a0.3.3), vec![current])],
            None,
            revision2
        )),
        SubmitOutcome::Accepted
    );
    assert!(fixture.handle.flush(FLUSH));
    settle_known(&fixture.handle, std::time::Instant::now() + WAIT);
    assert_eq!(wait_creation_requests(&fixture, 1).len(), 1);
    let native = format!("space-{trailing}");
    let bound = |handle: &RuntimeHandle| {
        handle.last_pager_bindings().iter().any(|row| {
            row.output == request.target_output
                && row.workspace == request.logical_workspace
                && row.native.as_deref() == Some(native.as_str())
        })
    };
    assert!(!bound(&fixture.handle), "no binding before the receipt");
    // Synthetic immediate receipt: the completed read is stamped now,
    // after the post publication above began, so that publication cannot
    // carry it and the receipt defers.
    let witness = tiler_macos::runtime_types::CreationWitness::acquired_now();
    fixture.handle.report_creation_attempt(
        &request.operation_id,
        &request.logical_workspace,
        &request.target_output,
        tiler_core::world_report::FrameSetter::Accepted,
        &request.order_before,
        &post_row.spaces,
        None,
        tiler_macos::input_eligibility::now_ms(),
        witness,
    );
    assert!(fixture.handle.flush(FLUSH));
    assert!(
        !bound(&fixture.handle),
        "a publication begun before the completed read must not carry it"
    );
    // Genuine native same-fingerprint reread inside the test-support
    // entry: it stamps the causal start before the fresh SLS read runs,
    // then calls the production refresh. The reread row is projected
    // exactly as at entry, and both fingerprint equality and the poll
    // outcome are asserted unchanged.
    let mut poll = topology::TopologyPoll::new();
    assert!(matches!(
        poll.poll(&post),
        topology::PollOutcome::Changed(_)
    ));
    let same_context = fixture
        .handle
        .refresh_publication_after_reread_for_test(|| {
            let reread_displays = read_displays();
            let reread_row = reread_displays
                .iter()
                .find(|row| row.uuid.as_deref() == Some(identifier.as_str()))
                .expect("reread row for the chosen display");
            assert_eq!(
                reread_row.spaces, entry_spaces,
                "live oracle drifted: reread ordered spaces differ from entry"
            );
            assert_eq!(
                reread_row.current,
                Some(current),
                "live oracle drifted: reread current differs from entry"
            );
            let projected = SlsDisplayRow {
                identifier: reread_row.uuid.clone(),
                spaces: reread_row.spaces.clone(),
                current: reread_row.current,
            };
            let reread = topology::build_snapshot(&display, &[projected], Some(true));
            assert_eq!(
                reread.revision, post.revision,
                "live topology drifted during the proof; same-fingerprint reread unprovable"
            );
            assert_eq!(poll.poll(&reread), topology::PollOutcome::Unchanged);
        });
    assert!(
        same_context,
        "same-fingerprint reread must not rebuild the native context"
    );
    assert!(
        fixture
            .handle
            .wait_diagnostics_for_test(WAIT, |_| bound(&fixture.handle))
            .is_some(),
        "real-rows same-fingerprint reread must drain the deferred receipt: {:?}",
        fixture.handle.last_pager_bindings()
    );
    assert!(
        wait_creation_requests(&fixture, 0).is_empty(),
        "the create desire settles exactly once"
    );
    // Exit evidence: a final CLI read shows the identical ordered row as
    // at entry — the proof itself never entered or exited a Desktop.
    let exit_displays = read_displays();
    let exit_row = exit_displays
        .iter()
        .find(|row| row.uuid.as_deref() == Some(identifier.as_str()))
        .expect("exit row for the chosen display");
    assert_eq!(
        exit_row.spaces, entry_spaces,
        "entry/exit evidence: ordered spaces changed during the proof"
    );
    assert_eq!(
        exit_row.current,
        Some(current),
        "entry/exit evidence: current Desktop changed during the proof"
    );
    eprintln!(
        "tiler-macos live receipt proof first_desktop_stable=true deferred_no_bind=true exact_binding=true context_rebuilt=false"
    );
    shutdown_clean(&fixture);
}

#[test]
fn offcurrent_close_prunes_and_return_converges() {
    // A window closed while its Space is hidden prunes from the hidden
    // session without disturbing the current Space; returning converges
    // the survivor (which now fills the domain alone).
    let fixture = start_hosted(scoped_config());
    let mut first = two_display_snapshot();
    first.rows[0].spaces = vec![11, 12];
    first.rows[0].current = Some(11);
    first.revision =
        topology::fingerprint_snapshot(&first.displays, &first.rows, first.separate_spaces);
    fixture.handle.update_topology_with(first, &user_space);
    host(&fixture).add_window(APP_A, win(1), &[11]);
    host(&fixture).add_window(APP_A, win(2), &[11]);
    host(&fixture).add_window(APP_B, win(9), &[21]);
    fixture.handle.launch_app(APP_A).expect("launch");
    fixture.handle.launch_app(APP_B).expect("launch B");
    settle_known(&fixture.handle, std::time::Instant::now() + WAIT);
    let f1 = wait_applied(&fixture, "1001_1");
    let _ = wait_applied(&fixture, "1001_2");
    while fixture.applied_rx.try_recv().is_ok() {}
    // Switch to the empty Space 12: the hidden pair takes no writes and
    // nothing retires.
    let mut moved = two_display_snapshot();
    moved.rows[0].spaces = vec![11, 12];
    moved.rows[0].current = Some(12);
    moved.revision =
        topology::fingerprint_snapshot(&moved.displays, &moved.rows, moved.separate_spaces);
    let revision2 = topology_change_hosted(&fixture, "switch to 12", |handle| {
        handle.update_topology_with(moved, &user_space)
    });
    // Settlement fence proves every worker pass drained, so the single
    // drain below is exact — no fixed window.
    while let Ok(record) = fixture.applied_rx.try_recv() {
        // Generation-gated like the switch test: only frames planned
        // under the switched revision count as hidden writes.
        if (record.2 == "1001_1" || record.2 == "1001_2") && record.4 == revision2 {
            panic!("hidden pair takes no writes while on 12: {record:?}");
        }
    }
    // Close window 2 while hidden (simply absent from its app's next
    // snapshot — actual missing, not mere off-current).
    scripted_change(&fixture, APP_A, "close hidden window", |host| {
        host.remove_window(APP_A, 2);
    });
    // Return to 11: only the survivor converges, filling the domain alone.
    let mut back = two_display_snapshot();
    back.rows[0].spaces = vec![11, 12];
    back.rows[0].current = Some(11);
    back.revision =
        topology::fingerprint_snapshot(&back.displays, &back.rows, back.separate_spaces);
    topology_change_hosted(&fixture, "return to 11", |handle| {
        handle.update_topology_with(back, &user_space)
    });
    // Converge to the planned survivor frame (deterministic post-barrier
    // truth): superseded half-width records can land late under load.
    let survivor = fixture
        .handle
        .last_desired_geometry()
        .iter()
        .find(|f| f.window == "1001_1")
        .map(|f| (f.x, f.y, f.w, f.h))
        .expect("planned survivor");
    let r1 = wait_applied_to(&fixture, "1001_1", survivor, "sole survivor converges");
    let areas = work_areas();
    assert!(
        within(r1.3, areas[0]),
        "survivor converges on return: {:?}",
        r1.3
    );
    assert_ne!(
        r1.3, f1.3,
        "sole survivor fills the domain (closed sibling never ghosts)"
    );
    let mut desired: Vec<String> = fixture
        .handle
        .last_desired_geometry()
        .iter()
        .map(|f| f.window.clone())
        .collect();
    desired.sort();
    assert_eq!(desired, vec!["1001_1".to_owned(), "1002_9".to_owned()]);
    assert!(
        !fixture
            .handle
            .log_snapshot()
            .iter()
            .any(|e| e.kind == "domain" && e.outcome == "retired"),
        "close-while-hidden retires nothing"
    );
    shutdown_clean(&fixture);
}

#[test]
fn space_type_gap_retains_hidden_layout_without_release() {
    // A transient unreadable Space type (not a deletion, not a proven
    // non-user Space) must not release its layout: display 1 tiles on 11,
    // switches to 12 while 11 reads unreadable (hidden, silent, retained),
    // then returns to a readable 11 with the exact same frames and no
    // retirement anywhere in between.
    let fixture = start_hosted(scoped_config());
    let mut first = two_display_snapshot();
    first.rows[0].spaces = vec![11, 12];
    first.rows[0].current = Some(11);
    first.revision =
        topology::fingerprint_snapshot(&first.displays, &first.rows, first.separate_spaces);
    fixture.handle.update_topology_with(first, &user_space);
    host(&fixture).add_window(APP_A, win(1), &[11]);
    host(&fixture).add_window(APP_A, win(2), &[11]);
    host(&fixture).add_window(APP_B, win(9), &[21]);
    fixture.handle.launch_app(APP_A).expect("launch");
    fixture.handle.launch_app(APP_B).expect("launch B");
    settle_known(&fixture.handle, std::time::Instant::now() + WAIT);
    let f1 = wait_applied(&fixture, "1001_1");
    let f2 = wait_applied(&fixture, "1001_2");
    while fixture.applied_rx.try_recv().is_ok() {}
    // Switch to 12 while 11's type reads unreadable: the pair is hidden
    // under the gap (retained, silent), the new window tiles current.
    let mut moved = two_display_snapshot();
    moved.rows[0].spaces = vec![11, 12];
    moved.rows[0].current = Some(12);
    moved.revision =
        topology::fingerprint_snapshot(&moved.displays, &moved.rows, moved.separate_spaces);
    let gap_type = |sid: u64| {
        if sid == 11 { None } else { user_space(sid) }
    };
    let revision2 = topology_change_hosted(&fixture, "type gap switch", |handle| {
        handle.update_topology_with(moved, &gap_type)
    });
    // The newly-visible window arrives on the current Space while 11's
    // type is unknown; the whole report stays held.
    scripted_change(&fixture, APP_A, "gap window on 12", |host| {
        host.add_window(APP_A, win(3), &[12]);
    });
    // Whole-report hold: the gap fences every scope, so the new
    // window on the current Space takes no writes either.
    // Settlement fence proves every worker pass drained, so the single
    // drain below is exact — no fixed window.
    while let Ok(record) = fixture.applied_rx.try_recv() {
        // Generation-gated: only frames planned under the gap revision
        // count.
        if record.4 == revision2 {
            panic!("unreadable-typed gap takes no writes: {record:?}");
        }
    }
    let gap_desired: Vec<String> = fixture
        .handle
        .last_desired_geometry()
        .iter()
        .map(|f| f.window.clone())
        .collect();
    assert!(
        gap_desired.is_empty(),
        "type gap holds the whole report, never a partial tile: {gap_desired:?}"
    );
    assert!(
        fixture.focus_rx.try_recv().is_err(),
        "no focus dispatches around a type gap"
    );
    assert!(
        !fixture
            .handle
            .log_snapshot()
            .iter()
            .any(|e| e.kind == "domain" && e.outcome == "retired"),
        "type gap must not retire the hidden domain"
    );
    // Readable again, back to 11: the exact pre-gap frames return.
    let mut back = two_display_snapshot();
    back.rows[0].spaces = vec![11, 12];
    back.rows[0].current = Some(11);
    back.revision =
        topology::fingerprint_snapshot(&back.displays, &back.rows, back.separate_spaces);
    // The hidden pair's app-side frames drift under the gap; the readable
    // return reports those stale shapes and must restore the exact
    // pre-gap layout.
    scripted_change(&fixture, APP_A, "gap frames drift", |host| {
        host.set_windows(
            APP_A,
            vec![(win(1), vec![11]), (win(2), vec![11]), (win(3), vec![12])],
        );
    });
    topology_change_hosted(&fixture, "readable return to 11", |handle| {
        handle.update_topology_with(back, &user_space)
    });
    let r1 = wait_applied(&fixture, "1001_1");
    let r2 = wait_applied(&fixture, "1001_2");
    assert_eq!(r1.3, f1.3, "readable return restores exact frames");
    assert_eq!(r2.3, f2.3, "readable return restores exact frames");
    assert!(
        !fixture
            .handle
            .log_snapshot()
            .iter()
            .any(|e| e.kind == "domain" && e.outcome == "retired"),
        "gap round trip retires nothing"
    );
    shutdown_clean(&fixture);
}

#[test]
fn skipped_display_parks_layout_then_resumes_exact() {
    // Display 1's SLS row goes unhomable (unknown identifier — still
    // present, never absent): its sessions park with no views, no
    // reconciles, and no effects instead of releasing. Fresh evidence for
    // the same keys resumes the exact pre-gap frames with no retirement
    // anywhere.
    let fixture = start_hosted(scoped_config());
    let mut first = two_display_snapshot();
    first.rows[0].spaces = vec![11, 12];
    first.rows[0].current = Some(11);
    first.revision =
        topology::fingerprint_snapshot(&first.displays, &first.rows, first.separate_spaces);
    fixture.handle.update_topology_with(first, &user_space);
    host(&fixture).add_window(APP_A, win(1), &[11]);
    host(&fixture).add_window(APP_A, win(2), &[11]);
    host(&fixture).add_window(APP_A, win(4), &[11]);
    host(&fixture).add_window(APP_B, win(9), &[21]);
    fixture.handle.launch_app(APP_A).expect("launch");
    fixture.handle.launch_app(APP_B).expect("launch B");
    settle_known(&fixture.handle, std::time::Instant::now() + WAIT);
    let f1 = wait_applied(&fixture, "1001_1");
    let f2 = wait_applied(&fixture, "1001_2");
    let f4 = wait_applied(&fixture, "1001_4");
    while fixture.applied_rx.try_recv().is_ok() {}
    // Display 1's row identifier turns unknown: display 1 skips (still
    // present, geometry intact) while display 2 homes normally.
    let gap = topology::build_snapshot(
        &[
            ns(1, "uuid-1", 0.0, 0.0, 1440.0, 900.0),
            ns(2, "uuid-2", 1440.0, 0.0, 1440.0, 900.0),
        ],
        &[
            row(Some("gone-uuid"), &[11, 12], Some(11)),
            row(Some("uuid-2"), &[21], Some(21)),
        ],
        Some(true),
    );
    let revision2 = topology_change_hosted(&fixture, "skipped display gap", |handle| {
        handle.update_topology_with(gap, &user_space)
    });
    // The skip is recognized (not silent), and the parked triple takes
    // no writes while display 2 keeps tiling alone.
    assert!(
        fixture
            .handle
            .log_snapshot()
            .iter()
            .any(|e| e.kind == "topology" && e.outcome == "displays-skipped"),
        "skipped display must be counted"
    );
    // Settlement fence proves every worker pass drained, so the single
    // drain below is exact — no fixed window.
    while let Ok(record) = fixture.applied_rx.try_recv() {
        // Generation-gated: only frames planned under the gap revision
        // count.
        if record.2.starts_with("1001_") && record.4 == revision2 {
            panic!("parked display takes no writes: {record:?}");
        }
    }
    let desired: Vec<String> = fixture
        .handle
        .last_desired_geometry()
        .iter()
        .map(|f| f.window.clone())
        .collect();
    // Whole-report hold: nothing tiles while parked, healthy or not.
    assert!(
        desired.is_empty(),
        "skipped display holds the whole report, never a partial tile: {desired:?}"
    );
    assert!(
        !fixture
            .handle
            .log_snapshot()
            .iter()
            .any(|e| e.kind == "domain" && e.outcome == "retired"),
        "skipped display must park, never release"
    );
    // Fresh evidence resumes the same keys: the exact pre-gap frames.
    let mut back = two_display_snapshot();
    back.rows[0].spaces = vec![11, 12];
    back.rows[0].current = Some(11);
    back.revision =
        topology::fingerprint_snapshot(&back.displays, &back.rows, back.separate_spaces);
    // The parked triple's app-side frames drift during the gap; the resume
    // reports those stale shapes and must restore the exact pre-gap layout.
    scripted_change(&fixture, APP_A, "parked frames drift", |host| {
        host.set_windows(
            APP_A,
            vec![(win(1), vec![11]), (win(2), vec![11]), (win(4), vec![11])],
        );
    });
    topology_change_hosted(&fixture, "resume display 1", |handle| {
        handle.update_topology_with(back, &user_space)
    });
    let r1 = wait_applied(&fixture, "1001_1");
    let r2 = wait_applied(&fixture, "1001_2");
    let r4 = wait_applied(&fixture, "1001_4");
    assert_eq!(r1.3, f1.3, "parked session resumes exact frames");
    assert_eq!(r2.3, f2.3, "parked session resumes exact frames");
    assert_eq!(r4.3, f4.3, "parked session resumes exact frames");
    assert!(
        !fixture
            .handle
            .log_snapshot()
            .iter()
            .any(|e| e.kind == "domain" && e.outcome == "retired"),
        "park round trip retires nothing"
    );
    shutdown_clean(&fixture);
}

#[test]
fn skip_then_actual_removal_releases() {
    // A skipped (still-present) display parks without release; removing
    // it for real afterwards releases its domains normally while the
    // surviving display is undisturbed.
    let fixture = start_hosted(scoped_config());
    fixture
        .handle
        .update_topology_with(two_display_snapshot(), &user_space);
    host(&fixture).add_window(APP_A, win(1), &[11]);
    host(&fixture).add_window(APP_B, win(2), &[21]);
    fixture.handle.launch_app(APP_A).expect("launch");
    fixture.handle.launch_app(APP_B).expect("launch B");
    settle_known(&fixture.handle, std::time::Instant::now() + WAIT);
    let _ = wait_applied_pair(&fixture, "1001_1", "1002_2");
    while fixture.applied_rx.try_recv().is_ok() {}
    // Skip display 1 first (unhomable row, still present): parked, never
    // released, no writes into it.
    let gap = topology::build_snapshot(
        &[
            ns(1, "uuid-1", 0.0, 0.0, 1440.0, 900.0),
            ns(2, "uuid-2", 1440.0, 0.0, 1440.0, 900.0),
        ],
        &[
            row(Some("gone-uuid"), &[11], Some(11)),
            row(Some("uuid-2"), &[21], Some(21)),
        ],
        Some(true),
    );
    let revision2 = topology_change_hosted(&fixture, "skip display 1", |handle| {
        handle.update_topology_with(gap, &user_space)
    });
    // Settlement fence proves every worker pass drained, so the single
    // drain below is exact — no fixed window.
    while let Ok(record) = fixture.applied_rx.try_recv() {
        // Generation-gated: only frames planned under the gap revision
        // count.
        if record.2 == "1001_1" && record.4 == revision2 {
            panic!("parked display takes no writes: {record:?}");
        }
    }
    assert!(
        !fixture
            .handle
            .log_snapshot()
            .iter()
            .any(|e| e.kind == "domain" && e.outcome == "retired"),
        "skip parks without release"
    );
    // Display 1 actually unplugged (absent from geometry and rows, so not
    // skipped): its parked domain releases normally; display 2 tiles on.
    let single = topology::build_snapshot(
        &[ns(2, "uuid-2", 0.0, 0.0, 1440.0, 900.0)],
        &[row(Some("uuid-2"), &[21], Some(21))],
        Some(true),
    );
    topology_change_hosted(&fixture, "unplug display 1", |handle| {
        handle.update_topology_with(single, &user_space)
    });
    // The parked app reports covering-but-homeless (unplugged display),
    // riding unknown so its stale hold stops fencing the inventory.
    scripted_change(&fixture, APP_A, "covering homeless report", |host| {
        host.set_windows(APP_A, vec![(win(1), vec![])]);
    });
    // The survivor's app-side frame moved meanwhile; its fresh report is
    // what actuates against the surviving display's new work area.
    scripted_change(&fixture, APP_B, "survivor re-report", |host| {
        host.set_window_rect(APP_B, 2, (0, 0, 100, 100));
    });
    let b = wait_applied(&fixture, "1002_2");
    assert!(
        within(b.3, (0, 0, 1440, 900)),
        "surviving display keeps tiling: {:?}",
        b.3
    );
    assert!(
        fixture
            .handle
            .log_snapshot()
            .iter()
            .any(|e| e.kind == "domain" && e.outcome == "topology-adopted"),
        "actually-removed display must converge its release"
    );
    let desired: Vec<String> = fixture
        .handle
        .last_desired_geometry()
        .iter()
        .map(|f| f.window.clone())
        .collect();
    assert_eq!(desired, vec!["1002_2".to_owned()]);
    shutdown_clean(&fixture);
}

#[test]
fn removed_display_retires_its_domains() {
    // Two displays tile; removing display 2 retires exactly its domain
    // while display 1 is undisturbed.
    let fixture = start(scoped_config());
    fixture
        .handle
        .update_topology_with(two_display_snapshot(), &user_space);
    let gen_a = fixture.handle.launch_app(APP_A).expect("launch");
    let gen_b = fixture.handle.launch_app(APP_B).expect("launch B");
    // Pin generations before the first revision fence below.
    let revision = fixture.handle.topology_revision().expect("revision");
    assert_eq!(
        fixture.handle.submit_scoped_observation(scoped_obs(
            APP_A,
            gen_a,
            10,
            vec![(win(1), vec![11])],
            None,
            revision
        )),
        SubmitOutcome::Accepted
    );
    assert_eq!(
        fixture.handle.submit_scoped_observation(scoped_obs(
            APP_B,
            gen_b,
            10,
            vec![(win(2), vec![21])],
            None,
            revision
        )),
        SubmitOutcome::Accepted
    );
    assert!(fixture.handle.flush(FLUSH));
    let (a0, _b0) = wait_applied_pair(&fixture, "1001_1", "1002_2");
    while fixture.applied_rx.try_recv().is_ok() {}
    // Display 2 unplugged: single display, single row.
    let single = topology::build_snapshot(
        &[ns(1, "uuid-1", 0.0, 0.0, 1440.0, 900.0)],
        &[row(Some("uuid-1"), &[11], Some(11))],
        Some(true),
    );
    let revision2 = fixture.handle.update_topology_with(single, &user_space);
    assert_eq!(
        fixture.handle.submit_scoped_observation(scoped_obs(
            APP_A,
            gen_a,
            20,
            // The surviving window's accepted frame is the app's retained
            // native fact on the single display, not its pre-write shape.
            vec![(win_at(1, a0.3.0, a0.3.1, a0.3.2, a0.3.3), vec![11])],
            None,
            revision2
        )),
        SubmitOutcome::Accepted
    );
    assert!(fixture.handle.flush(FLUSH));
    let a = wait_applied(&fixture, "1001_1");
    assert!(
        within(a.3, work_areas()[0]),
        "surviving display keeps tiling: {:?}",
        a.3
    );
    assert!(
        fixture
            .handle
            .log_snapshot()
            .iter()
            .any(|e| e.kind == "domain" && e.outcome == "topology-adopted"),
        "removed display must converge its removal"
    );
    let desired: Vec<String> = fixture
        .handle
        .last_desired_geometry()
        .iter()
        .map(|f| f.window.clone())
        .collect();
    assert_eq!(desired, vec!["1001_1".to_owned()]);
    shutdown_clean(&fixture);
}

#[test]
fn unknown_membership_never_adopts_current() {
    // Unknown (empty), sticky (multi-Space), and foreign-Space windows
    // never adopt the current domain even when their geometry sits inside
    // its work area; only the exactly-homed member actuates.
    let fixture = start(scoped_config());
    let revision = fixture
        .handle
        .update_topology_with(two_display_snapshot(), &user_space);
    let gen_a = fixture.handle.launch_app(APP_A).expect("launch");
    assert_eq!(
        fixture.handle.submit_scoped_observation(scoped_obs(
            APP_A,
            gen_a,
            10,
            vec![
                (win_at(1, 100, 100, 200, 200), vec![]),
                (win_at(2, 100, 100, 200, 200), vec![11, 21]),
                (win_at(3, 100, 100, 200, 200), vec![99]),
                (win_at(4, 100, 100, 200, 200), vec![11]),
            ],
            None,
            revision
        )),
        SubmitOutcome::Accepted
    );
    assert!(fixture.handle.flush(FLUSH));
    let applied = wait_applied(&fixture, "1001_4");
    assert_eq!(applied.2, "1001_4");
    assert!(
        fixture.applied_rx.try_recv().is_err(),
        "unhomed windows must never actuate"
    );
    let desired = fixture.handle.last_desired_geometry();
    assert_eq!(
        desired
            .iter()
            .map(|f| f.window.as_str())
            .collect::<Vec<_>>(),
        vec!["1001_4"]
    );
    shutdown_clean(&fixture);
}

#[test]
fn out_of_scope_config_and_unknown_focus_never_actuate() {
    // Ghostty in the allowlist fails validation before any thread exists.
    let bad = RuntimeConfig {
        allowed_bundles: vec!["com.mitchellh.ghostty".to_owned()],
        ..RuntimeConfig::default()
    };
    assert!(bad.validate().is_err());
    let own = RuntimeConfig {
        allowed_bundles: vec![tiler_macos::BUNDLE_ID.to_owned()],
        ..RuntimeConfig::default()
    };
    assert!(own.validate().is_err());
    // A named everyday scope (TextEdit/Calculator class) validates clean.
    let named = RuntimeConfig {
        allowed_bundles: vec![
            "com.apple.TextEdit".to_owned(),
            "com.apple.Calculator".to_owned(),
        ],
        ..RuntimeConfig::default()
    };
    assert!(named.validate().is_ok());

    // Background app-local focus never becomes global truth: the scoped
    // observation arrives unfocused, so input has no subject and the core
    // is never contacted for it.
    let fixture = start(scoped_config());
    let revision = fixture
        .handle
        .update_topology_with(two_display_snapshot(), &user_space);
    let gen_a = fixture.handle.launch_app(APP_A).expect("launch");
    let disagreeing = ScopedObservation {
        pid: APP_A,
        generation: gen_a,
        seq: 1,
        windows: vec![win(1)],
        focused_wid: Some(1),
        revision,
        // App-local claims focus, but frontmost + AX name another app.
        frontmost_pid: Some(9999),
        ax_focus: Some((9999, Some(1))),
        cg_owned: true,
        meta: vec![meta(1, &[11])],
        cg_complete: true,
        cg_owner_wids: vec![1],
    };
    assert_eq!(
        fixture.handle.submit_scoped_observation(disagreeing),
        SubmitOutcome::Accepted
    );
    assert!(fixture.handle.flush(FLUSH));
    let diagnostics = fixture.handle.diagnostics();
    assert!(
        diagnostics.stale_dropped >= 1,
        "focus disagreement must be counted: {diagnostics:?}"
    );
    shutdown_clean(&fixture);
}

#[test]
fn focus_dispatches_through_owner_slot_with_exact_target() {
    // Worker-published snapshot plus agreeing evidence promotes focus;
    // the input focus step then dispatches through the owning worker's
    // slot with the exact window target (never a foreign window). The
    // outbox row that named the command is controller-visible only until
    // the terminal owner completion retires it
    // (`retire_focus_request_exact`, world_dispatch.rs; called from the
    // focus-result handler in runtime_thread.rs), so a settled command
    // leaves no pending record.
    let fixture = start(scoped_config());
    fixture
        .handle
        .update_topology_with(two_display_snapshot(), &user_space);
    install(
        &fixture,
        APP_A,
        scripted(
            vec![
                win_at(1, 8, 8, 466, 884),
                win_at(2, 482, 8, 466, 884),
                win_at(3, 956, 8, 468, 884),
            ],
            vec![vec![11], vec![11], vec![11]],
            Some(1),
        ),
    );
    // Evidence BEFORE launch: the worker stamps it onto its startup
    // snapshot, promoting focus on first publish (a later evidence update
    // would arrive after the snapshot and withhold until the next one).
    fixture
        .handle
        .update_focus_evidence(agreeing_evidence(APP_A, 1));
    fixture.handle.launch_app(APP_A).expect("launch");
    assert!(fixture.handle.flush(FLUSH));
    // Sanity: the promoted focus lands in the desired plan first.
    wait_applied(&fixture, "1001_1");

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
    // The SAME owner dispatches the exact target window.
    let cmd = wait_focus(&fixture);
    assert_eq!((cmd.pid, cmd.wid), (APP_A, 2));
    assert_eq!(cmd.route, FocusRoute::Slps);
    assert_eq!(cmd.window, "1001_2");
    // Dispatch truth lands on the focus-result lane (never as arrival).
    wait_diagnostics(
        &fixture.handle,
        |d| {
            fixture
                .handle
                .log_snapshot()
                .iter()
                .any(|e| e.kind == "focus-result" && e.outcome == "applied")
                && d.completions.get("applied").copied().unwrap_or(0) >= 1
        },
        "focus dispatch truth",
    );
    // The terminal focus-result above retired the row that named the
    // command, so the outbox holds no pending record for a settled
    // dispatch. A live record here would mean a second, unretired command.
    let drained = fixture.handle.drain_focus_requests();
    assert!(
        drained.is_empty(),
        "a settled owner dispatch must retain no outbox record, got {drained:?}"
    );
    shutdown_clean(&fixture);
}

#[test]
fn worker_focus_withholds_without_evidence() {
    // A worker-published focused window with no main-thread evidence never
    // promotes: the adapter holds no observed focus, yet the operation row
    // still dispatches the closed current-focus marker and lets the core
    // decide (never an adapter-side refusal).
    let fixture = start(scoped_config());
    fixture
        .handle
        .update_topology_with(two_display_snapshot(), &user_space);
    install(
        &fixture,
        APP_A,
        scripted(vec![win(1)], vec![vec![11]], Some(1)),
    );
    fixture.handle.launch_app(APP_A).expect("launch");
    assert!(fixture.handle.flush(FLUSH));
    assert_eq!(
        fixture.handle.request_float_toggle(),
        SubmitOutcome::Accepted
    );
    assert!(fixture.handle.flush(FLUSH));
    let diagnostics = wait_diagnostics(
        &fixture.handle,
        |d| {
            d.input_forwarded >= 1
                && d.core_replies
                    .keys()
                    .any(|k| k.starts_with("toggle-float-"))
        },
        "withheld focus still dispatches the core-resolved toggle",
    );
    assert_eq!(
        diagnostics.input_refused_no_focus, 0,
        "no adapter-side observed-focus refusal remains: {diagnostics:?}"
    );
    shutdown_clean(&fixture);
}

#[test]
fn float_toggle_uses_existing_core_command() {
    let fixture = start(scoped_config());
    let revision = fixture
        .handle
        .update_topology_with(two_display_snapshot(), &user_space);
    let gen_a = fixture.handle.launch_app(APP_A).expect("launch");
    assert_eq!(
        fixture.handle.submit_scoped_observation(scoped_obs(
            APP_A,
            gen_a,
            1,
            vec![(win(1), vec![11])],
            Some(1),
            revision
        )),
        SubmitOutcome::Accepted
    );
    assert!(fixture.handle.flush(FLUSH));
    assert_eq!(
        fixture.handle.request_float_toggle(),
        SubmitOutcome::Accepted
    );
    assert!(fixture.handle.flush(FLUSH));
    let diagnostics = fixture.handle.diagnostics();
    let toggles: u64 = diagnostics
        .core_replies
        .iter()
        .filter(|(k, _)| k.starts_with("toggle-float"))
        .map(|(_, v)| v)
        .sum();
    assert_eq!(toggles, 1, "toggle must reach the core: {diagnostics:?}");

    // Exact float chord forwards through the input owner too.
    let flags = cg_flag_bits(ProbeModifier::Ctrl).0;
    let baseline = fixture.handle.diagnostics().input_forwarded;
    fixture
        .input_tx
        .send(RawKeyEvent {
            kind: TapKeyKind::KeyDown,
            flags,
            key_code: 0x06,
            tap_us: 0,
        })
        .expect("send float chord");
    wait_diagnostics(
        &fixture.handle,
        |d| d.input_forwarded > baseline,
        "float chord forwarded",
    );
    assert!(fixture.handle.flush(FLUSH));
    let diagnostics = fixture.handle.diagnostics();
    let toggles: u64 = diagnostics
        .core_replies
        .iter()
        .filter(|(k, _)| k.starts_with("toggle-float"))
        .map(|(_, v)| v)
        .sum();
    assert_eq!(
        toggles, 2,
        "chord toggle must reach the core: {diagnostics:?}"
    );
    assert_eq!(FocusRoute::default(), FocusRoute::Slps);
    shutdown_clean(&fixture);
}

fn wait_hooks_contain(fixture: &Fixture, wanted: &HookFrontmost, what: &str) {
    let deadline = std::time::Instant::now() + WAIT;
    let mut hooks = fixture.inner.hooks.lock().expect("mutex");
    loop {
        if hooks.iter().any(|seen| seen == wanted) {
            return;
        }
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        assert!(
            !remaining.is_zero(),
            "effect hook never carried {what}: {hooks:?}"
        );
        // Same-guard Condvar wait: the worker notifies on every bind, so
        // the wait ends on the causal event, never on a poll interval.
        hooks = fixture
            .inner
            .hooks_wake
            .wait_timeout(hooks, remaining)
            .expect("mutex")
            .0;
    }
}

#[test]
fn effect_hook_rebinds_frontmost_every_iteration() {
    // The worker rebinds its effect hook every multiplex iteration (not
    // just on topology drift): a frontmost update must reach the bound
    // hook with no display/Space change at all, so fences never act on a
    // stale-cached frontmost (and a cleared cell propagates too).
    let fixture = start(scoped_config());
    fixture
        .handle
        .update_topology_with(two_display_snapshot(), &user_space);
    install(
        &fixture,
        APP_A,
        scripted(vec![win(1)], vec![vec![11]], Some(1)),
    );
    fixture
        .handle
        .update_focus_evidence(agreeing_evidence(APP_A, 1));
    fixture.handle.launch_app(APP_A).expect("launch");
    assert!(fixture.handle.flush(FLUSH));
    wait_hooks_contain(&fixture, &Some((APP_A, None)), "initial frontmost");
    // New frontmost, nothing else changes: the hook must carry it without
    // any topology drift.
    fixture.handle.update_focus_evidence(FocusEvidence {
        frontmost_pid: Some(7777),
        frontmost_bundle: None,
        ax_focus: None,
    });
    wait_hooks_contain(&fixture, &Some((7777, None)), "refreshed frontmost");
    shutdown_clean(&fixture);
}

#[test]
fn frontmost_change_clears_and_repromotes_without_backend_change() {
    // A workspace frontmost change alone (no AX notification, no frames,
    // backend snapshot static) still re-resolves the global-focus verdict:
    // disagreement clears observed focus, and a later agreement re-promotes
    // it. The cleared row still dispatches with the execution-time subject
    // (the core decides; here its cursor is empty and the observed subject
    // is gone, so it refuses focus-unknown) instead of an adapter-side
    // refusal, and the re-promoted subject dispatches normally. Steady
    // frontmost never reasserts.
    let fixture = start(scoped_config());
    fixture
        .handle
        .update_topology_with(two_display_snapshot(), &user_space);
    install(
        &fixture,
        APP_A,
        scripted(
            vec![
                win_at(1, 8, 8, 466, 884),
                win_at(2, 482, 8, 466, 884),
                win_at(3, 956, 8, 468, 884),
            ],
            vec![vec![11], vec![11], vec![11]],
            Some(1),
        ),
    );
    fixture
        .handle
        .update_focus_evidence(agreeing_evidence(APP_A, 1));
    fixture.handle.launch_app(APP_A).expect("launch");
    assert!(fixture.handle.flush(FLUSH));
    wait_applied(&fixture, "1001_1");
    let baseline_published = fixture.handle.diagnostics().observations_published;

    // Frontmost moves elsewhere while the backend snapshot (and its AX
    // leg) stands still: the worker must republish and the engine must
    // clear, so the next focus chord has no subject.
    fixture.handle.update_focus_evidence(FocusEvidence {
        frontmost_pid: Some(9999),
        frontmost_bundle: None,
        ax_focus: Some((APP_A, Some(1))),
    });
    wait_diagnostics(
        &fixture.handle,
        |d| d.observations_published > baseline_published,
        "frontmost-change republish",
    );
    assert!(fixture.handle.flush(FLUSH));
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
    wait_diagnostics(
        &fixture.handle,
        |d| d.input_forwarded >= 1 && d.core_replies.keys().any(|k| k.starts_with("focus-")),
        "cleared focus still dispatches and the core replies",
    );
    assert_eq!(
        fixture.handle.diagnostics().input_refused_no_focus,
        0,
        "no adapter-side observed-focus refusal remains"
    );

    // Agreement returns: republish once more and the subject re-promotes;
    // the next chord still dispatches with the execution-time subject (no
    // adapter-side gate, exact target resolved core-side).
    let republished = fixture.handle.diagnostics().observations_published;
    fixture
        .handle
        .update_focus_evidence(agreeing_evidence(APP_A, 1));
    wait_diagnostics(
        &fixture.handle,
        |d| d.observations_published > republished,
        "agreement republish",
    );
    assert!(fixture.handle.flush(FLUSH));
    fixture
        .input_tx
        .send(RawKeyEvent {
            kind: TapKeyKind::KeyDown,
            flags,
            key_code: 0x04,
            tap_us: 0,
        })
        .expect("send focus chord");
    let diagnostics = wait_diagnostics(
        &fixture.handle,
        |d| d.input_forwarded >= 2 && d.core_replies.values().sum::<u64>() >= 2,
        "re-promoted subject dispatches",
    );
    assert_eq!(
        diagnostics.input_refused_no_focus, 0,
        "no adapter-side observed-focus refusal remains"
    );

    // Steady frontmost never reasserts: no further republish while nothing
    // changes. The settlement fence proves the worker drained every pass,
    // so the count below is the worker-proven total — no fixed window.
    assert!(fixture.handle.flush(FLUSH));
    let settled = fixture.handle.diagnostics().observations_published;
    settle_known(&fixture.handle, std::time::Instant::now() + WAIT);
    assert_eq!(
        fixture.handle.diagnostics().observations_published,
        settled,
        "no busy reassertion on steady frontmost"
    );
    shutdown_clean(&fixture);
}

// -- Select-only product arming --------------------------------------------------

/// Product tap table for select tests: the basic chords plus the 18 armed
/// selects under Authentic/Ctrl.
fn select_product_bindings() -> Vec<tiler_macos::runtime::TileBinding> {
    let mut catalogue = tiler_macos::native_input::tile_catalogue();
    catalogue.extend(tiler_macos::workspace_select::bindings());
    tiler_macos::input_policy::effective_bindings(
        tiler_macos::input_policy::InputPreset::Authentic,
        ProbeModifier::Ctrl,
        &catalogue,
    )
}

fn select_config(bindings: Vec<tiler_macos::runtime::TileBinding>) -> RuntimeConfig {
    RuntimeConfig {
        topology_mode: TopologyMode::Native,
        tile_bindings: Some(bindings),
        ..RuntimeConfig::default()
    }
}

/// One display with two user Spaces, 11 current (12 empty): the arrival
/// target for the no-focus select legs below.
fn two_space_snapshot() -> topology::TopologySnapshot {
    topology::build_snapshot(
        &[ns(1, "uuid-1", 0.0, 0.0, 1440.0, 900.0)],
        &[row(Some("uuid-1"), &[11, 12], Some(11))],
        Some(true),
    )
}

fn send_select_chord(
    fixture: &Fixture,
    bindings: &[tiler_macos::runtime::TileBinding],
    action: tiler_macos::runtime::InputSemanticAction,
) {
    let binding = bindings
        .iter()
        .find(|b| b.action == action)
        .expect("select chord armed");
    let flags = tiler_macos::workspace_input::effective_flags_for(ProbeModifier::Ctrl, binding);
    fixture
        .input_tx
        .send(RawKeyEvent {
            kind: TapKeyKind::KeyDown,
            flags,
            key_code: binding.key_code,
            tap_us: 0,
        })
        .expect("send select chord");
}

fn log_has(handle: &RuntimeHandle, kind: &str, outcome: &str) -> bool {
    handle
        .log_snapshot()
        .iter()
        .any(|e| e.kind == kind && e.outcome == outcome)
}

#[test]
fn select_enqueues_without_focus_and_serializes_concurrent_presses() {
    // No apps, no observations, no focused window anywhere: an armed
    // numbered select still enqueues for the main-thread drain (empty
    // Spaces navigate) via the planner-owned core route; a second press
    // while the first claim is queued enqueues behind it in FIFO order
    // (never refuses busy, never replaces, never replays).
    use tiler_macos::runtime::InputSemanticAction as Action;
    let bindings = select_product_bindings();
    assert_eq!(bindings.len(), 55, "36 basic + 19 armed selects");
    let fixture = start(select_config(bindings.clone()));
    fixture
        .handle
        .update_topology_with(two_space_snapshot(), &user_space);
    send_select_chord(&fixture, &bindings, Action::WorkspaceSelect { index: 2 });
    wait_diagnostics(
        &fixture.handle,
        |d| d.input_select_enqueued == 1,
        "no-focus select enqueued",
    );
    assert!(fixture.handle.flush(FLUSH));
    let diagnostics = fixture.handle.diagnostics();
    assert_eq!(
        diagnostics.input_forwarded, 0,
        "selects ride the planner-owned lane, not the forwarded core route"
    );
    assert_eq!(diagnostics.input_select_refused, 0);
    assert!(log_has(&fixture.handle, "input", "select-enqueued"));
    // Concurrent press while the first claim is queued: enqueues behind
    // it FIFO, first claim kept at the front.
    send_select_chord(
        &fixture,
        &bindings,
        Action::WorkspaceRelative { prev: false },
    );
    wait_diagnostics(
        &fixture.handle,
        |d| d.input_select_enqueued == 2,
        "concurrent select queues FIFO",
    );
    assert!(fixture.handle.flush(FLUSH));
    let diagnostics = fixture.handle.diagnostics();
    assert_eq!(diagnostics.input_select_enqueued, 2, "both presses enqueue");
    assert_eq!(
        diagnostics.input_select_refused, 0,
        "no busy admission loss"
    );
    assert_eq!(diagnostics.input_forwarded, 0);
    assert!(log_has(&fixture.handle, "input", "select-enqueued"));
    shutdown_clean(&fixture);
}

#[test]
fn unarmed_workspace_rows_refuse_without_dispatch() {
    // Test-only over-arming (the product never arms these): relative send
    // and output send still refuse engine-side with their honest tokens
    // and never enqueue - the engine is the backstop. Trailing select-0
    // and send-0 follow are armed in product and dispatch (covered by the
    // send-claim test below for sends and the select unit lanes for
    // select-0), so they stay out of this unarmed set. Numbered sends
    // 0..9 follow plus 1..9 stay are armed in
    // product and dispatch (covered by the send-claim test below). No
    // planner dispatch runs for the unsupported rows: no claim enqueues,
    // no world command is forwarded.
    use tiler_macos::runtime::InputDirection;
    use tiler_macos::runtime::InputSemanticAction as Action;
    let mut bindings = select_product_bindings();
    bindings.extend(
        tiler_macos::workspace_input::workspace_catalogue()
            .into_iter()
            .filter(|row| matches!(row.id, "send-prev-h" | "send-output-left"))
            .filter_map(|row| row.binding()),
    );
    // Product arms numbered send-follow 0..9 (not over-armed here).
    assert_eq!(tiler_macos::workspace_send::bindings().len(), 10);
    let fixture = start(select_config(bindings.clone()));
    fixture
        .handle
        .update_topology_with(two_space_snapshot(), &user_space);
    for action in [
        Action::WorkspaceSendRelative {
            prev: true,
            follow: true,
        },
        Action::WorkspaceOutput {
            direction: InputDirection::Left,
            follow: true,
        },
    ] {
        send_select_chord(&fixture, &bindings, action.clone());
    }
    // Stay rows are bindable-unbound (no chord): trailing stay-0 refuses
    // via direct submit (numbered stays 1..9 are armed and dispatch, so
    // they stay out of this unarmed set).
    assert_eq!(
        fixture.handle.submit_input_action(Action::WorkspaceSend {
            index: 0,
            follow: false
        }),
        SubmitOutcome::Accepted
    );
    wait_diagnostics(
        &fixture.handle,
        |d| {
            d.input_refused_unsupported == 3
                && log_has(
                    &fixture.handle,
                    "input",
                    "refused-workspace-send-unsupported",
                )
                && log_has(
                    &fixture.handle,
                    "input",
                    "refused-workspace-output-unsupported",
                )
        },
        "unsupported sends refuse",
    );
    assert!(fixture.handle.flush(FLUSH));
    let diagnostics = fixture.handle.diagnostics();
    assert_eq!(
        diagnostics.input_select_enqueued, 0,
        "unarmed rows never enqueue"
    );
    assert_eq!(diagnostics.input_forwarded, 0);
    assert_eq!(diagnostics.input_select_refused, 0);
    assert!(
        !log_has(&fixture.handle, "input", "send-enqueued"),
        "no send claim enqueues"
    );
    assert!(
        !log_has(&fixture.handle, "input", "select-enqueued"),
        "no select claim enqueues"
    );
    assert!(
        !log_has(&fixture.handle, "core-reply", "send-accepted")
            && !log_has(&fixture.handle, "core-reply", "send-consumed"),
        "no planner send dispatch for unsupported sends"
    );
    shutdown_clean(&fixture);
}

#[test]
fn numbered_send_hotkey_claim_settles_transfer_end_to_end() {
    // Producer-shaped pathway with no live touch: the armed Ctrl+Shift+2
    // hotkey admits engine-side (managed subject, lifetime, source, plus
    // the reply-bound target plan and operation identity), claims for the
    // main-thread drain, and the reported outcome stages transfer feedback
    // for the next world report — so the core settles the retained
    // transfer. The dedicated effect owner proves the same pins over
    // injected readers (see `workspace_send_live_tests`); here the engine
    // half plus the feedback half run through the real runtime.
    use tiler_core::world_report::FrameSetter;
    use tiler_macos::runtime::InputSemanticAction as Action;
    let mut bindings = select_product_bindings();
    bindings.extend(tiler_macos::workspace_send::bindings());
    assert_eq!(bindings.len(), 65, "36 basic + 19 selects + 10 sends");
    let fixture = start(select_config(bindings.clone()));
    let revision = fixture
        .handle
        .update_topology_with(two_space_snapshot(), &user_space);
    let gen_a = fixture.handle.launch_app(APP_A).expect("launch");
    assert_eq!(
        fixture.handle.submit_scoped_observation(scoped_obs(
            APP_A,
            gen_a,
            1,
            vec![(win_at(1, 100, 100, 200, 200), vec![11])],
            Some(1),
            revision
        )),
        SubmitOutcome::Accepted
    );
    assert!(fixture.handle.flush(FLUSH));
    send_select_chord(
        &fixture,
        &bindings,
        Action::WorkspaceSend {
            index: 2,
            follow: true,
        },
    );
    wait_diagnostics(
        &fixture.handle,
        |d| d.input_select_enqueued == 1,
        "armed send enqueued",
    );
    assert!(fixture.handle.flush(FLUSH));
    assert!(log_has(&fixture.handle, "input", "send-enqueued"));
    let claimed = fixture.handle.claim_select_for_drain().expect("send claim");
    assert_eq!(
        claimed.action,
        Action::WorkspaceSend {
            index: 2,
            follow: true
        }
    );
    assert_eq!(claimed.send_subject.as_deref(), Some("1001_1"));
    assert_eq!(claimed.send_generation, Some(gen_a));
    assert_eq!(claimed.topology_revision, Some(revision));
    assert_eq!(
        claimed.expected_sid,
        claimed
            .select_native_binding
            .as_deref()
            .and_then(|binding| binding.strip_prefix("space-")?.parse::<u64>().ok()),
        "send target SID rides the reply binding, never an input-ordinal pin"
    );
    assert!(claimed.expected_sid.is_some(), "target SID bound");
    assert!(claimed.send_source.is_some(), "source domain pinned");
    assert!(
        claimed.select_target_output.is_some() && claimed.select_target_workspace.is_some(),
        "reply plan binds the retained transfer target"
    );
    let op = claimed.operation_id.clone().expect("bound operation id");
    let baseline = claimed.select_baseline;
    let follow_view = claimed.send_follow_view_operation.clone();
    fixture.handle.release_select_after_drain();
    // Offline no-touch pathway: no native write fired, so the raw setter is
    // `Refused` with no reads (holds without actuation — never a verdict).
    fixture.handle.report_send_outcome(
        &op,
        claimed.select_target_output.as_deref(),
        FrameSetter::Refused,
        None,
        None,
        None,
        None,
        baseline,
        follow_view.as_deref(),
    );
    assert!(fixture.handle.flush(FLUSH));
    assert!(
        fixture
            .handle
            .log_snapshot()
            .iter()
            .any(|e| e.kind == "feedback" && e.outcome == "staged"),
        "send outcome must stage transfer feedback"
    );
    shutdown_clean(&fixture);
}

#[test]
fn select_refuses_without_published_topology() {
    use tiler_macos::runtime::InputSemanticAction as Action;
    let bindings = select_product_bindings();
    let fixture = start(select_config(bindings.clone()));
    // No topology published: refuse instead of resolving against nothing.
    send_select_chord(&fixture, &bindings, Action::WorkspaceSelect { index: 2 });
    wait_diagnostics(
        &fixture.handle,
        |d| {
            d.input_select_refused == 1
                && log_has(&fixture.handle, "input", "refused-select-no-topology")
        },
        "select without topology refused",
    );
    assert!(fixture.handle.flush(FLUSH));
    assert_eq!(fixture.handle.diagnostics().input_select_enqueued, 0);
    shutdown_clean(&fixture);
}

#[test]
fn arrival_on_empty_space_retains_hidden_layout_without_writes() {
    // Display 1 knows Spaces 11+12; one window tiles on 11. Simulating the
    // post-select arrival (current flips to the empty 12): the hidden
    // window takes no frames and no focus, its session survives, and
    // switching back resumes the exact layout — selection stays usable
    // after arrival on an empty target Space.
    let fixture = start(scoped_config());
    let revision = fixture
        .handle
        .update_topology_with(two_space_snapshot(), &user_space);
    let gen_a = fixture.handle.launch_app(APP_A).expect("launch");
    assert_eq!(
        fixture.handle.submit_scoped_observation(scoped_obs(
            APP_A,
            gen_a,
            10,
            vec![(win(1), vec![11])],
            None,
            revision
        )),
        SubmitOutcome::Accepted
    );
    assert!(fixture.handle.flush(FLUSH));
    let first = wait_applied(&fixture, "1001_1");
    while fixture.applied_rx.try_recv().is_ok() {}
    // Arrival: current flips to the empty 12; the window stays homed on
    // hidden 11 and is simply absent from the current view.
    let mut arrived = two_space_snapshot();
    arrived.rows[0].current = Some(12);
    arrived.revision =
        topology::fingerprint_snapshot(&arrived.displays, &arrived.rows, arrived.separate_spaces);
    let revision = fixture.handle.update_topology_with(arrived, &user_space);
    assert_eq!(
        fixture.handle.submit_scoped_observation(scoped_obs(
            APP_A,
            gen_a,
            11,
            // The hidden window keeps the frame its setter left: no writes
            // and no geometry churn while absent from the current view.
            vec![(
                win_at(1, first.3.0, first.3.1, first.3.2, first.3.3),
                vec![11]
            )],
            None,
            revision
        )),
        SubmitOutcome::Accepted
    );
    assert!(fixture.handle.flush(FLUSH));
    assert!(
        fixture
            .applied_rx
            .recv_timeout(Duration::from_millis(300))
            .is_err(),
        "hidden window takes no writes on the empty arrival Space"
    );
    // Return trip: the retained layout resumes exactly.
    let mut back = two_space_snapshot();
    back.rows[0].current = Some(11);
    back.revision =
        topology::fingerprint_snapshot(&back.displays, &back.rows, back.separate_spaces);
    let revision = fixture.handle.update_topology_with(back, &user_space);
    assert_eq!(
        fixture.handle.submit_scoped_observation(scoped_obs(
            APP_A,
            gen_a,
            12,
            vec![(
                win_at(1, first.3.0, first.3.1, first.3.2, first.3.3),
                vec![11]
            )],
            None,
            revision
        )),
        SubmitOutcome::Accepted
    );
    assert!(fixture.handle.flush(FLUSH));
    let resumed = wait_applied_to(&fixture, "1001_1", first.3, "return trip");
    assert_eq!(
        resumed.3, first.3,
        "hidden session survives the empty arrival"
    );
    shutdown_clean(&fixture);
}

#[test]
fn hidden_space_roundtrip_preserves_per_window_slots_across_blind_interval() {
    // Producer-shaped native full-world Space roundtrip (live 2026-10-18
    // leg r4): three app-A windows plus one helper tile on Space 11 with
    // the helper focused; outward arrival on the empty Space 12 blinds
    // live AX for the hidden apps (successful but EMPTY snapshots — live
    // published/applied count=0 with zero observation failures); a new
    // helper admitted on 12 while it is current; return to 11 with AX
    // re-listing the Space-11 windows in reverse enumeration order. The
    // retained per-Space layout must resume per window identity — the
    // live 3684<->3686 slot rotation with 3685 fixed is the fresh-reseed
    // fingerprint and must not recur.
    //
    // Oracles are causal, never settle-sleeps: the settled oracle is the
    // core's exact desired plan (`last_desired_geometry`, written
    // synchronously on the engine thread, so one flush fences it); the
    // hidden legs are pinned by the retained-occupancy control query
    // (strict FIFO with observations) plus the cumulative `frames_emitted`
    // counter (zero hidden dispatches); the return leg collects every
    // applied record under the file's usual WAIT deadline and forbids any
    // intermediate reassignment.
    let fixture = start_hosted(scoped_config());
    fixture
        .handle
        .update_topology_with(two_space_snapshot(), &user_space);
    host(&fixture).add_window(APP_A, win(1), &[11]);
    host(&fixture).add_window(APP_A, win(2), &[11]);
    host(&fixture).add_window(APP_A, win(3), &[11]);
    host(&fixture).add_window(APP_B, win(1), &[11]);
    // The helper is focused throughout: owner-local selected read plus the
    // main thread's frontmost leg.
    host(&fixture).set_focus(APP_B, Some(1));
    fixture.handle.update_focus_evidence(FocusEvidence {
        frontmost_pid: Some(APP_B),
        frontmost_bundle: None,
        ax_focus: Some((APP_B, Some(1))),
    });
    fixture.handle.launch_app(APP_A).expect("launch A");
    fixture.handle.launch_app(APP_B).expect("launch B");
    settle_known(&fixture.handle, std::time::Instant::now() + WAIT);
    // Settled oracle: the core's exact desired plan, fenced by the settle
    // above (the plan is written synchronously on the engine thread).
    let mut settled: BTreeMap<String, (i32, i32, i32, i32)> = BTreeMap::new();
    for row in fixture.handle.last_desired_geometry() {
        settled.insert(row.window.clone(), (row.x, row.y, row.w, row.h));
    }
    assert_eq!(
        settled.keys().cloned().collect::<Vec<_>>(),
        vec!["1001_1", "1001_2", "1001_3", "1002_1"],
        "settled plan must tile exactly the four admitted windows"
    );
    // Converged readback: every owner's paired post-write read retained
    // the host's actual tiled frames, exactly like a live readback.
    assert_eq!(
        host(&fixture).actual_geometry(),
        settled,
        "owner readback must retain the settled native frames"
    );
    // No drain needed here: pre-return leftovers all carry settled rects,
    // and the return collector below attributes records by per-app command
    // id, so stragglers can neither false-fail nor satisfy convergence.
    // Outward arrival on the empty 12: blind (empty-member) snapshots for
    // the hidden apps, twice, mirroring the live repeated empties.
    let mut arrived = two_space_snapshot();
    arrived.rows[0].current = Some(12);
    arrived.revision =
        topology::fingerprint_snapshot(&arrived.displays, &arrived.rows, arrived.separate_spaces);
    let revision = topology_change_hosted(&fixture, "arrive on 12", |handle| {
        handle.update_topology_with(arrived, &user_space)
    });
    let emitted_before = fixture.handle.diagnostics().frames_emitted;
    // Blind AX: the hidden apps report successful but EMPTY reads. The
    // second logical round is an equal poll, which must deduplicate.
    scripted_change(&fixture, APP_A, "blind A", |host| {
        host.set_windows(APP_A, Vec::new());
    });
    scripted_change(&fixture, APP_B, "blind B", |host| {
        host.set_windows(APP_B, Vec::new());
    });
    host(&fixture).bump(APP_A);
    host(&fixture).bump(APP_B);
    settle_known(&fixture.handle, std::time::Instant::now() + WAIT);
    // Hidden legs dispatch nothing: non-current rows are filtered before
    // emission, so the cumulative counter must not advance.
    assert_eq!(
        fixture.handle.diagnostics().frames_emitted,
        emitted_before,
        "hidden snapshots must dispatch no frames"
    );
    // Retained membership must survive the blind interval: the occupancy
    // control query is strict FIFO with observations, so it reflects every
    // blind submit above.
    let occupied = fixture
        .handle
        .query_workspace_occupancy(WAIT)
        .expect("occupancy query must answer");
    let hidden = occupied
        .domains
        .iter()
        .find(|d| !d.current && d.members.contains(&(1001, 1)))
        .expect("Space-11 homing must survive the blind interval")
        .members
        .clone();
    assert_eq!(
        hidden,
        vec![(1001, 1), (1001, 2), (1001, 3), (1002, 1)],
        "blind snapshots must preserve every hidden member"
    );
    // Independent domain: a new helper admitted on the current 12 tiles
    // there without touching the hidden Space-11 layout.
    host(&fixture).add_window(APP_C, win(1), &[12]);
    let emitted_before = fixture.handle.diagnostics().frames_emitted;
    let mark = log_mark(&fixture.handle);
    fixture.handle.launch_app(APP_C).expect("launch C");
    settle_known(&fixture.handle, std::time::Instant::now() + WAIT);
    wait_owner_admitted(&fixture.handle, APP_C, mark, "launch C");
    // Whole-report hold: the blind apps fence every scope, so the
    // helper admitted here takes no writes either.
    while let Ok(record) = fixture.applied_rx.try_recv() {
        if record.4 == revision {
            panic!("blind-interval admission takes no writes: {record:?}");
        }
    }
    // No frames this leg, so no hidden Space-11 row actuates either.
    assert_eq!(
        fixture.handle.diagnostics().frames_emitted,
        emitted_before,
        "held admission on 12 must dispatch no frames"
    );
    // Retained occupancy still homes every hidden Space-11 member.
    let occupied = fixture
        .handle
        .query_workspace_occupancy(WAIT)
        .expect("occupancy query must answer");
    let hidden = occupied
        .domains
        .iter()
        .find(|d| !d.current && d.members.contains(&(1001, 1)))
        .expect("Space-11 homing must survive the 12 admission")
        .members
        .clone();
    assert_eq!(
        hidden,
        vec![(1001, 1), (1001, 2), (1001, 3), (1002, 1)],
        "admission on 12 must preserve every hidden member"
    );
    // While blind, the hidden apps' own frames drift. On return their
    // fresh reports list the Space-11 windows in reverse enumeration
    // order with those stale shapes, so per-window identity is re-proved
    // by the applied frames instead of a redundant-skip shortcut.
    scripted_change(&fixture, APP_A, "restore hidden A", |host| {
        host.set_windows(
            APP_A,
            vec![(win(3), vec![11]), (win(2), vec![11]), (win(1), vec![11])],
        );
    });
    scripted_change(&fixture, APP_B, "restore hidden B", |host| {
        host.set_focus(APP_B, Some(1));
        host.set_windows(APP_B, vec![(win(1), vec![11])]);
    });
    // Return trip to 11: AX re-lists the Space-11 windows in reverse
    // enumeration order (the live re-listing order hypothesis behind the
    // outer-swap fingerprint); the helper on 12 goes blind in turn.
    // True focus is unchanged throughout: no focus commands are sent.
    //
    // Record attribution: per-app command ids rise monotonically at
    // dispatch, so the best-effort drain below snapshots the pre-return
    // high-water mark per app; only records above their app's mark count
    // as return-leg evidence. Older settled-rect stragglers can neither
    // false-fail nor satisfy convergence. (Completeness of this drain is
    // not load-bearing: any straggler it misses still carries a settled
    // rect, and convergence requires post-mark evidence per window.)
    let mut watermarks: BTreeMap<u32, u64> = BTreeMap::new();
    while let Ok(record) = fixture.applied_rx.try_recv() {
        watermarks
            .entry(record.0)
            .and_modify(|mark| *mark = (*mark).max(record.1))
            .or_insert(record.1);
    }
    let mut back = two_space_snapshot();
    back.rows[0].current = Some(11);
    back.revision =
        topology::fingerprint_snapshot(&back.displays, &back.rows, back.separate_spaces);
    let emitted_before = fixture.handle.diagnostics().frames_emitted;
    topology_change_hosted(&fixture, "return to 11", |handle| {
        handle.update_topology_with(back, &user_space)
    });
    // The return leg must dispatch (guards vacuity-by-straggler: without
    // fresh dispatches the collector below could converge on pre-return
    // records alone).
    let emitted_after = fixture.handle.diagnostics().frames_emitted;
    assert!(
        emitted_after > emitted_before,
        "return observations must dispatch the resumed layout"
    );
    // Collect every applied record until each settled window has
    // post-watermark evidence (WAIT-deadline recv loop, the same idiom as
    // `wait_applied_to` — except nothing is skipped: convergence counts
    // any post-mark record per window, and every record is retained, so a
    // permuted frame fails the identity check below instead of being
    // silently passed over while waiting for the right rect).
    let deadline = std::time::Instant::now() + WAIT;
    let mut returned: Vec<AppliedRecord> = Vec::new();
    let mut converged: BTreeSet<String> = BTreeSet::new();
    while converged.len() < settled.len() {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        assert!(
            !remaining.is_zero(),
            "return trip never actuated the settled windows (converged {converged:?}, collected {returned:?}, settled {settled:?})"
        );
        match fixture.applied_rx.recv_timeout(remaining) {
            Ok(record) => {
                let fresh = record.1 > watermarks.get(&record.0).copied().unwrap_or(0);
                if fresh {
                    converged.insert(record.2.clone());
                }
                returned.push(record);
            }
            Err(_) => panic!(
                "return trip never actuated the settled windows (converged {converged:?}, collected {returned:?}, settled {settled:?})"
            ),
        }
    }
    // Best-effort tail drain: records already delivered behind the
    // convergence point are evidence too.
    while let Ok(record) = fixture.applied_rx.try_recv() {
        returned.push(record);
    }
    // Non-vacuity: exactly the four settled windows wrote — no more, no
    // fewer (convergence above already implies coverage; this forbids
    // strays such as a helper rewrite).
    let wrote: BTreeSet<String> = returned.iter().map(|record| record.2.clone()).collect();
    assert_eq!(
        wrote,
        settled.keys().cloned().collect::<BTreeSet<_>>(),
        "return trip must write exactly the settled windows (collected {returned:?})"
    );
    // Identity stability: every return-leg frame carries its settled
    // rect — any slot reassignment, intermediate or final, fails here.
    // The hidden apps' frames drifted while blind, so the resumed layout
    // rewrites every window (no redundant-skip shortcut can vacate the
    // walk). The invariant under test is identity stability.
    let mut mismatched: Vec<String> = Vec::new();
    for record in &returned {
        let expected = &settled[&record.2];
        if &record.3 != expected {
            mismatched.push(format!(
                "{w}: wrote {rect:?}, settled {expected:?}",
                w = record.2,
                rect = record.3
            ));
        }
    }
    assert!(
        mismatched.is_empty(),
        "return trip must never reassign window->slot identities: {mismatched:?} (settled {settled:?})"
    );
    shutdown_clean(&fixture);
}

#[test]
fn blind_hidden_observation_keeps_current_loss_authoritative_and_drops_retired_homing() {
    // Fences around blind-hidden preservation (see
    // `handle_scoped_observation`): an empty snapshot of a CURRENT domain
    // stays authoritative loss, and homing to a retired Space is dropped
    // instead of preserved. Oracles are causal throughout:
    // engine-flush-fenced submits plus the strict-FIFO occupancy control
    // query; no applied frames and no sleeps anywhere in this test.
    let fixture = start(scoped_config());
    let revision = fixture
        .handle
        .update_topology_with(two_space_snapshot(), &user_space);
    let gen_a = fixture.handle.launch_app(APP_A).expect("launch A");
    let occupied = || {
        fixture
            .handle
            .query_workspace_occupancy(WAIT)
            .expect("occupancy query must answer")
    };
    let lists = |report: &tiler_macos::runtime::WorkspaceOccupancyReport, member: (u32, u32)| {
        report.domains.iter().any(|d| d.members.contains(&member))
    };
    assert_eq!(
        fixture.handle.submit_scoped_observation(scoped_obs(
            APP_A,
            gen_a,
            10,
            vec![(win(1), vec![11])],
            None,
            revision
        )),
        SubmitOutcome::Accepted
    );
    assert!(fixture.handle.flush(FLUSH));
    assert!(lists(&occupied(), (1001, 1)), "setup must home the window");
    // Current-empty stays authoritative: the emptied current Space
    // converges to empty.
    assert_eq!(
        fixture.handle.submit_scoped_observation(scoped_obs(
            APP_A,
            gen_a,
            11,
            vec![],
            None,
            revision
        )),
        SubmitOutcome::Accepted
    );
    assert!(fixture.handle.flush(FLUSH));
    assert!(
        !lists(&occupied(), (1001, 1)),
        "emptied current Space must converge to empty"
    );
    // Hide the window on 12, then blind it: preservation holds while the
    // domain is still known.
    let mut out = two_space_snapshot();
    out.rows[0].current = Some(12);
    out.revision = topology::fingerprint_snapshot(&out.displays, &out.rows, out.separate_spaces);
    let revision = fixture.handle.update_topology_with(out, &user_space);
    assert_eq!(
        fixture.handle.submit_scoped_observation(scoped_obs(
            APP_A,
            gen_a,
            12,
            vec![(win(1), vec![12])],
            None,
            revision
        )),
        SubmitOutcome::Accepted
    );
    assert!(fixture.handle.flush(FLUSH));
    assert!(
        lists(&occupied(), (1001, 1)),
        "re-admission on 12 must home the window"
    );
    let mut back = two_space_snapshot();
    back.rows[0].current = Some(11);
    back.revision =
        topology::fingerprint_snapshot(&back.displays, &back.rows, back.separate_spaces);
    let revision = fixture.handle.update_topology_with(back, &user_space);
    assert_eq!(
        fixture.handle.submit_scoped_observation(scoped_obs(
            APP_A,
            gen_a,
            13,
            vec![],
            None,
            revision
        )),
        SubmitOutcome::Accepted
    );
    assert!(fixture.handle.flush(FLUSH));
    let domain = occupied()
        .domains
        .into_iter()
        .find(|d| d.members.contains(&(1001, 1)))
        .expect("hidden homing must survive while the Space is known");
    assert!(
        !domain.current,
        "the surviving homing must be the hidden domain"
    );
    // Retire 12: preservation must not resurrect homing to a dead Space.
    let mut retired = two_space_snapshot();
    retired.rows[0].spaces = vec![11];
    retired.rows[0].current = Some(11);
    retired.revision =
        topology::fingerprint_snapshot(&retired.displays, &retired.rows, retired.separate_spaces);
    let revision = fixture.handle.update_topology_with(retired, &user_space);
    assert_eq!(
        fixture.handle.submit_scoped_observation(scoped_obs(
            APP_A,
            gen_a,
            14,
            vec![],
            None,
            revision
        )),
        SubmitOutcome::Accepted
    );
    assert!(fixture.handle.flush(FLUSH));
    assert!(
        !lists(&occupied(), (1001, 1)),
        "retired Space homing must drop"
    );
    shutdown_clean(&fixture);
}

#[test]
fn select_claim_release_discard_protocol() {
    // The claim slot serializes the tap/engine/main handoff offline: an
    // empty slot claims/drops nothing; a claim takes the pending action
    // and blocks a second claim while held (concurrent presses refuse
    // busy); release frees the claim with nothing left pending; discard
    // drops a fresh pending without dispatch and never touches a drain
    // in progress. No live tap, no Spaces, no desktop effect.
    use tiler_macos::runtime::InputSemanticAction as Action;
    let bindings = select_product_bindings();
    let fixture = start(select_config(bindings.clone()));
    assert!(fixture.handle.claim_select_for_drain().is_none());
    assert!(!fixture.handle.discard_select_pending());
    fixture
        .handle
        .update_topology_with(two_space_snapshot(), &user_space);
    send_select_chord(&fixture, &bindings, Action::WorkspaceSelect { index: 2 });
    wait_diagnostics(
        &fixture.handle,
        |d| d.input_select_enqueued == 1,
        "select enqueued for claim",
    );
    assert!(fixture.handle.flush(FLUSH));
    let claimed = fixture
        .handle
        .claim_select_for_drain()
        .expect("pending claim");
    assert_eq!(claimed.action, Action::WorkspaceSelect { index: 2 });
    // Ordinary taps bind no pre-reply SID: targeting resolves core-side
    // and the command carries no output (cursor/focus resolves it).
    assert_eq!(
        claimed.expected_sid, None,
        "numbered tap binds no admission SID"
    );
    assert_eq!(claimed.ui_generation, 0);
    assert_eq!(
        claimed.topology_revision, None,
        "numbered tap pins no revision; the drain fences nothing pre-reply"
    );
    assert_eq!(
        claimed.operation_id.as_deref(),
        Some("op-1"),
        "claim binds the world operation identity for drain feedback"
    );
    // The accepted reply binds the plan: retained logical target plus the
    // live native binding with the observation-time baseline.
    assert_eq!(
        claimed.select_target_output.as_deref(),
        Some("macos-display-1")
    );
    assert_eq!(
        claimed.select_native_binding.as_deref(),
        Some("space-12"),
        "numbered tap actuates the live binding, never a pinned ordinal"
    );
    assert_eq!(
        claimed.select_baseline,
        Some(tiler_macos::runtime::SelectPhysical::Desktop(11))
    );
    assert!(fixture.handle.claim_select_for_drain().is_none());
    assert!(
        !fixture.handle.discard_select_pending(),
        "discard never touches a drain in progress"
    );
    fixture.handle.release_select_after_drain();
    assert!(fixture.handle.claim_select_for_drain().is_none());
    send_select_chord(&fixture, &bindings, Action::WorkspacePrevious);
    wait_diagnostics(
        &fixture.handle,
        |d| d.input_select_enqueued == 2,
        "second select enqueued",
    );
    assert!(fixture.handle.flush(FLUSH));
    assert!(fixture.handle.discard_select_pending());
    assert!(!fixture.handle.discard_select_pending());
    assert!(fixture.handle.claim_select_for_drain().is_none());
    shutdown_clean(&fixture);
}

#[test]
fn select_drain_and_discard_outcomes_stage_feedback_end_to_end() {
    // Proven drain/discard outcomes travel the full honest path from the
    // public handoff to a staged engine row: the drain reports its bound
    // operation outcome, a discard stages proven refusal for its bound
    // claim, and both land ring-observable as staged feedback for the
    // next world report — so the core settles the planner-owned view
    // target instead of retaining it. No live tap, no Spaces.
    use tiler_core::world_report::FrameSetter;
    use tiler_macos::runtime::InputSemanticAction as Action;
    let bindings = select_product_bindings();
    let fixture = start(select_config(bindings.clone()));
    fixture
        .handle
        .update_topology_with(two_space_snapshot(), &user_space);
    let staged_count = || {
        fixture
            .handle
            .log_snapshot()
            .iter()
            .filter(|e| e.kind == "feedback" && e.outcome == "staged")
            .count()
    };
    // Drain path: admitted select, claimed, released, outcome reported.
    // The chord travels the async input thread, so the diagnostics wait
    // (existing helper) proves engine admission before the flush barrier
    // fences the rest.
    send_select_chord(&fixture, &bindings, Action::WorkspaceSelect { index: 2 });
    wait_diagnostics(
        &fixture.handle,
        |d| d.input_select_enqueued == 1,
        "select enqueued for claim",
    );
    assert!(fixture.handle.flush(FLUSH));
    let claimed = fixture.handle.claim_select_for_drain().expect("claim");
    let op = claimed.operation_id.clone().expect("bound operation id");
    fixture.handle.release_select_after_drain();
    fixture.handle.report_select_attempt(
        &op,
        claimed.select_target_output.as_deref(),
        FrameSetter::Accepted,
        None,
        None,
        None,
        None,
        false,
    );
    assert!(fixture.handle.flush(FLUSH));
    assert_eq!(staged_count(), 1, "drain outcome must stage exactly once");
    // Discard path: a second pending claim dropped without dispatch still
    // stages its proven refusal (unbound claims stage nothing).
    send_select_chord(&fixture, &bindings, Action::WorkspacePrevious);
    wait_diagnostics(
        &fixture.handle,
        |d| d.input_select_enqueued == 2,
        "second select enqueued",
    );
    assert!(fixture.handle.flush(FLUSH));
    assert!(fixture.handle.discard_select_pending());
    assert!(fixture.handle.flush(FLUSH));
    assert_eq!(
        staged_count(),
        2,
        "discarded bound claim must stage its refusal"
    );
    shutdown_clean(&fixture);
}

#[test]
fn stale_select_flight_still_binds_claim_and_never_replays() {
    // Stale command reply refused with no stale emission; the pending
    // claim still binds under its operation identity exactly once (the
    // honest observation-only retry recovers under the same identity with
    // a current reply - never a replay of the consumed command), and the
    // racing select refuses busy instead of overlapping. Channel
    // rendezvous only.
    use std::sync::atomic::{AtomicBool, Ordering};
    use tiler_macos::runtime::{InputSemanticAction as Action, MidflightHook};
    let bindings = select_product_bindings();
    let fixture = start(select_config(bindings.clone()));
    fixture
        .handle
        .update_topology_with(two_space_snapshot(), &user_space);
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
    fixture.handle.set_midflight_hook_for_test(Some(hook));
    // First select opens its flight and parks mid-flight.
    send_select_chord(&fixture, &bindings, Action::WorkspaceSelect { index: 2 });
    flight_open_rx
        .recv_timeout(WAIT)
        .expect("select flight must open");
    // Racing select arrives while the request is outstanding: it marks
    // the watermark past the flight and admits into the same FIFO queue
    // behind the in-progress drain — admission has no busy gate, and no
    // second dispatch of the consumed command is ever replayed.
    assert_eq!(
        fixture
            .handle
            .submit_input_action(Action::WorkspaceSelect { index: 3 }),
        SubmitOutcome::Accepted
    );
    proceed_tx.send(()).expect("engine parked mid-flight");
    assert!(fixture.handle.flush(FLUSH));
    fixture.handle.set_midflight_hook_for_test(None);
    // Stale command reply refused with no stale emission; the pending
    // claim still binds under its operation identity exactly once; the
    // racing press is queued (never dropped, never overlapping: the drain
    // serializes actuation).
    let diagnostics = fixture.handle.diagnostics();
    assert!(
        diagnostics
            .core_replies
            .get("select-refused-stale-observation")
            .copied()
            .unwrap_or(0)
            >= 1,
        "stale select reply must refuse: {:?}",
        diagnostics.core_replies
    );
    assert_eq!(
        diagnostics.input_select_enqueued, 2,
        "both admitted presses queue FIFO: {diagnostics:?}"
    );
    assert_eq!(
        diagnostics.input_select_refused, 0,
        "admission has no busy refusal: {diagnostics:?}"
    );
    let claimed = fixture.handle.claim_select_for_drain().expect("claim");
    assert_eq!(
        claimed.operation_id.as_deref(),
        Some("op-1"),
        "oldest admitted select still binds its operation identity"
    );
    // The recovered retry reply is current, so the bound plan resolves
    // against live truth: the binding names a SID in the current native
    // row - never a stale occupant, never a replay.
    assert_eq!(
        claimed.select_native_binding.as_deref(),
        Some("space-12"),
        "recovered plan binds the live native, not the stale occupant"
    );
    assert_eq!(
        claimed.select_baseline,
        Some(tiler_macos::runtime::SelectPhysical::Desktop(11))
    );
    fixture.handle.release_select_after_drain();
    shutdown_clean(&fixture);
}
