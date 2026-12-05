//! Scoped-tile entry tests (offline, portable).
//!
//! Native fakes drive the runtime through the tile catalogue surface:
//! a default single-display topology plus scripted scoped snapshots with
//! explicit truthful neutral metadata, exact matcher/action forwarding
//! per arm (focus/move/grow/shrink/float/
//! orientation with directions, Shift/Alt-arm gating, extras and key-ups
//! ignored), resize sizing-step and repeat geometry outcomes, orientation
//! one-per-press geometry outcomes, CLI/request safety (explicit start,
//! non-empty scope, Ghostty, finite lifetime), and catalogue config
//! validation. No live AX, no taps, no Carbon, no Spaces, no desktop
//! effects — the built tile is never launched here.

use std::collections::BTreeMap;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::time::Duration;

use tiler_macos::cli::{Command, parse_args};
use tiler_macos::config::ProbeModifier;
use tiler_macos::ffi::{DisplayRect, NsDisplay, SlsDisplayRow};
use tiler_macos::input::cg_flag_bits;
use tiler_macos::input_match::TapKeyKind;
use tiler_macos::native_input::tile_catalogue;
use tiler_macos::runtime::{
    AxCompletion, FocusEvidence, InputDirection, ObservedWindow, Runtime, RuntimeConfig,
    RuntimeHandle, ScopedBackendSnapshot, ScopedWindowMeta, ShutdownOutcome, TopologyMode,
};
use tiler_macos::runtime_backend::{
    AxBackend, AxBackendFactory, InputSource, InputSourceFactory, RawKeyEvent,
};
use tiler_macos::tile::{TileInput, TileLogLevel, TileRequest};
use tiler_macos::topology;

const APP: u32 = 1001;
const FLUSH: Duration = Duration::from_secs(5);
const WAIT: Duration = Duration::from_secs(5);

// -- Fakes -------------------------------------------------------------------

#[derive(Clone, Copy)]
struct AppliedFrame {
    wid: u32,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
}

struct FakeInner {
    /// Scripted scoped snapshots per pid (absent = read fails closed, so
    /// the worker-driven startup below owns its own sequence space).
    scoped: Mutex<BTreeMap<u32, ScopedBackendSnapshot>>,
    /// Test-authored owner focus truth: `Some(wid)` makes this fake's own
    /// reads report that app-local window plus its CG and selected-oracle
    /// legs, joining the main-thread evidence the fixture publishes.
    /// `None` keeps the startup snapshot unfocused.
    focused: Mutex<Option<u32>>,
    /// Every frame actually applied through the backend, in application
    /// order. Offline evidence that a composed maximize reply reached the
    /// native effect lane, not just the desired geometry cache.
    applied: Arc<Mutex<Vec<AppliedFrame>>>,
}

struct FakeBackend {
    pid: u32,
    inner: Arc<FakeInner>,
    bound: Option<u64>,
    /// Last revision this fake's autonomous poll reported; a revision
    /// change drives exactly one whole-owner reread (native observer
    /// semantics), never a timer and never a repeated equal read.
    polled_revision: Option<u64>,
}

impl FakeBackend {
    /// One owner-thread read: the scripted inventory overlaid with this
    /// fake's actual applied frames (a setter never rewrites back to the
    /// original script) and the test-authored focus joined to the same
    /// app-local, CG, and selected-oracle legs a real owner attests. The
    /// worker stamps the main-thread frontmost evidence over the top.
    fn owner_read(&self) -> Result<ScopedBackendSnapshot, String> {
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
        for record in self.inner.applied.lock().expect("mutex").iter() {
            if let Some(window) = snapshot.windows.iter_mut().find(|w| w.wid == record.wid) {
                window.x = record.x;
                window.y = record.y;
                window.w = record.w;
                window.h = record.h;
            }
        }
        let focused = self
            .inner
            .focused
            .lock()
            .expect("mutex")
            .filter(|wid| snapshot.windows.iter().any(|w| w.wid == *wid));
        snapshot.focused_wid = focused;
        snapshot.focus_cg_owned = focused.is_some();
        snapshot.sys_focus = focused.map(|wid| (self.pid, Some(wid)));
        Ok(snapshot)
    }
}

impl AxBackend for FakeBackend {
    fn apply_frame(&mut self, cmd: &tiler_macos::runtime::FrameCommand) -> AxCompletion {
        self.inner
            .applied
            .lock()
            .expect("mutex")
            .push(AppliedFrame {
                wid: cmd.wid,
                x: cmd.x,
                y: cmd.y,
                w: cmd.w,
                h: cmd.h,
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

    fn snapshot_scoped(&mut self) -> Result<ScopedBackendSnapshot, String> {
        self.owner_read()
    }

    fn poll_scoped(&mut self, stop: &AtomicBool) -> Option<Result<ScopedBackendSnapshot, String>> {
        if stop.load(Ordering::SeqCst) {
            return None;
        }
        let revision = self.bound?;
        if self.polled_revision == Some(revision) {
            return None;
        }
        // A revision-changing publication requests one whole-owner reread on
        // this pump. A failed read consumes the attempt and preserves
        // retained engine state; it never retries on a timer.
        self.polled_revision = Some(revision);
        Some(self.owner_read())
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
            polled_revision: None,
        }))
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

struct Fixture {
    handle: RuntimeHandle,
    input_tx: mpsc::Sender<RawKeyEvent>,
    /// Shared fake state: the test authors owner focus here while the
    /// worker publishes the main-thread evidence that joins it.
    inner: Arc<FakeInner>,
}

/// Default native topology: one display, Spaces 11+12 with 11 current.
/// The three catalogue windows home to the current Space by exact
/// membership (never geometry); the 100px geometry fits the work area.
fn single_display_snapshot() -> topology::TopologySnapshot {
    topology::build_snapshot(
        &[ns(1, "uuid-1", 0.0, 0.0, 1440.0, 900.0)],
        &[row(Some("uuid-1"), &[11, 12], Some(11))],
        Some(true),
    )
}

/// Same display, shrunk menu-inset work area: composed maximize must
/// re-derive its overlay from the new work area, never a captured rect.
fn snapshot_with_visible_work_area(w: f64, h: f64) -> topology::TopologySnapshot {
    let mut display = ns(1, "uuid-1", 0.0, 0.0, 1440.0, 900.0);
    // AppKit visible is bottom-left: pin its top edge to the screen top so
    // the converted CG work area starts at y=0.
    display.visible = DisplayRect {
        x: 0.0,
        y: 900.0 - h,
        w,
        h,
    };
    topology::build_snapshot(
        &[display],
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

/// Explicit neutral facts: ordinary AXWindow/AXStandardWindow,
/// nonmodal and resizable, with ordinary layer/app/policy metadata.
fn meta(wid: u32, spaces: Vec<u64>) -> ScopedWindowMeta {
    ScopedWindowMeta {
        wid,
        spaces,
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

fn catalogue_windows() -> Vec<ObservedWindow> {
    vec![
        win(1, 0, 0, 100, 100),
        win(2, 100, 0, 100, 100),
        win(3, 200, 0, 100, 100),
    ]
}

/// Worker-published startup snapshot: same windows, exact current-Space
/// membership, unfocused. Focus enters through the owner's own later reads
/// after [`observe_focused`] authors it, never through a fabricated startup
/// claim.
fn scripted() -> ScopedBackendSnapshot {
    let windows = catalogue_windows();
    let meta: Vec<ScopedWindowMeta> = windows.iter().map(|w| meta(w.wid, vec![11])).collect();
    ScopedBackendSnapshot {
        windows,
        focused_wid: None,
        focus_cg_owned: false,
        focus_evidence: None,
        sys_focus: None,
        global_focus: None,
        meta,
        excluded: 0,
        excluded_reasons: Vec::new(),
        cg_complete: true,
        cg_owner_wids: vec![1, 2, 3],
        cg_alive: Vec::new(),
        revision: 0,
    }
}

fn start_catalogue() -> Fixture {
    let (input_tx, input_rx) = mpsc::channel();
    let config = RuntimeConfig {
        topology_mode: TopologyMode::Native,
        tile_bindings: Some(tile_catalogue()),
        ..RuntimeConfig::default()
    };
    let inner = Arc::new(FakeInner {
        scoped: Mutex::new(BTreeMap::new()),
        focused: Mutex::new(None),
        applied: Arc::new(Mutex::new(Vec::new())),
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
    handle.update_topology_with(single_display_snapshot(), &user_space);
    inner.scoped.lock().expect("mutex").insert(APP, scripted());
    Fixture {
        handle,
        input_tx,
        inner,
    }
}

/// Publish the focus change through the same two legs production joins:
/// the owner's own read reports `wid` as app-local focus with its CG and
/// selected-oracle legs, and the main thread supplies the frontmost leg.
/// The owner's forced reread is the causal arrival evidence; settle then
/// proves the engine consumed it and drains the resulting frames and
/// post-write readbacks, so later chords see retained focus rather than a
/// cleared/unpromoted read.
fn observe_focused(fixture: &Fixture, wid: u32) {
    // The worker's startup observation is sequence 1; settle it so the
    // pre-focus admission plan and its readbacks are complete before the
    // focus change is published.
    wait_startup_observation(&fixture.handle);
    settle_known(&fixture.handle, std::time::Instant::now() + WAIT);
    let published = fixture.handle.diagnostics().observations_published;

    *fixture.inner.focused.lock().expect("mutex") = Some(wid);
    fixture.handle.update_focus_evidence(FocusEvidence {
        frontmost_pid: Some(APP),
        frontmost_bundle: None,
        ax_focus: Some((APP, Some(wid))),
    });

    // Frontmost-change refresh: the owner must reread and publish the new
    // focus truth (no timer; the worker's own send is the evidence). The
    // settle fence then proves the engine consumed that publication.
    fixture
        .handle
        .wait_diagnostics_for_test(WAIT, |diagnostics| {
            diagnostics.observations_published > published
        })
        .unwrap_or_else(|| panic!("owner never republished the focus change"));
    settle_known(&fixture.handle, std::time::Instant::now() + WAIT);
}

fn send_key(fixture: &Fixture, flags: u64, key_code: u32) {
    fixture
        .input_tx
        .send(RawKeyEvent {
            kind: TapKeyKind::KeyDown,
            flags,
            key_code,
            tap_us: 0,
        })
        .expect("send key");
}

fn send_key_up(fixture: &Fixture, flags: u64, key_code: u32) {
    fixture
        .input_tx
        .send(RawKeyEvent {
            kind: TapKeyKind::KeyUp,
            flags,
            key_code,
            tap_us: 0,
        })
        .expect("send key up");
}

/// Quiescence watermark for the asserting settlement fence below.
/// Currently unexercised here (positive waits park on the condition
/// directly); kept for the phase-1 successor's negative oracles.
#[allow(dead_code)]
fn settle_watermark(handle: &RuntimeHandle) -> Vec<u64> {
    // Every counter a quiescent settle round must leave untouched.
    // `engine_jobs_processed` is deliberately excluded: the fence's own
    // barrier jobs move it. `apps_live` recomputes on read; logger drops
    // and failure evidence ride their own assertions.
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

/// Reused by the phase-1 successor for its negative oracles.
#[allow(dead_code)]
fn settle_known(handle: &RuntimeHandle, deadline: std::time::Instant) {
    // Causal settlement fence: one engine barrier plus one per-app worker
    // drain-mark round each, then repeat full rounds ONLY while the causal
    // watermark above moved (new work actually appeared mid-fence). Every
    // fence and every flush MUST succeed: a `false` fence, a failed flush,
    // or a deadline expiry is a genuine failure, never an ignored timeout.
    // Repeats park on worker drain-mark events and engine barriers; the
    // loop body never sleeps and never polls.
    let mut watermark = settle_watermark(handle);
    loop {
        if let Some(generation) = handle.app_generation(APP) {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            assert!(
                !remaining.is_zero(),
                "settle deadline elapsed before fencing app {APP}"
            );
            assert!(
                handle.wait_app_settled_for_test(APP, generation, remaining),
                "app {APP} generation {generation} never settled"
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

fn wait_startup_observation(handle: &RuntimeHandle) {
    // The worker publishes exactly one startup observation per launch;
    // observing the publish (queued, FIFO) before submitting sequence 2
    // pins the intended startup-then-focus order. Parks on the shared
    // condition until the worker's own publish notifies — never a poll.
    handle
        .wait_diagnostics_for_test(WAIT, |diagnostics| diagnostics.observations_published >= 1)
        .expect("worker startup observation never published");
}

fn wait_forwarded(handle: &RuntimeHandle, baseline: u64) -> u64 {
    // Parks on the shared condition until the engine's input-forward
    // notifies; the input thread carries the chord without sleeps.
    let diagnostics = handle
        .wait_diagnostics_for_test(WAIT, |diagnostics| diagnostics.input_forwarded > baseline)
        .unwrap_or_else(|| panic!("input never forwarded (baseline {baseline})"));
    diagnostics.input_forwarded
}

/// Wait until the engine has consumed ignored inputs up to `minimum`
/// (each ignored chord increments the counter when the input thread's
/// delivery reaches the engine). The input thread's own ignored-increment
/// notifies the shared condition, so the returned snapshot is the exact
/// post-consumption state — the caller asserts its negative oracle
/// (forwarded counts, reply counts) on that snapshot, never on a fixed
/// window.
fn wait_ignored(
    handle: &RuntimeHandle,
    minimum: u64,
    what: &str,
) -> tiler_macos::runtime::RuntimeDiagnostics {
    handle
        .wait_diagnostics_for_test(WAIT, |diagnostics| diagnostics.input_ignored >= minimum)
        .unwrap_or_else(|| panic!("ignored inputs never consumed ({what})"))
}

fn reply_count(handle: &RuntimeHandle, prefix: &str) -> u64 {
    handle
        .diagnostics()
        .core_replies
        .iter()
        .filter(|(k, _)| k.starts_with(prefix))
        .map(|(_, v)| v)
        .sum()
}

// -- Catalogue forwarding ----------------------------------------------------

#[test]
fn catalogue_forwards_focus_move_float_with_exact_arms() {
    let fixture = start_catalogue();
    fixture.handle.launch_app(APP).expect("launch");
    observe_focused(&fixture, 1);

    const CTRL: u64 = 0x0004_0000;
    const SHIFT: u64 = 0x0002_0000;
    // H/J/K/L keycodes: H left, J down, K up, L right; G float.
    let (ctrl, _) = cg_flag_bits(ProbeModifier::Ctrl);
    assert_eq!(ctrl, CTRL);

    // Focus arm: Ctrl+H steps focus (observed-focus subject exists).
    let baseline = fixture.handle.diagnostics().input_forwarded;
    send_key(&fixture, CTRL, 0x04);
    wait_forwarded(&fixture.handle, baseline);
    assert!(fixture.handle.flush(FLUSH));
    assert!(reply_count(&fixture.handle, "focus-") >= 1);

    // Move arm: Ctrl+Shift+L moves; bare Ctrl+L would focus instead (sent
    // separately below is NOT done here — one arm per chord).
    let baseline = fixture.handle.diagnostics().input_forwarded;
    send_key(&fixture, CTRL | SHIFT, 0x25);
    wait_forwarded(&fixture.handle, baseline);
    assert!(fixture.handle.flush(FLUSH));
    assert!(reply_count(&fixture.handle, "move-") >= 1);

    // Float arm: Ctrl+G toggles via the existing core command.
    let baseline = fixture.handle.diagnostics().input_forwarded;
    send_key(&fixture, CTRL, 0x05);
    wait_forwarded(&fixture.handle, baseline);
    assert!(fixture.handle.flush(FLUSH));
    assert!(reply_count(&fixture.handle, "toggle-float") >= 1);

    // Arrow aliases ride the same arms.
    let baseline = fixture.handle.diagnostics().input_forwarded;
    send_key(&fixture, CTRL, 0x7B);
    wait_forwarded(&fixture.handle, baseline);
    let baseline = fixture.handle.diagnostics().input_forwarded;
    send_key(&fixture, CTRL | SHIFT, 0x7C);
    wait_forwarded(&fixture.handle, baseline);

    let report = fixture.handle.shutdown(Duration::from_secs(5));
    assert_eq!(report.outcome, ShutdownOutcome::Clean, "{report:?}");
}

#[test]
fn catalogue_ignores_extras_keyups_and_unrelated() {
    let fixture = start_catalogue();
    fixture.handle.launch_app(APP).expect("launch");
    observe_focused(&fixture, 1);

    const CTRL: u64 = 0x0004_0000;
    const SHIFT: u64 = 0x0002_0000;
    const META: u64 = 0x0010_0000;
    let ignored_baseline = fixture.handle.diagnostics().input_ignored;
    let forwarded_baseline = fixture.handle.diagnostics().input_forwarded;

    // Extra modifier on a focus chord: ignored (Shift would make it move,
    // Meta breaks it entirely).
    send_key(&fixture, CTRL | META, 0x04);
    // Bare Ctrl+H is focus; Ctrl+Shift+H is move — but Ctrl+Shift+Meta+H
    // matches nothing.
    send_key(&fixture, CTRL | SHIFT | META, 0x04);
    // Key-up never forwards (the owner filters edges).
    send_key_up(&fixture, CTRL, 0x04);
    // Unrelated key never forwards.
    send_key(&fixture, CTRL, 0x09);
    // Bare H with no modifier never forwards.
    send_key(&fixture, 0, 0x04);
    assert!(fixture.handle.flush(FLUSH));
    // All five ignored chords must reach the engine (ignored count is the
    // worker-proof arrival signal); the forwarded count must not move.
    let diagnostics = wait_ignored(&fixture.handle, ignored_baseline + 5, "five inexact chords");
    assert_eq!(diagnostics.input_forwarded, forwarded_baseline);
    assert!(
        diagnostics.input_ignored >= ignored_baseline + 5,
        "all five must ignore: {diagnostics:?}"
    );

    // ...while the exact chords still forward afterwards.
    send_key(&fixture, CTRL, 0x04);
    wait_forwarded(&fixture.handle, forwarded_baseline);

    let report = fixture.handle.shutdown(Duration::from_secs(5));
    assert_eq!(report.outcome, ShutdownOutcome::Clean, "{report:?}");
}

// -- CLI / request safety ----------------------------------------------------

fn argv(words: &[&str]) -> Vec<String> {
    std::iter::once("tiler-macos".to_owned())
        .chain(words.iter().map(|s| s.to_string()))
        .collect()
}

fn tile_request(words: &[&str]) -> TileRequest {
    let parsed = parse_args(&argv(words)).expect("parses");
    let Command::Tile {
        user_start,
        scopes,
        seconds,
        input,
        preset,
        preset_explicit: _,
        unscoped,
        excluded,
        diag_stay,
        diag_trailing_click,
        log,
        run_dir,
        fixture_owned_spaces,
        fixture_starting_space,
        border,
        pager_highlight: _,
        drag: _,
        indicator: _,
        focus_follows_cursor: _,
    } = parsed.command
    else {
        panic!("expected tile, got {:?}", parsed.command);
    };
    TileRequest {
        user_start,
        scopes,
        seconds,
        input,
        preset,
        modifier: parsed.modifier,
        unscoped,
        excluded,
        diag_stay,
        diag_trailing_click,
        log,
        run_dir,
        fixture_owned_spaces,
        fixture_starting_space,
        border: tiler_macos::active_border::ActiveBorderOptions::default(),
        pager_highlight: tiler_macos::pager_highlight::PagerHighlightStyle::default(),
        drag: tiler_macos::drag_drop::DragOptions::default(),
        indicator: tiler_macos::workspace_indicator::IndicatorOptions::default(),
        core_settings: tiler_macos::dev_selection::collect_raw_core_settings(&border, None),
    }
}

#[test]
fn tile_cli_safety_end_to_end() {
    // Happy path: explicit start, named scopes, finite lifetime, tap route.
    let request = tile_request(&[
        "tile",
        "--user-start",
        "--scope",
        "com.apple.TextEdit",
        "--scope",
        "com.apple.Calculator",
        "--seconds",
        "30",
        "--input",
        "tap",
    ]);
    assert!(request.validate().is_ok());
    assert_eq!(request.input, TileInput::Tap);

    // Missing --user-start parses but never validates.
    assert!(
        tile_request(&["tile", "--scope", "com.apple.TextEdit"])
            .validate()
            .is_err()
    );
    // Empty scope parses but never validates.
    assert!(tile_request(&["tile", "--user-start"]).validate().is_err());
    // Ghostty (any case/variant) and the own bundle never validate.
    for scope in [
        "com.mitchellh.ghostty",
        "COM.MITCHELLH.GHOSTTY-BETA",
        tiler_macos::BUNDLE_ID,
    ] {
        assert!(
            tile_request(&["tile", "--user-start", "--scope", scope])
                .validate()
                .is_err(),
            "{scope}"
        );
    }
    // Unbounded lifetimes never validate.
    assert!(
        tile_request(&[
            "tile",
            "--user-start",
            "--scope",
            "com.apple.TextEdit",
            "--seconds",
            "0"
        ])
        .validate()
        .is_err()
    );
    assert!(
        tile_request(&[
            "tile",
            "--user-start",
            "--scope",
            "com.apple.TextEdit",
            "--seconds",
            "121"
        ])
        .validate()
        .is_err()
    );
    // The Ctrl-role modifier stays configurable (Ctrl default).
    let request = tile_request(&[
        "--ctrl",
        "ctrl",
        "tile",
        "--user-start",
        "--scope",
        "com.apple.TextEdit",
    ]);
    assert_eq!(request.modifier, ProbeModifier::Ctrl);
    assert!(request.validate().is_ok());
}

#[test]
fn tile_cli_unscoped_end_to_end() {
    // Unscoped product mode: no allowlist, exact exclusions, unbounded
    // opt-in via --seconds 0, foreground verbosity via --log.
    let request = tile_request(&[
        "tile",
        "--user-start",
        "--unscoped",
        "--seconds",
        "0",
        "--exclude",
        "com.example.skip",
        "--log",
        "trace",
    ]);
    assert!(request.unscoped);
    assert!(request.is_unbounded());
    assert_eq!(request.log, TileLogLevel::Trace);
    assert_eq!(request.excluded, vec!["com.example.skip"]);
    assert!(request.validate().is_ok());
    // Bounded unscoped also validates (finite dogfood slices).
    let request = tile_request(&["tile", "--user-start", "--unscoped", "--seconds", "30"]);
    assert!(request.validate().is_ok());
    assert!(!request.is_unbounded());
    // --scope with --unscoped parses but never validates (scoped stays
    // allowlist-only); --exclude without --unscoped never validates either.
    assert!(
        tile_request(&[
            "tile",
            "--user-start",
            "--unscoped",
            "--scope",
            "com.apple.TextEdit",
        ])
        .validate()
        .is_err()
    );
    assert!(
        tile_request(&[
            "tile",
            "--user-start",
            "--scope",
            "com.apple.TextEdit",
            "--exclude",
            "com.example.skip",
        ])
        .validate()
        .is_err()
    );
    // Ghostty needs no scope unscoped (ordinary candidate by rule), while
    // scoped Ghostty never validates.
    assert!(
        tile_request(&["tile", "--user-start", "--unscoped"])
            .validate()
            .is_ok()
    );
    // Unknown --log refuses at parse time; --exclude needs a value.
    assert!(
        parse_args(&argv(&[
            "tile",
            "--user-start",
            "--unscoped",
            "--log",
            "debug"
        ]))
        .is_err()
    );
    assert!(parse_args(&argv(&["tile", "--user-start", "--exclude"])).is_err());
}

// -- Catalogue config validation ----------------------------------------------

#[test]
fn catalogue_config_validates() {
    let good = RuntimeConfig {
        tile_bindings: Some(tile_catalogue()),
        ..RuntimeConfig::default()
    };
    assert!(good.validate().is_ok());
    assert_eq!(good.tile_bindings.as_ref().map(|b| b.len()), Some(36));

    // Shift-as-Meta collapses the focus/move arms to the same native chord.
    // Refuse it before registering rather than silently choosing focus.
    let collapsed = RuntimeConfig {
        modifier: ProbeModifier::Shift,
        tile_bindings: Some(tile_catalogue()),
        ..RuntimeConfig::default()
    };
    assert!(collapsed.validate().is_err());
    // Alt-as-Meta collapses the Alt (resize) arm onto focus/move the same
    // way (grow `Alt+Alt+H` lands on focus `Alt+H`). Only Ctrl (default)
    // and Meta (Cmd) carry the full catalogue distinctly.
    let alt_collapsed = RuntimeConfig {
        modifier: ProbeModifier::Alt,
        tile_bindings: Some(tile_catalogue()),
        ..RuntimeConfig::default()
    };
    assert!(alt_collapsed.validate().is_err());
    for modifier in [ProbeModifier::Ctrl, ProbeModifier::Meta] {
        assert!(
            RuntimeConfig {
                modifier,
                tile_bindings: Some(tile_catalogue()),
                ..RuntimeConfig::default()
            }
            .validate()
            .is_ok()
        );
    }

    let empty = RuntimeConfig {
        tile_bindings: Some(vec![]),
        ..RuntimeConfig::default()
    };
    assert!(empty.validate().is_err());

    // Duplicate (key, shift, alt, aux) refuses.
    let mut duplicated = tile_catalogue();
    duplicated.push(tiler_macos::runtime::TileBinding {
        key_code: 0x04,
        shift: false,
        alt: false,
        aux: false,
        action: tiler_macos::runtime::InputSemanticAction::FocusStep {
            direction: InputDirection::Left,
        },
    });
    let duplicated = RuntimeConfig {
        tile_bindings: Some(duplicated),
        ..RuntimeConfig::default()
    };
    assert!(duplicated.validate().is_err());

    // Out-of-range key refuses.
    let mut bad_key = tile_catalogue();
    bad_key[0].key_code = 256;
    let bad_key = RuntimeConfig {
        tile_bindings: Some(bad_key),
        ..RuntimeConfig::default()
    };
    assert!(bad_key.validate().is_err());
}

// -- Resize and orientation forwarding ---------------------------------------

const ALT: u64 = 0x0008_0000;
const CMD: u64 = 0x0010_0000;
/// `O` keycode: the parent orientation toggle.
const KEY_O: u32 = 0x1F;
/// `M` keycode: the composed maximize toggle.
const KEY_M: u32 = 0x2E;

fn desired_width(handle: &RuntimeHandle, window: &str) -> Option<i32> {
    handle
        .last_desired_geometry()
        .iter()
        .find(|frame| frame.window == window)
        .map(|frame| frame.w)
}

fn desired_frame(handle: &RuntimeHandle, window: &str) -> Option<(i32, i32, i32, i32)> {
    handle
        .last_desired_geometry()
        .iter()
        .find(|frame| frame.window == window)
        .map(|frame| (frame.x, frame.y, frame.w, frame.h))
}

fn applied_for(fixture: &Fixture, wid: u32) -> Vec<(i32, i32, i32, i32)> {
    fixture
        .inner
        .applied
        .lock()
        .expect("mutex")
        .iter()
        .filter(|record| record.wid == wid)
        .map(|record| (record.x, record.y, record.w, record.h))
        .collect()
}

fn desired_snapshot(handle: &RuntimeHandle) -> Vec<(String, i32, i32, i32, i32)> {
    let mut frames: Vec<(String, i32, i32, i32, i32)> = handle
        .last_desired_geometry()
        .iter()
        .map(|frame| (frame.window.clone(), frame.x, frame.y, frame.w, frame.h))
        .collect();
    frames.sort();
    frames
}

#[test]
fn catalogue_resize_arms_are_exact() {
    // All four directional arms on one key forward; the same key with an
    // extra masked modifier, with no base modifier, or bare matches
    // nothing. `Ctrl+H` (focus) and `Ctrl+Alt+H` (grow) are distinct
    // effective chords, never blanket keycode assumptions.
    const CTRL: u64 = 0x0004_0000;
    const SHIFT: u64 = 0x0002_0000;
    let fixture = start_catalogue();
    fixture.handle.launch_app(APP).expect("launch");
    observe_focused(&fixture, 1);

    let mut forwarded = fixture.handle.diagnostics().input_forwarded;
    // Focus, move, grow, shrink on H: one forward each, serialized.
    for flags in [CTRL, CTRL | SHIFT, CTRL | ALT, CTRL | ALT | SHIFT] {
        send_key(&fixture, flags, 0x04);
        forwarded = wait_forwarded(&fixture.handle, forwarded);
    }
    assert!(fixture.handle.flush(FLUSH));
    assert!(reply_count(&fixture.handle, "focus-") >= 1);
    assert!(reply_count(&fixture.handle, "move-") >= 1);
    assert!(reply_count(&fixture.handle, "resize-") >= 1);

    // Inexact variants never forward: extra Cmd on any arm, bare Alt+H
    // (no Ctrl role), plain H, and Alt+Shift+H without Ctrl.
    let ignored_baseline = fixture.handle.diagnostics().input_ignored;
    send_key(&fixture, CTRL | CMD, 0x04);
    send_key(&fixture, CTRL | ALT | CMD, 0x04);
    send_key(&fixture, CTRL | SHIFT | ALT | CMD, 0x04);
    send_key(&fixture, ALT, 0x04);
    send_key(&fixture, ALT | SHIFT, 0x04);
    send_key(&fixture, 0, 0x04);
    assert!(fixture.handle.flush(FLUSH));
    // All six ignored chords must reach the engine; forwarded must not move.
    let diagnostics = wait_ignored(&fixture.handle, ignored_baseline + 6, "six inexact chords");
    assert_eq!(diagnostics.input_forwarded, forwarded);
    assert!(
        diagnostics.input_ignored >= ignored_baseline + 6,
        "all six must ignore: {diagnostics:?}"
    );

    let report = fixture.handle.shutdown(Duration::from_secs(5));
    assert_eq!(report.outcome, ShutdownOutcome::Clean, "{report:?}");
}

#[test]
fn catalogue_resize_grow_shrink_moves_frames_by_shared_steps() {
    // Geometry outcomes, not implementation mirrors: grow-left widens the
    // focused tile along its interior boundary, a held repeat grows it
    // further (press-index schedule advances), and shrink-left narrows it
    // again (mode change restarts the shared 12px first-press schedule).
    // The admitted skeleton layout parks the focused tile top-right, so the
    // interior edge is its left one (grow-right would be the outward
    // work-area-edge no-op, refused with no writes per R-RSZ-02).
    const CTRL: u64 = 0x0004_0000;
    const SHIFT: u64 = 0x0002_0000;
    let fixture = start_catalogue();
    fixture.handle.launch_app(APP).expect("launch");
    observe_focused(&fixture, 1);
    assert!(fixture.handle.flush(FLUSH));

    let w0 = desired_width(&fixture.handle, "1001_1").expect("planned frame for 1001_1");
    let deadline = std::time::Instant::now() + WAIT;

    // Each press settles before the next one: the post-apply readback
    // publishes its own observation, and a fresh report racing it would be
    // rejected as stale-observation instead of moving the frame.
    // Grow left (H): first press plans and widens by the shared 12px step.
    let baseline = fixture.handle.diagnostics().input_forwarded;
    send_key(&fixture, CTRL | ALT, 0x04);
    wait_forwarded(&fixture.handle, baseline);
    settle_known(&fixture.handle, deadline);
    assert!(reply_count(&fixture.handle, "resize-") >= 1);
    let w1 = desired_width(&fixture.handle, "1001_1").expect("frame after grow");
    assert_eq!(w1, w0 + 12, "first grow press moves the shared 12px step");

    // Held repeat: the schedule advances (second press is the 14px step).
    let baseline = fixture.handle.diagnostics().input_forwarded;
    send_key(&fixture, CTRL | ALT, 0x04);
    wait_forwarded(&fixture.handle, baseline);
    settle_known(&fixture.handle, deadline);
    let w2 = desired_width(&fixture.handle, "1001_1").expect("frame after repeat");
    assert_eq!(w2, w1 + 14, "held repeat advances to the shared 14px step");

    // Shrink left (same edge, inwards): mode change restarts the schedule
    // at 12px, narrowing back toward the start.
    let baseline = fixture.handle.diagnostics().input_forwarded;
    send_key(&fixture, CTRL | ALT | SHIFT, 0x04);
    wait_forwarded(&fixture.handle, baseline);
    settle_known(&fixture.handle, deadline);
    let w3 = desired_width(&fixture.handle, "1001_1").expect("frame after shrink");
    assert_eq!(w3, w2 - 12, "mode change restarts the shared schedule");

    let report = fixture.handle.shutdown(Duration::from_secs(5));
    assert_eq!(report.outcome, ShutdownOutcome::Clean, "{report:?}");
}

#[test]
fn catalogue_orientation_toggles_once_per_press_with_frame_change() {
    // The orientation toggle reflows planned frames, and a held repeat
    // consumes without dispatch until the `O` key comes back up
    // (Windows R-LAY-01 one-per-press parity).
    const CTRL: u64 = 0x0004_0000;
    let fixture = start_catalogue();
    fixture.handle.launch_app(APP).expect("launch");
    observe_focused(&fixture, 1);
    assert!(fixture.handle.flush(FLUSH));
    let before = desired_snapshot(&fixture.handle);
    assert!(!before.is_empty());

    // First discrete press toggles and reflows frames.
    let baseline = fixture.handle.diagnostics().input_forwarded;
    send_key(&fixture, CTRL, KEY_O);
    wait_forwarded(&fixture.handle, baseline);
    assert!(fixture.handle.flush(FLUSH));
    assert!(reply_count(&fixture.handle, "toggle-orientation-") >= 1);
    let toggled = desired_snapshot(&fixture.handle);
    assert_ne!(toggled, before, "orientation toggle must reflow frames");

    // Held repeat (no key-up between downs): consumed, never dispatched.
    let ignored_baseline = fixture.handle.diagnostics().input_ignored;
    let toggles = reply_count(&fixture.handle, "toggle-orientation-");
    send_key(&fixture, CTRL, KEY_O);
    assert!(fixture.handle.flush(FLUSH));
    // The held repeat must reach the engine as an ignore (ignored count is
    // the arrival signal); nothing may forward or dispatch from it.
    wait_ignored(&fixture.handle, ignored_baseline + 1, "held repeat");
    assert_eq!(fixture.handle.diagnostics().input_forwarded, baseline + 1);
    assert!(
        fixture.handle.diagnostics().input_ignored > ignored_baseline,
        "held repeat must ignore"
    );
    assert_eq!(
        reply_count(&fixture.handle, "toggle-orientation-"),
        toggles,
        "held repeat must not dispatch"
    );

    // Release then repress: toggles again.
    send_key_up(&fixture, CTRL, KEY_O);
    assert!(fixture.handle.flush(FLUSH));
    let baseline = fixture.handle.diagnostics().input_forwarded;
    send_key(&fixture, CTRL, KEY_O);
    wait_forwarded(&fixture.handle, baseline);
    assert!(fixture.handle.flush(FLUSH));
    assert!(reply_count(&fixture.handle, "toggle-orientation-") > toggles);

    let report = fixture.handle.shutdown(Duration::from_secs(5));
    assert_eq!(report.outcome, ShutdownOutcome::Clean, "{report:?}");
}

#[test]
fn catalogue_maximize_composes_work_area_and_restores_base_on_repress() {
    // Ctrl+M rides the core-owned composed route: the reply frame is the
    // work-area overlay actually applied through the backend, a second
    // discrete press restores the retained base, and a work-area change
    // re-derives the overlay rather than replaying the first rect. The held
    // repeat consumes without dispatch until M comes back up.
    const CTRL: u64 = 0x0004_0000;
    let fixture = start_catalogue();
    fixture.handle.launch_app(APP).expect("launch");
    observe_focused(&fixture, 1);
    let deadline = std::time::Instant::now() + WAIT;
    settle_known(&fixture.handle, deadline);

    let base = desired_frame(&fixture.handle, "1001_1").expect("base frame for 1001_1");
    assert_ne!(base, (0, 0, 1440, 900), "base is an ordinary tile slot");

    let baseline = fixture.handle.diagnostics().input_forwarded;
    send_key(&fixture, CTRL, KEY_M);
    wait_forwarded(&fixture.handle, baseline);
    settle_known(&fixture.handle, deadline);
    assert!(
        reply_count(&fixture.handle, "toggle-maximize-") >= 1,
        "core accepted the composed maximize command"
    );
    assert_eq!(
        desired_frame(&fixture.handle, "1001_1"),
        Some((0, 0, 1440, 900)),
        "desired frame is the work-area overlay"
    );
    assert_eq!(
        applied_for(&fixture, 1).last(),
        Some(&(0, 0, 1440, 900)),
        "the overlay frame reached the native apply lane"
    );

    // Held repeat (no key-up): consumed, never dispatched.
    let forwarded = fixture.handle.diagnostics().input_forwarded;
    let toggles = reply_count(&fixture.handle, "toggle-maximize-");
    let ignored_baseline = fixture.handle.diagnostics().input_ignored;
    send_key(&fixture, CTRL, KEY_M);
    wait_ignored(
        &fixture.handle,
        ignored_baseline + 1,
        "held maximize repeat",
    );
    settle_known(&fixture.handle, deadline);
    assert_eq!(
        fixture.handle.diagnostics().input_forwarded,
        forwarded,
        "held repeat must not forward"
    );
    assert_eq!(
        reply_count(&fixture.handle, "toggle-maximize-"),
        toggles,
        "held repeat must not dispatch"
    );

    // Release then repress: clear restores the retained base exactly.
    send_key_up(&fixture, CTRL, KEY_M);
    settle_known(&fixture.handle, deadline);
    let baseline = fixture.handle.diagnostics().input_forwarded;
    send_key(&fixture, CTRL, KEY_M);
    wait_forwarded(&fixture.handle, baseline);
    settle_known(&fixture.handle, deadline);
    assert!(
        reply_count(&fixture.handle, "toggle-maximize-") > toggles,
        "second discrete press dispatches"
    );
    assert_eq!(
        desired_frame(&fixture.handle, "1001_1"),
        Some(base),
        "clear restores the base slot"
    );
    assert_eq!(
        applied_for(&fixture, 1).last(),
        Some(&base),
        "the restored base frame reached the native apply lane"
    );

    // Maximize again, then shrink the display's visible work area. The
    // overlay must recompute from the fresh topology, not the previous rect.
    send_key_up(&fixture, CTRL, KEY_M);
    settle_known(&fixture.handle, deadline);
    let baseline = fixture.handle.diagnostics().input_forwarded;
    send_key(&fixture, CTRL, KEY_M);
    wait_forwarded(&fixture.handle, baseline);
    settle_known(&fixture.handle, deadline);
    assert_eq!(applied_for(&fixture, 1).last(), Some(&(0, 0, 1440, 900)));

    fixture
        .handle
        .update_topology_with(snapshot_with_visible_work_area(1280.0, 800.0), &user_space);
    // The revision change makes the owner reread once (native observer
    // semantics) with its actual geometry and focus join; the engine's
    // recomputed overlay is the causal proof the fresh topology reached core.
    fixture
        .handle
        .wait_diagnostics_for_test(WAIT, |_| {
            desired_frame(&fixture.handle, "1001_1") == Some((0, 0, 1280, 800))
        })
        .unwrap_or_else(|| panic!("new work area never recomputed the maximize overlay"));
    settle_known(&fixture.handle, deadline);
    assert_eq!(
        desired_frame(&fixture.handle, "1001_1"),
        Some((0, 0, 1280, 800)),
        "work-area change recomputes the overlay"
    );
    assert_eq!(
        applied_for(&fixture, 1).last(),
        Some(&(0, 0, 1280, 800)),
        "the recomputed overlay reached the native apply lane"
    );

    // Clear under the new topology publishes the recomputed base, never
    // the stale or new work-area rect.
    send_key_up(&fixture, CTRL, KEY_M);
    settle_known(&fixture.handle, deadline);
    let baseline = fixture.handle.diagnostics().input_forwarded;
    send_key(&fixture, CTRL, KEY_M);
    wait_forwarded(&fixture.handle, baseline);
    settle_known(&fixture.handle, deadline);
    let cleared = desired_frame(&fixture.handle, "1001_1").expect("cleared frame");
    assert_ne!(cleared, (0, 0, 1280, 800), "clear leaves the overlay");
    assert_eq!(
        applied_for(&fixture, 1).last(),
        Some(&cleared),
        "the cleared base reached the native apply lane"
    );

    let report = fixture.handle.shutdown(Duration::from_secs(5));
    assert_eq!(report.outcome, ShutdownOutcome::Clean, "{report:?}");
}
