#![forbid(unsafe_code)]

//! Opt-in trace-only record for one pinned Mission Control activation.
//!
//! The gate is the actual foreground log level: `TileRequest.log ==
//! TileLogLevel::Trace`, armed by `run_tile` as a process flag for the
//! duration of `native::run`. Disabled every entry point returns on one
//! cached flag load: no identity clone, no native probe, no worker, and no
//! output. Enabled, records ride the existing `tiler-diag` stderr schema
//! with a process-monotonic millisecond stamp and the submitted operation
//! (`op=op-N`) or, for operation-less fullscreen slot claims, the exact
//! submitted action identity (`action=indicator-select-fullscreen`).
//!
//! The sampler is one trace-owned off-lane worker, started only after an
//! accepted AX press and cancelled/joined before the next accepted press or
//! when the trace scope exits. The serialized select lane only records the
//! press attempt before the AX call; a refused press starts no worker. The
//! first native arrival observed by any lane (the immediate post-press SLS
//! read, the awaited arrival predicate, or the sampler) is recorded once at
//! that read's own instant; samples then run for two seconds after it, or
//! stop at the existing eight-second action bound when no arrival is
//! observed. Each accepted press gets its own bounded off-lane window, so a
//! later selection never skips its own diagnostics.
//!
//! Sampling reads only SLS/CG/AX/OS process evidence (libproc executable
//! paths plus exact executable constants). It never calls
//! `NSWorkspace.runningApplications`, directly or through a probe helper, so
//! the worker is AppKit-free off the main thread. Regular operational
//! Mission Control routing is unchanged.

use std::cell::RefCell;
#[cfg(target_os = "macos")]
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write as _;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(target_os = "macos")]
use std::sync::{Condvar, Mutex};
#[cfg(target_os = "macos")]
use std::thread::JoinHandle;

#[cfg(target_os = "macos")]
use std::time::Duration;

use crate::mc_probe::TopologySnapshot;

const STAGE: &str = "mc-presentation";
/// Nominal cadence for the passive presentation samples.
const SAMPLE_MS: u64 = 250;
/// Keep sampling this long after the first observed native target arrival.
const AFTER_ARRIVAL_MS: u64 = 2_000;
/// Exact wallpaper agent bundle and executable; owner names and titles are
/// never read. The executable covers builds where the agent is not in the
/// running-application table.
pub(crate) const WALLPAPER_AGENT_BUNDLE: &str = "com.apple.wallpaper.agent";
const WALLPAPER_AGENT_EXE: &str =
    "/System/Library/CoreServices/WallpaperAgent.app/Contents/MacOS/WallpaperAgent";

/// Process-wide gate armed by the macOS `run_tile` entry for the duration of
/// `native::run` from the exact `TileLogLevel::Trace` decision. This replaces
/// the stage-timing environment switch for this trace, which is a product
/// foreground diagnostic, not a timing instrument.
static ENABLED: AtomicBool = AtomicBool::new(false);

#[cfg(test)]
thread_local! {
    static CAPTURE: RefCell<Option<String>> = const { RefCell::new(None) };
}

#[cfg(test)]
pub(crate) fn capturing() -> bool {
    CAPTURE.with(|capture| capture.borrow().is_some())
}

#[cfg(all(test, target_os = "macos"))]
pub(crate) fn capture_timing(run: impl FnOnce()) -> String {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            end_select();
            CAPTURE.with(|capture| capture.borrow_mut().take());
        }
    }

    CAPTURE.with(|capture| {
        assert!(capture.borrow().is_none(), "trace capture cannot nest");
        *capture.borrow_mut() = Some(String::new());
    });
    let _reset = Reset;
    run();
    CAPTURE.with(|capture| std::mem::take(capture.borrow_mut().as_mut().unwrap()))
}

/// Whether the presentation trace is armed for this run.
#[must_use]
pub(crate) fn enabled() -> bool {
    #[cfg(test)]
    if capturing() {
        return true;
    }
    ENABLED.load(Ordering::Acquire)
}

/// Scope the trace switch to one native run; the guard restores the previous
/// value so sequential/nested runs (tests) never leak it, and an armed scope
/// stops and joins its owned sampler on exit.
pub(crate) fn scope(armed: bool) -> Scope {
    let previous = ENABLED.swap(armed, Ordering::SeqCst);
    Scope { previous, armed }
}

/// Restores [`ENABLED`] and stops the trace's sampler when the native run
/// ends.
pub(crate) struct Scope {
    previous: bool,
    armed: bool,
}

impl Drop for Scope {
    fn drop(&mut self) {
        ENABLED.store(self.previous, Ordering::SeqCst);
        #[cfg(target_os = "macos")]
        if self.armed {
            stop_active_sampler();
        }
    }
}

/// Which submitted identity keys a record: a core operation or the exact
/// action token submitted for an operation-less fullscreen slot. The
/// operation is allocated once per submitted job (`Arc<str>`); cloning
/// onto a main-thread ticket is one refcount bump, never a copy.
#[derive(Debug, Clone)]
pub(crate) enum Identity {
    Operation(Arc<str>),
    OperationOnOutput {
        operation: Arc<str>,
        output: Arc<str>,
    },
    Action(&'static str),
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum IdentityRef<'a> {
    Operation(&'a str),
    OperationOnOutput(&'a str, &'a str),
    Action(&'static str),
}

impl Identity {
    fn view(&self) -> IdentityRef<'_> {
        match self {
            Self::Operation(operation) => IdentityRef::Operation(operation),
            Self::OperationOnOutput { operation, output } => {
                IdentityRef::OperationOnOutput(operation, output)
            }
            Self::Action(action) => IdentityRef::Action(action),
        }
    }
}

impl<'a> IdentityRef<'a> {
    fn field(self) -> (&'static str, &'a str) {
        match self {
            Self::Operation(operation) | Self::OperationOnOutput(operation, _) => ("op", operation),
            Self::Action(action) => ("action", action),
        }
    }

    fn output(self) -> Option<&'a str> {
        match self {
            Self::OperationOnOutput(_, output) => Some(output),
            Self::Operation(_) | Self::Action(_) => None,
        }
    }
}

thread_local! {
    /// Identity of the selection currently executing on this thread. Only
    /// written when diagnostics are enabled; cleared when a job has no
    /// operation and no exact action identity.
    static SELECT_IDENTITY: RefCell<Option<Identity>> = const { RefCell::new(None) };
}

#[cfg(target_os = "macos")]
thread_local! {
    /// Active press shared by the select lane's existing SLS reads and the
    /// sampler, without a second trace object or additional lane reads.
    static ACTIVE_PRESS: RefCell<Option<PressTrace>> = const { RefCell::new(None) };
}

/// Microsecond stamp on the shared origin for callers capturing a stage
/// boundary (local fence/cadence stamps). Disabled: flag load, returns 0.
#[must_use]
pub(crate) fn timing_now_us() -> u64 {
    if enabled() {
        crate::stage_timing::now_us()
    } else {
        0
    }
}

/// Build the identity one submitted select keys its records by: the core
/// operation when present, else the exact action token. Disabled: one
/// flag load, no allocation, `None`.
#[must_use]
pub(crate) fn identity_for(
    operation_id: Option<&str>,
    action: Option<&'static str>,
    output: Option<&str>,
) -> Option<Identity> {
    if !enabled() {
        return None;
    }
    if let Some(operation) = operation_id.filter(|operation| !operation.is_empty()) {
        let operation = Arc::from(operation);
        return Some(match output {
            Some(output) => Identity::OperationOnOutput {
                operation,
                output: Arc::from(output),
            },
            None => Identity::Operation(operation),
        });
    }
    action.map(Identity::Action)
}

/// Record the identity of the selection job about to execute on this
/// thread. Disabled: one flag load, no allocation.
pub(crate) fn begin_select(
    operation_id: Option<&str>,
    action: Option<&'static str>,
    output: Option<&str>,
) {
    let identity = identity_for(operation_id, action, output);
    if identity.is_none() && !enabled() {
        return;
    }
    SELECT_IDENTITY.with(|cell| *cell.borrow_mut() = identity);
}

/// Emit the pre-effect gate record for one fence that actually passed:
/// `fence_us` is the caller's local stamp taken at that fence's return,
/// emitted only after the post it authorized (or its no-post/refusal
/// exit), so no log lands between the final gate and the first post.
/// No stamp (disabled) emits nothing.
pub(crate) fn emit_gate_done(fence_us: u64, posted: bool, outcome: &'static str) {
    if fence_us != 0 {
        emit_stage_at(
            fence_us,
            "pre-effect-gate-done",
            format_args!(" posted={} outcome={outcome}", u8::from(posted)),
        );
    }
}

/// One `*-done` wait record (`ax-readiness-done` / `control-lookup-done`)
/// from a caller-held start stamp. No stamp (disabled) emits nothing.
pub(crate) fn emit_wait_done(event: &str, site: &'static str, started_us: u64, outcome: &str) {
    if started_us != 0 {
        emit_stage(
            event,
            format_args!(
                " site={site} wait_us={} outcome={outcome}",
                crate::stage_timing::now_us().saturating_sub(started_us)
            ),
        );
    }
}

/// One exact-arrival record for a route/target/outcome triple.
pub(crate) fn emit_arrival(route: &str, target: u64, outcome: &'static str) {
    emit_stage(
        "arrival-verified",
        format_args!(" route={route} target={target} outcome={outcome}"),
    );
}

/// Clear the identity once the job's synchronous phase ends. The detached
/// sampler owns a clone, so post-job samples keep their key; later non-select
/// work on this thread is never misattributed. Disabled: one flag load.
pub(crate) fn end_select() {
    if !enabled() {
        return;
    }
    SELECT_IDENTITY.with(|cell| *cell.borrow_mut() = None);
    #[cfg(target_os = "macos")]
    ACTIVE_PRESS.with(|cell| *cell.borrow_mut() = None);
}

fn with_identity(f: impl FnOnce(IdentityRef<'_>)) {
    if !enabled() {
        return;
    }
    SELECT_IDENTITY.with(|cell| {
        let slot = cell.borrow();
        if let Some(identity) = slot.as_ref() {
            f(identity.view());
        }
    });
}

pub(crate) fn scoped_identity() -> Option<Identity> {
    if !enabled() {
        return None;
    }
    SELECT_IDENTITY.with(|cell| cell.borrow().clone())
}

fn monotonic_ms() -> u64 {
    crate::stage_timing::now_us() / 1_000
}

/// Stop/wake pair shared by the sampler slot and the one worker it owns.
/// The worker checks it at the loop top and waits on it between samples, so
/// cancellation wakes a timed wait instead of burning the full cadence.
#[cfg(target_os = "macos")]
struct SamplerStop {
    stopped: Mutex<bool>,
    wake: Condvar,
}

#[cfg(target_os = "macos")]
impl SamplerStop {
    fn new() -> Self {
        Self {
            stopped: Mutex::new(false),
            wake: Condvar::new(),
        }
    }

    fn request_stop(&self) {
        *self
            .stopped
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = true;
        self.wake.notify_all();
    }

    fn stopped(&self) -> bool {
        *self
            .stopped
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    /// Wait up to `timeout` for a stop; true when one was requested.
    fn wait(&self, timeout: Duration) -> bool {
        let mut stopped = self
            .stopped
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if !*stopped {
            let (guard, _) = self
                .wake
                .wait_timeout(stopped, timeout)
                .unwrap_or_else(|error| error.into_inner());
            stopped = guard;
        }
        *stopped
    }
}

/// The trace owns at most one sampler across presses and until scope exit.
#[cfg(target_os = "macos")]
struct SamplerHandle {
    stop: Arc<SamplerStop>,
    join: Option<JoinHandle<()>>,
}

#[cfg(target_os = "macos")]
impl SamplerHandle {
    fn stop_and_join(&mut self) {
        self.stop.request_stop();
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

#[cfg(target_os = "macos")]
impl Drop for SamplerHandle {
    fn drop(&mut self) {
        self.stop_and_join();
    }
}

/// Single-slot ownership of the trace's sampler. One gate serializes replace
/// and scope stop, including their stop/join; the worker never acquires it,
/// so cancellation cannot deadlock on state the sampler must take. Holding
/// the gate across replace's join/spawn is what makes slot handoff total.
#[cfg(target_os = "macos")]
struct SamplerSlot {
    active: Mutex<Option<SamplerHandle>>,
}

#[cfg(target_os = "macos")]
impl SamplerSlot {
    const fn new() -> Self {
        Self {
            active: Mutex::new(None),
        }
    }

    /// Retire the previous worker, then spawn and install this press's
    /// worker, all under the slot gate. The worker never acquires the gate,
    /// so holding it across the stop/join cannot deadlock and scope exit can
    /// never observe a half-replaced slot. `armed` is re-checked under the
    /// gate after the spawn so a scope exit either owns this handle or
    /// prevents it.
    fn replace(
        &self,
        mut armed: impl FnMut() -> bool,
        spawn: impl FnOnce(Arc<SamplerStop>) -> std::io::Result<JoinHandle<()>>,
    ) -> std::io::Result<()> {
        let mut active = self
            .active
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if !armed() {
            return Ok(());
        }
        if let Some(mut previous) = active.take() {
            // Join before spawning so two trace workers never overlap. The
            // join latency is one in-flight bounded AX/CG/SLS read.
            previous.stop_and_join();
        }
        let stop = Arc::new(SamplerStop::new());
        let join = spawn(Arc::clone(&stop))?;
        let mut handle = SamplerHandle {
            stop,
            join: Some(join),
        };
        if !armed() {
            handle.stop_and_join();
            return Ok(());
        }
        *active = Some(handle);
        Ok(())
    }

    /// Scope exit: take the owned worker out of the slot before stopping and
    /// joining it. Holding the gate here makes the handoff with a concurrent
    /// [`replace`] total: the worker itself never touches it.
    fn stop_all(&self) {
        let mut active = self
            .active
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if let Some(mut previous) = active.take() {
            previous.stop_and_join();
        }
    }
}

#[cfg(target_os = "macos")]
static ACTIVE_SAMPLER: SamplerSlot = SamplerSlot::new();

#[cfg(target_os = "macos")]
fn stop_active_sampler() {
    ACTIVE_SAMPLER.stop_all();
}

// Record grammar (one line per event, all on the common monotonic clock):
//   tiler-diag stage=mc-presentation ms=<u64> op=op-N|action=<id> event=<...>
// Timing events add us=<u64> (same origin; ms kept). Native per-output
// stages carry out=<output>; the core acknowledgement is per press.
//   core-select-ack [input_us=] (command execution, not native application)
//   issue (first native effect authorization stamp, emitted after the call)
//   stale-refusal (genuine stale-source refusal, not unissued supersession)
//   submit outcome= | owner-start [outcome=cancelled-before-dispatch]
//   main-ticket-enqueue ticket= kind= [pid=] scope= request_wait_us=
//   main-ticket-claim    ticket= kind= [pid=] scope= enqueue_us= wait_us=
//                        body_us=<full body> cadence_overlap_us=<overlap>
//   main-ticket-refused  ticket= kind= [pid=] scope= enqueue_us= wait_us=
//                        outcome=*-before-call (never claimed)
//   main-ticket-return   ticket= kind= [pid=] scope= enqueue_us=
//                        claim_us= wait_us= outcome= [sent=]
//                        (at callback completion; call = us - claim_us)
//   pre-effect-gate-done posted= outcome= (stamp = actual final fence;
//                        emitted after its post or proven no-post)
//   mc-launch-call-start/-return ticket= kind= scope= [sent=] [call_us=]
//   ax-readiness-done site=open-poll|dual-open|child wait_us= outcome=
//   control-lookup-done site=add|list wait_us= outcome=
//   post route= target= ... (actual post return only)
//   arrival-verified route= target= outcome=arrived|noop
//   settlement site=owner|owner-poll outcome= [total_us=]
// For a measured burst, match core acknowledgements by op, native stages
// by (op, out), and take successive issue/arrival stamps in actuator order.
// Count stale-refusal records and posts for discarded intermediate targets
// inside the selected burst, excluding the already-issued entry effect and
// the converging target. These diagnostics never establish native authority.
// Use press_ms to join repeated operation-less actions: every press-attempt,
// arrival, and sampler line carries the press instant.
// Events and their fields:
//   launch-attempt phase=open|close
//   launch-result  phase=open|close sent=0|1
//   press-attempt  target=<SID> display=<CG display id> uuid=<pinned UUID>
//                  press_ms=<u64>
//   press-result   result=ok | result=refused cause=<kAXError token>
//   close-decision verified=0|1 present=present|absent|unreadable|skipped
//                  choice=done|toggle|await
//   dismiss        result=verified|timeout
//   relaunch       choice=toggle|none|unreadable
//   verified-close site=relaunch|retry (the exact successful read site; no
//                  new native read)
//   finish         mc_open=0|1 close_error=0|1
//   arrival        sid=<SID> display=<CG display id> since_press_ms=<u64>
//                  press_ms=<u64> (recorded once, by whichever lane read the
//                  target as current first, at that read's instant)
//   sample         display=<CG display id> since_press_ms=<u64>
//                  since_arrival_ms=none|<u64> press_ms=<u64>
//                  ax=present|absent|unreadable (pinned display's mc.display)
//                  owner=<surface owning a present tree, else last verified>
//                  owner=windowmanager|dock|unknown
//                  wm=present|absent|unreadable (exact WindowManager PID,
//                  layer>=0, intersecting the pinned display)
//                  wm_windows=<wid:onscreen,...>|none (exact matches; the
//                  CG basic inventory is ALL windows, so onscreen is the
//                  kCGWindowIsOnscreen flag, never assumed)
//                  wallpaper|finder|menubar=onscreen|offscreen|absent|unreadable
//                  native=arrived|pending|unreadable
//   sampler        result=unavailable reason=spawn-failed |
//                  result=closed reason=display-bounds|cancelled|after-arrival|no-arrival
//                  display=<CG display id> press_ms=<u64> [samples=<u64>]
//                  [soft_timeout=0|1] (a sample started inside the post-arrival
//                  window but returned after it; `cancelled` is a replaced
//                  press or trace-scope exit)
// The worker exists so the select lane does not sample: it only observes
// read-only AX/CG/SLS/OS state, keeps target-display windows only, and never
// posts, retries, or decides. The select lane records the attempt, presses,
// and only then starts/replaces the one owned worker, so a refused press
// starts none. Each accepted press gets its own bounded window; a later
// press cancels and joins the previous worker before its own starts.
fn emit(identity: IdentityRef<'_>, event: &str, fields: std::fmt::Arguments<'_>) {
    emit_at(monotonic_ms(), identity, event, fields);
}

/// `fmt::Write` adapter over the locked stderr (`StderrLock` itself only
/// implements `io::Write`), so production emission uses the one
/// formatter above with no intermediate buffer.
struct IoSink<'a>(std::io::StderrLock<'a>);

impl std::fmt::Write for IoSink<'_> {
    fn write_str(&mut self, text: &str) -> std::fmt::Result {
        self.0
            .write_all(text.as_bytes())
            .map_err(|_| std::fmt::Error)
    }
}

fn emit_at(ms: u64, identity: IdentityRef<'_>, event: &str, fields: std::fmt::Arguments<'_>) {
    let (key, value) = identity.field();
    if let Some(output) = identity.output() {
        eprintln!(
            "tiler-diag stage={STAGE} ms={ms} {key}={value} out={output} event={event}{fields}"
        );
    } else {
        eprintln!("tiler-diag stage={STAGE} ms={ms} {key}={value} event={event}{fields}");
    }
}

/// The production timing-line formatter: writes one per-stage record
/// (classic ms stamp retained for existing readers, exact `us` added)
/// to any `fmt::Write` sink. Production emission writes it straight to
/// the locked stderr; tests write it to a `String` buffer.
pub(crate) fn write_timing_line(
    out: &mut impl std::fmt::Write,
    us: u64,
    identity: IdentityRef<'_>,
    event: &str,
    fields: std::fmt::Arguments<'_>,
) {
    let (key, value) = identity.field();
    let ms = us / 1_000;
    let _ = write!(
        out,
        "tiler-diag stage={STAGE} ms={ms} us={us} {key}={value}"
    );
    if let Some(output) = identity.output() {
        let _ = write!(out, " out={output}");
    }
    let _ = write!(out, " event={event}{fields}");
}

fn emit_timing_at(
    us: u64,
    identity: IdentityRef<'_>,
    event: &str,
    fields: std::fmt::Arguments<'_>,
) {
    #[cfg(test)]
    if CAPTURE.with(|capture| {
        let mut capture = capture.borrow_mut();
        if let Some(out) = capture.as_mut() {
            write_timing_line(out, us, identity, event, fields);
            out.push('\n');
            true
        } else {
            false
        }
    }) {
        return;
    }
    let stderr = std::io::stderr();
    let mut sink = IoSink(stderr.lock());
    write_timing_line(&mut sink, us, identity, event, fields);
    let _ = std::fmt::Write::write_str(&mut sink, "\n");
}

/// Emit one per-stage timing record at a captured instant under this
/// thread's select identity. Disabled or unscoped: one flag load.
pub(crate) fn emit_stage_at(us: u64, event: &str, fields: std::fmt::Arguments<'_>) {
    with_identity(|identity| emit_timing_at(us, identity, event, fields));
}

/// Emit one per-stage timing record at the current instant under this
/// thread's select identity. Disabled or unscoped: one flag load.
pub(crate) fn emit_stage(event: &str, fields: std::fmt::Arguments<'_>) {
    with_identity(|identity| {
        emit_timing_at(crate::stage_timing::now_us(), identity, event, fields)
    });
}

/// Emit under an explicit identity at a captured instant (stamps taken
/// under a lock, emitted after it drops). Disabled: one flag load.
pub(crate) fn emit_stage_at_for(
    us: u64,
    identity: &Identity,
    event: &str,
    fields: std::fmt::Arguments<'_>,
) {
    if enabled() {
        emit_timing_at(us, identity.view(), event, fields);
    }
}

/// Emit an engine-side stage by exact operation without owning a trace identity.
pub(crate) fn emit_operation_stage_at(
    us: u64,
    operation: &str,
    event: &str,
    fields: std::fmt::Arguments<'_>,
) {
    if enabled() {
        emit_timing_at(us, IdentityRef::Operation(operation), event, fields);
    }
}

/// An NSWorkspace Mission Control launch is about to be attempted.
pub(crate) fn launch_attempt(phase: &'static str) {
    with_identity(|identity| emit(identity, "launch-attempt", format_args!(" phase={phase}")));
}

/// The launch call returned: `sent` is the actual boolean result.
pub(crate) fn launch_result(phase: &'static str, sent: bool) {
    with_identity(|identity| {
        emit(
            identity,
            "launch-result",
            format_args!(" phase={phase} sent={}", u8::from(sent)),
        )
    });
}

/// The post-press close decision and the presence evidence behind it.
pub(crate) fn close_decision(verified: bool, present: Option<bool>, choice: &'static str) {
    with_identity(|identity| {
        let present = match (verified, present) {
            (true, _) => "skipped",
            (false, Some(true)) => "present",
            (false, Some(false)) => "absent",
            (false, None) => "unreadable",
        };
        emit(
            identity,
            "close-decision",
            format_args!(
                " verified={} present={present} choice={choice}",
                u8::from(verified)
            ),
        )
    });
}

/// The dismissal lane ended: verified absence sample or the 2 s timeout.
pub(crate) fn dismissal(result: &'static str) {
    with_identity(|identity| emit(identity, "dismiss", format_args!(" result={result}")));
}

/// The close lane's relaunch choice after a dismissal timeout.
pub(crate) fn relaunch(choice: &'static str) {
    with_identity(|identity| emit(identity, "relaunch", format_args!(" choice={choice}")));
}

/// A close was verified absent at the exact successful read site: the
/// post-timeout relaunch's close or the terminal re-read after a failed
/// close attempt. No native read is issued here; the caller just observed
/// the verdict.
pub(crate) fn verified_close(site: &'static str) {
    with_identity(|identity| emit(identity, "verified-close", format_args!(" site={site}")));
}

/// Terminal `finish_press` outcome.
pub(crate) fn finish(mc_open: bool, close_error: bool) {
    with_identity(|identity| {
        emit(
            identity,
            "finish",
            format_args!(
                " mc_open={} close_error={}",
                u8::from(mc_open),
                u8::from(close_error)
            ),
        )
    });
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Presence {
    Present,
    Absent,
    Unreadable,
}

impl Presence {
    fn token(self) -> &'static str {
        match self {
            Self::Present => "present",
            Self::Absent => "absent",
            Self::Unreadable => "unreadable",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ShellState {
    Onscreen,
    Offscreen,
    Absent,
    Unreadable,
}

impl ShellState {
    pub(crate) fn token(self) -> &'static str {
        match self {
            Self::Onscreen => "onscreen",
            Self::Offscreen => "offscreen",
            Self::Absent => "absent",
            Self::Unreadable => "unreadable",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NativeState {
    Arrived,
    Pending,
    Unreadable,
}

impl NativeState {
    fn token(self) -> &'static str {
        match self {
            Self::Arrived => "arrived",
            Self::Pending => "pending",
            Self::Unreadable => "unreadable",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ShellRole {
    Wallpaper,
    FinderDesktop,
    MenuBar,
}

/// Plain-data window evidence kept target-display only. `role` is the exact
/// owner/layer proof; `owner_unreadable` means neither the bundle nor the
/// executable could be read, so absence of the role cannot be proven.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ShellWindowSample {
    role: Option<ShellRole>,
    on_target: bool,
    onscreen: bool,
    owner_unreadable: bool,
}

fn shell_state(windows: &[ShellWindowSample], wanted: ShellRole) -> ShellState {
    let mut found = false;
    let mut onscreen = false;
    let mut unknown_owner = false;
    for window in windows.iter().filter(|window| window.on_target) {
        if window.role == Some(wanted) {
            found = true;
            onscreen |= window.onscreen;
        } else if window.role.is_none() && window.owner_unreadable {
            unknown_owner = true;
        }
    }
    if found {
        if onscreen {
            ShellState::Onscreen
        } else {
            ShellState::Offscreen
        }
    } else if unknown_owner {
        ShellState::Unreadable
    } else {
        ShellState::Absent
    }
}

/// First observed native target SID on the exact pinned display row. A
/// missing or duplicated UUID row is unreadable evidence, never a guess.
fn target_arrival(snapshot: &TopologySnapshot, uuid: &str, sid: u64) -> NativeState {
    let mut rows = snapshot
        .displays
        .iter()
        .filter(|display| display.identifier.as_deref() == Some(uuid));
    let Some(row) = rows.next() else {
        return NativeState::Unreadable;
    };
    if rows.next().is_some() {
        return NativeState::Unreadable;
    }
    match row.current {
        Some(current) if current == sid => NativeState::Arrived,
        Some(_) => NativeState::Pending,
        None => NativeState::Unreadable,
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Rect {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

impl Rect {
    fn intersects(self, other: Self) -> bool {
        let left = self.x.max(other.x);
        let right = (self.x + self.w).min(other.x + other.w);
        let top = self.y.max(other.y);
        let bottom = (self.y + self.h).min(other.y + other.h);
        right > left && bottom > top
    }
}

#[cfg(target_os = "macos")]
impl From<crate::ffi::CgBounds> for Rect {
    fn from(bounds: crate::ffi::CgBounds) -> Self {
        Self {
            x: bounds.x,
            y: bounds.y,
            w: bounds.w,
            h: bounds.h,
        }
    }
}

#[cfg(target_os = "macos")]
impl From<Rect> for crate::ffi::CgBounds {
    fn from(rect: Rect) -> Self {
        Self {
            x: rect.x,
            y: rect.y,
            w: rect.w,
            h: rect.h,
        }
    }
}

struct Sample {
    ax: Presence,
    owner: &'static str,
    wm: Presence,
    /// Exact WindowManager windows on the pinned display: `(wid, onscreen)`.
    wm_windows: Vec<(u32, bool)>,
    wallpaper: ShellState,
    finder: ShellState,
    menubar: ShellState,
    native: NativeState,
}

/// Pure sampler pacing: no-arrival keeps sampling until the existing action
/// bound; once arrival is known the post-arrival window is never extended by
/// starting another sample. A sample started inside the window but returning
/// after it is an in-flight soft timeout, reported once.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SamplerStep {
    Sample,
    Close {
        reason: &'static str,
        soft_timeout: bool,
    },
}

fn sampler_step(
    now_ms: u64,
    start_ms: u64,
    first_arrival_ms: Option<u64>,
    last_sample: Option<(u64, u64)>,
) -> SamplerStep {
    match first_arrival_ms {
        Some(arrival) => {
            let deadline = arrival.saturating_add(AFTER_ARRIVAL_MS);
            if now_ms < deadline {
                SamplerStep::Sample
            } else {
                let soft_timeout = last_sample
                    .is_some_and(|(started, ended)| started < deadline && ended > deadline);
                SamplerStep::Close {
                    reason: "after-arrival",
                    soft_timeout,
                }
            }
        }
        None => {
            if now_ms.saturating_sub(start_ms) < crate::mc_probe::MC_ACTION_TIMEOUT_MS {
                SamplerStep::Sample
            } else {
                SamplerStep::Close {
                    reason: "no-arrival",
                    soft_timeout: false,
                }
            }
        }
    }
}

/// First-arrival cell shared by the select lane and the detached sampler for
/// one press. `first_ms` is set once, by whichever observer read the target
/// as current first, at that read's own instant.
#[cfg(target_os = "macos")]
struct ArrivalCell {
    identity: Identity,
    target_sid: u64,
    cgid: u32,
    uuid: String,
    start_ms: u64,
    first_ms: Mutex<Option<u64>>,
}

/// One AX press about to be attempted; holds what the result line and the
/// detached sampler need without borrowing thread-local state.
#[cfg(target_os = "macos")]
#[derive(Clone)]
pub(crate) struct PressTrace {
    cell: Arc<ArrivalCell>,
}

#[cfg(target_os = "macos")]
impl PressTrace {
    fn new(identity: Identity, target_sid: u64, cgid: u32, uuid: &str, start_ms: u64) -> Self {
        Self {
            cell: Arc::new(ArrivalCell {
                identity,
                target_sid,
                cgid,
                uuid: uuid.to_owned(),
                start_ms,
                first_ms: Mutex::new(None),
            }),
        }
    }

    fn record_arrival(&self, state: NativeState, at_ms: u64) {
        if state != NativeState::Arrived {
            return;
        }
        let mut first = self
            .cell
            .first_ms
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if first.is_some() {
            return;
        }
        *first = Some(at_ms);
        drop(first);
        emit_at(
            at_ms,
            self.cell.identity.view(),
            "arrival",
            format_args!(
                " sid={} display={} since_press_ms={} press_ms={}",
                self.cell.target_sid,
                self.cell.cgid,
                at_ms.saturating_sub(self.cell.start_ms),
                self.cell.start_ms
            ),
        );
    }

    fn first_arrival_ms(&self) -> Option<u64> {
        *self
            .cell
            .first_ms
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    /// Start this press's sampler after the AX press was accepted. A refused
    /// press never reaches here, so it allocates nothing and spawns nothing.
    fn start_sampler(&self) {
        if !enabled() {
            return;
        }
        let worker = self.clone();
        let result = ACTIVE_SAMPLER.replace(enabled, |stop| {
            std::thread::Builder::new()
                .name("mc-presentation-sample".to_owned())
                .spawn(move || worker.run(stop))
        });
        if result.is_err() {
            emit(
                self.cell.identity.view(),
                "sampler",
                format_args!(
                    " result=unavailable reason=spawn-failed display={} press_ms={}",
                    self.cell.cgid, self.cell.start_ms
                ),
            );
        }
    }
}

/// Observe one lane SLS snapshot for the active press without reading
/// anything new. The first arrival wins at this read's instant; later
/// observations are no-ops.
#[cfg(target_os = "macos")]
pub(crate) fn observe_arrival(snapshot: &TopologySnapshot) {
    if !enabled() {
        return;
    }
    ACTIVE_PRESS.with(|cell| {
        let active = cell.borrow();
        let Some(trace) = active.as_ref() else {
            return;
        };
        let at_ms = monotonic_ms();
        let state = target_arrival(snapshot, &trace.cell.uuid, trace.cell.target_sid);
        trace.record_arrival(state, at_ms);
    });
}

/// Emit the AX press attempt and remember this press for arrival evidence.
/// The sampler starts only from [`press_result`] on an accepted press.
/// Disabled or unscoped: no probe, no thread, no allocation, `None`.
#[cfg(target_os = "macos")]
pub(crate) fn start_press(target_sid: u64, cgid: u32, uuid: &str) -> Option<PressTrace> {
    let identity = scoped_identity()?;
    let start_ms = monotonic_ms();
    emit(
        identity.view(),
        "press-attempt",
        format_args!(" target={target_sid} display={cgid} uuid={uuid} press_ms={start_ms}"),
    );
    let trace = PressTrace::new(identity, target_sid, cgid, uuid, start_ms);
    ACTIVE_PRESS.with(|cell| *cell.borrow_mut() = Some(trace.clone()));
    Some(trace)
}

/// Emit the actual AX result. `None` on success, the exact AX error code on
/// refusal. Only an accepted press starts the sampler.
#[cfg(target_os = "macos")]
pub(crate) fn press_result(trace: Option<&PressTrace>, code: Option<i32>) {
    press_result_with(trace, code, PressTrace::start_sampler);
}

/// Testable seam for the accepted/refused split: the spawn action runs only
/// for `code == None`, so a refusal is proven to start no worker.
#[cfg(target_os = "macos")]
fn press_result_with(
    trace: Option<&PressTrace>,
    code: Option<i32>,
    start: impl FnOnce(&PressTrace),
) {
    let Some(trace) = trace else {
        return;
    };
    match code {
        None => {
            emit(
                trace.cell.identity.view(),
                "press-result",
                format_args!(" result=ok"),
            );
            start(trace);
        }
        Some(code) => {
            let cause = crate::ffi::ax_error_name(code);
            emit(
                trace.cell.identity.view(),
                "press-result",
                format_args!(" result=refused cause={cause}"),
            );
        }
    }
}

#[cfg(target_os = "macos")]
fn owner_token(owner: Option<crate::mc_probe::McSurface>) -> &'static str {
    match owner {
        Some(crate::mc_probe::McSurface::WindowManager) => "windowmanager",
        Some(crate::mc_probe::McSurface::Dock) => "dock",
        None => "unknown",
    }
}

#[cfg(target_os = "macos")]
fn target_display_rect(cgid: u32) -> Option<Rect> {
    let bounds = objc2_core_graphics::CGDisplayBounds(cgid);
    let rect = Rect {
        x: bounds.origin.x,
        y: bounds.origin.y,
        w: bounds.size.width,
        h: bounds.size.height,
    };
    (rect.w > 0.0 && rect.h > 0.0).then_some(rect)
}

#[cfg(target_os = "macos")]
fn menu_bar_layer() -> i32 {
    use objc2_core_graphics::{CGWindowLevelForKey, CGWindowLevelKey};
    CGWindowLevelForKey(CGWindowLevelKey::MainMenuWindowLevelKey)
}

/// Exact owner evidence for one on-target window. The bundle is read for
/// every owner; the executable is read only when the bundle is unreadable
/// (the WindowServer menu bar has no bundle), and normalized only for the
/// exact compositor identity.
#[cfg(target_os = "macos")]
pub(crate) struct OwnerFacts {
    pub(crate) bundle: Option<String>,
    pub(crate) exe: Option<String>,
}

#[cfg(target_os = "macos")]
fn classify_shell_window(
    layer: i32,
    facts: &OwnerFacts,
    menu_level: i32,
) -> (Option<ShellRole>, bool) {
    let wallpaper = facts.bundle.as_deref() == Some(WALLPAPER_AGENT_BUNDLE)
        || facts.exe.as_deref() == Some(WALLPAPER_AGENT_EXE);
    if wallpaper && layer < 0 {
        (Some(ShellRole::Wallpaper), false)
    } else if (facts.bundle.as_deref() == Some(crate::owned_recovery::FINDER_BUNDLE_ID)
        || facts.exe.as_deref() == Some(crate::owned_recovery::FINDER_EXE))
        && layer == crate::owned_recovery::FINDER_DESKTOP_LAYER
    {
        (Some(ShellRole::FinderDesktop), false)
    } else if facts.exe.as_deref() == Some(crate::mc_probe::WINDOWSERVER_EXE) && layer == menu_level
    {
        (Some(ShellRole::MenuBar), false)
    } else {
        let unknown = facts.bundle.is_none() && facts.exe.is_none();
        (None, unknown)
    }
}

/// Classify only windows intersecting the targeted display, so a same-role
/// window on another display never contaminates the state. A CG read
/// failure is unreadable for all three roles; a readable list with an
/// unreadable owner and no exact match stays unreadable rather than absent.
#[cfg(target_os = "macos")]
fn shell_states_with_processes(
    windows: &[crate::ffi::CgWindowBasic],
    display: Rect,
    processes: &crate::mc_lifecycle::live::ProcessIdentityTable,
) -> (ShellState, ShellState, ShellState) {
    let facts = owner_facts_processes(windows, display, processes);
    shell_states_from(windows, display.into(), &facts)
}

/// Fixture shell-role read: the preserved bundle-first owner lookup over the
/// running-application table. It shares only the pure classification with
/// the trace, so fixture acceptance keeps its original evidence source.
#[cfg(target_os = "macos")]
fn shell_states_bundles(
    windows: &[crate::ffi::CgWindowBasic],
    display: Rect,
) -> (ShellState, ShellState, ShellState) {
    let facts = owner_facts_bundles(windows, display);
    shell_states_from(windows, display.into(), &facts)
}

/// Original bundle-first owner facts. The executable is read only when the
/// bundle is unreadable (the WindowServer menu bar has no bundle).
#[cfg(target_os = "macos")]
fn owner_facts_bundles(
    windows: &[crate::ffi::CgWindowBasic],
    display: Rect,
) -> BTreeMap<u32, OwnerFacts> {
    let pids: BTreeSet<u32> = windows
        .iter()
        .filter(|window| display.intersects(Rect::from(window.bounds)))
        .map(|window| window.pid)
        .collect();
    let bundles: BTreeMap<i32, String> = crate::ffi::running_apps()
        .into_iter()
        .filter(|(_, bundle)| !bundle.is_empty())
        .collect();
    let mut facts: BTreeMap<u32, OwnerFacts> = BTreeMap::new();
    for pid in pids {
        let bundle = bundles.get(&(pid as i32)).cloned();
        let exe = if bundle.is_none() {
            crate::ffi::process_executable_path(pid as i32)
                .filter(|path| !path.is_empty())
                .and_then(|path| crate::mc_probe::normalize_windowserver_alias(Some(path)).0)
        } else {
            None
        };
        facts.insert(pid, OwnerFacts { bundle, exe });
    }
    facts
}

/// Owner facts for the windows intersecting one display, from the same
/// fresh libproc executable table the sample already holds. No AppKit or
/// NSWorkspace read: a PID missing from the table stays unreadable, so its
/// role is never reported as absent.
#[cfg(target_os = "macos")]
fn owner_facts_processes(
    windows: &[crate::ffi::CgWindowBasic],
    display: Rect,
    processes: &crate::mc_lifecycle::live::ProcessIdentityTable,
) -> BTreeMap<u32, OwnerFacts> {
    windows
        .iter()
        .filter(|window| display.intersects(Rect::from(window.bounds)))
        .map(|window| window.pid)
        .collect::<BTreeSet<u32>>()
        .into_iter()
        .map(|pid| {
            let exe = processes.executable(pid as i32).map(|path| {
                // Only the compositor's versioned alias needs a canonical
                // match; every other PID keeps its exact libproc path with
                // no filesystem touch on the sampler thread.
                if path.contains("WindowServer") {
                    crate::mc_probe::normalize_windowserver_alias(Some(path.to_owned())).0
                } else {
                    Some(path.to_owned())
                }
            });
            let exe = exe.flatten();
            (pid, OwnerFacts { bundle: None, exe })
        })
        .collect()
}

/// Pure classification over an already-read inventory plus exact per-PID
/// owner facts. Offline tests supply both directly; the live fixture path
/// fills facts bundle-first and the trace fills them from libproc, sharing
/// only this function.
#[cfg(target_os = "macos")]
pub(crate) fn shell_states_from(
    windows: &[crate::ffi::CgWindowBasic],
    display: crate::ffi::CgBounds,
    facts: &BTreeMap<u32, OwnerFacts>,
) -> (ShellState, ShellState, ShellState) {
    let display = Rect::from(display);
    let on_target: Vec<&crate::ffi::CgWindowBasic> = windows
        .iter()
        .filter(|window| display.intersects(Rect::from(window.bounds)))
        .collect();
    let menu_level = menu_bar_layer();
    let samples: Vec<ShellWindowSample> = on_target
        .iter()
        .filter_map(|window| {
            let facts = facts.get(&window.pid)?;
            let (role, owner_unreadable) = classify_shell_window(window.layer, facts, menu_level);
            Some(ShellWindowSample {
                role,
                on_target: true,
                onscreen: window.onscreen,
                owner_unreadable,
            })
        })
        .collect();
    (
        shell_state(&samples, ShellRole::Wallpaper),
        shell_state(&samples, ShellRole::FinderDesktop),
        shell_state(&samples, ShellRole::MenuBar),
    )
}

/// Live shell-role read for one display against one shared inventory: the
/// exact reader the fixture uses. The trace sampler uses its own
/// executable-table lookup and shares only the pure classification.
#[cfg(target_os = "macos")]
pub(crate) fn shell_states_for(
    windows: &[crate::ffi::CgWindowBasic],
    display: crate::ffi::CgBounds,
) -> (ShellState, ShellState, ShellState) {
    shell_states_bundles(windows, Rect::from(display))
}

#[cfg(target_os = "macos")]
impl PressTrace {
    fn sample(&self, display: Rect, stop: &SamplerStop) -> Option<Sample> {
        // Native first and stamped immediately: a slow AX read must not
        // postpone the arrival instant or the post-arrival sampling window.
        // Any lane may be first; the shared cell records the actual reader.
        let native = match crate::mc_lifecycle::live::fresh_snapshot() {
            Ok(snapshot) => target_arrival(&snapshot, &self.cell.uuid, self.cell.target_sid),
            Err(_) => NativeState::Unreadable,
        };
        let native_ms = monotonic_ms();
        self.record_arrival(native, native_ms);
        if stop.stopped() {
            return None;
        }

        // One libproc snapshot and one title-free CG inventory serve the AX
        // owner, WindowManager presentation, and shell roles. Every identity
        // read is OS/CG/AX evidence; no NSWorkspace table is touched.
        let processes = crate::mc_lifecycle::live::trace_process_executables();
        let inventory = crate::ffi::cg_window_list_basic();
        let window_pids: BTreeSet<u32> = match &inventory {
            Ok(windows) => windows.iter().map(|window| window.pid).collect(),
            Err(_) => BTreeSet::new(),
        };
        if stop.stopped() {
            return None;
        }
        let ax_owner = match &processes {
            Ok(processes) => crate::mc_lifecycle::live::mc_display_presence(
                self.cell.cgid,
                processes,
                &window_pids,
            ),
            Err(_) => Err(crate::mc_probe::McError::Unsupported(
                "process executable table unreadable".to_owned(),
            )),
        };
        let (ax, sampled_owner) = match ax_owner {
            Ok(Some(owner)) => (Presence::Present, Some(owner)),
            Ok(None) => (Presence::Absent, None),
            Err(_) => (Presence::Unreadable, None),
        };
        let owner = owner_token(sampled_owner.or_else(crate::mc_probe::mc_owner));
        if stop.stopped() {
            return None;
        }
        // The list is ALL windows, so onscreen is read per matching window,
        // never assumed.
        let (wm, wm_windows) = match (&processes, &inventory) {
            (Ok(processes), Ok(windows)) => {
                match crate::mc_lifecycle::live::windowmanager_presentation_trace(
                    display.into(),
                    processes,
                    windows,
                    &window_pids,
                ) {
                    Some(windows) if !windows.is_empty() => (Presence::Present, windows),
                    Some(_) => (Presence::Absent, Vec::new()),
                    None => (Presence::Unreadable, Vec::new()),
                }
            }
            _ => (Presence::Unreadable, Vec::new()),
        };
        if stop.stopped() {
            return None;
        }
        let (wallpaper, finder, menubar) = match (&inventory, &processes) {
            (Ok(windows), Ok(processes)) => {
                shell_states_with_processes(windows, display, processes)
            }
            _ => (
                ShellState::Unreadable,
                ShellState::Unreadable,
                ShellState::Unreadable,
            ),
        };
        Some(Sample {
            ax,
            owner,
            wm,
            wm_windows,
            wallpaper,
            finder,
            menubar,
            native,
        })
    }

    fn emit_sample(&self, sample: &Sample, since_press_ms: u64, since_arrival: Option<u64>) {
        let since_arrival = since_arrival.map_or_else(|| "none".to_owned(), |ms| ms.to_string());
        let wm_windows = if sample.wm_windows.is_empty() {
            "none".to_owned()
        } else {
            sample
                .wm_windows
                .iter()
                .map(|(wid, onscreen)| format!("{wid}:{}", u8::from(*onscreen)))
                .collect::<Vec<_>>()
                .join(",")
        };
        emit(
            self.cell.identity.view(),
            "sample",
            format_args!(
                " display={} since_press_ms={since_press_ms} since_arrival_ms={since_arrival} press_ms={} ax={} owner={} wm={} wm_windows={wm_windows} wallpaper={} finder={} menubar={} native={}",
                self.cell.cgid,
                self.cell.start_ms,
                sample.ax.token(),
                sample.owner,
                sample.wm.token(),
                sample.wallpaper.token(),
                sample.finder.token(),
                sample.menubar.token(),
                sample.native.token(),
            ),
        );
    }

    fn emit_sampler_closed(&self, reason: &'static str, samples: u64, soft_timeout: bool) {
        emit(
            self.cell.identity.view(),
            "sampler",
            format_args!(
                " result=closed reason={reason} display={} press_ms={} samples={samples} soft_timeout={}",
                self.cell.cgid,
                self.cell.start_ms,
                u8::from(soft_timeout)
            ),
        );
    }

    fn run(self, stop: Arc<SamplerStop>) {
        let Some(display) = target_display_rect(self.cell.cgid) else {
            emit(
                self.cell.identity.view(),
                "sampler",
                format_args!(
                    " result=closed reason=display-bounds display={} press_ms={}",
                    self.cell.cgid, self.cell.start_ms
                ),
            );
            return;
        };
        self.run_loop(&stop, display, |trace, display| {
            trace.sample(display, &stop)
        });
    }

    /// One bounded per-press window. The stop token is checked before every
    /// sample and between its native/AX/CG phases, and the inter-sample wait
    /// is a wakeable timed wait, so cancellation never waits out a cadence.
    fn run_loop(
        &self,
        stop: &SamplerStop,
        display: Rect,
        mut sample: impl FnMut(&Self, Rect) -> Option<Sample>,
    ) {
        let mut samples = 0_u64;
        let mut last_sample: Option<(u64, u64)> = None;
        loop {
            if stop.stopped() {
                self.emit_sampler_closed("cancelled", samples, false);
                return;
            }
            let now = monotonic_ms();
            match sampler_step(
                now,
                self.cell.start_ms,
                self.first_arrival_ms(),
                last_sample,
            ) {
                SamplerStep::Sample => {}
                SamplerStep::Close {
                    reason,
                    soft_timeout,
                } => {
                    self.emit_sampler_closed(reason, samples, soft_timeout);
                    return;
                }
            }
            let started = monotonic_ms();
            let Some(sample) = sample(self, display) else {
                self.emit_sampler_closed("cancelled", samples, false);
                return;
            };
            let ended = monotonic_ms();
            samples += 1;
            let first = self.first_arrival_ms();
            self.emit_sample(
                &sample,
                ended.saturating_sub(self.cell.start_ms),
                first.map(|arrival| ended.saturating_sub(arrival)),
            );
            last_sample = Some((started, ended));
            // Never sleep past the window this sampler may close on; the
            // next loop top stops starting samples at the deadline.
            let now = monotonic_ms();
            let wait_ms = match first {
                Some(arrival) => {
                    let after = now.saturating_sub(arrival);
                    (after < AFTER_ARRIVAL_MS).then(|| (AFTER_ARRIVAL_MS - after).min(SAMPLE_MS))
                }
                None => (now.saturating_sub(self.cell.start_ms)
                    < crate::mc_probe::MC_ACTION_TIMEOUT_MS)
                    .then_some(SAMPLE_MS),
            };
            if let Some(ms) = wait_ms
                && stop.wait(Duration::from_millis(ms))
            {
                self.emit_sampler_closed("cancelled", samples, false);
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        IdentityRef, NativeState, Rect, SamplerStep, ShellRole, ShellState, ShellWindowSample,
        sampler_step, shell_state, target_arrival, write_timing_line,
    };
    use crate::mc_probe::{DisplaySpaces, TopologySnapshot};

    #[test]
    fn wire_trace_accounts_for_all_press_latency_and_wasted_work_in_a_burst() {
        // One already-issued effect, two superseded presses (one actually
        // posts and one genuinely refuses), and the converging effect.
        // An `issue` line may be emitted after the corresponding post; a
        // concurrent sibling row for the same command is not our arrival.
        let mut log = String::new();
        for (seq, input, ack) in [
            (7, 990, 1_020),
            (8, 1_055, 1_080),
            (9, 1_090, 1_100),
            (10, 1_130, 1_145),
        ] {
            let operation = format!("op-{seq}");
            write_timing_line(
                &mut log,
                ack,
                IdentityRef::Operation(&operation),
                "core-select-ack",
                format_args!(" input_us={input}"),
            );
            log.push('\n');
        }
        for (op, output, event, stamp) in [
            ("op-7", "out-a", "post", 1_060),
            ("op-7", "out-a", "issue", 1_050),
            ("op-7", "out-b", "arrival-verified", 1_075),
            ("op-7", "out-a", "arrival-verified", 1_115),
            ("op-8", "out-a", "issue", 1_120),
            ("op-8", "out-a", "post", 1_125),
            ("op-8", "out-a", "arrival-verified", 1_140),
            ("op-9", "out-a", "stale-refusal", 1_141),
            ("op-10", "out-a", "issue", 1_150),
            ("op-10", "out-a", "post", 1_169),
            ("op-10", "out-a", "arrival-verified", 1_200),
        ] {
            write_timing_line(
                &mut log,
                stamp,
                IdentityRef::OperationOnOutput(op, output),
                event,
                format_args!(""),
            );
            log.push('\n');
        }

        let mut acknowledgements = std::collections::BTreeMap::new();
        let mut issues = std::collections::BTreeMap::new();
        let mut arrivals = std::collections::BTreeMap::new();
        let mut stale_refusals = 0;
        let mut wasted_posts = 0;
        for line in log.lines() {
            let fields: std::collections::HashMap<_, _> = line
                .split_whitespace()
                .filter_map(|word| word.split_once('='))
                .collect();
            assert_eq!(fields["stage"], "mc-presentation");
            let us = fields["us"].parse::<u64>().expect("stage stamp");
            let op = fields["op"];
            if fields["event"] == "core-select-ack" {
                let input = fields["input_us"].parse::<u64>().expect("input stamp");
                acknowledgements.insert(op, (input, us));
            } else if fields["out"] == "out-a" {
                match fields["event"] {
                    "issue" => {
                        issues.insert(op, us);
                    }
                    "arrival-verified" => {
                        arrivals.insert(op, us);
                    }
                    "stale-refusal" => stale_refusals += 1,
                    "post" if op != "op-7" && op != "op-10" => wasted_posts += 1,
                    _ => {}
                }
            }
        }
        let input_to_core: Vec<_> = ["op-7", "op-8", "op-9", "op-10"]
            .map(|op| {
                let (input, core) = acknowledgements[op];
                core - input
            })
            .into();
        let issued_ops = ["op-7", "op-8", "op-10"];
        let core_to_issue = issued_ops.map(|op| issues[op] - acknowledgements[op].1);
        let issue_to_verified = issued_ops.map(|op| arrivals[op] - issues[op]);
        let verified_to_next_issue: Vec<_> = issued_ops
            .windows(2)
            .map(|ops| issues[ops[1]] - arrivals[ops[0]])
            .collect();
        assert_eq!(input_to_core, [30, 25, 10, 15]);
        assert_eq!(core_to_issue, [30, 40, 5]);
        assert_eq!(issue_to_verified, [65, 20, 50]);
        assert_eq!(verified_to_next_issue, [5, 10]);
        assert_eq!((stale_refusals, wasted_posts), (1, 1));
    }

    fn window(
        role: Option<ShellRole>,
        on_target: bool,
        onscreen: bool,
        owner_unreadable: bool,
    ) -> ShellWindowSample {
        ShellWindowSample {
            role,
            on_target,
            onscreen,
            owner_unreadable,
        }
    }

    #[test]
    fn shell_state_separates_absent_unreadable_offscreen_and_other_display() {
        let windows = [
            window(Some(ShellRole::Wallpaper), true, true, false),
            window(Some(ShellRole::FinderDesktop), true, false, false),
        ];
        assert_eq!(
            shell_state(&windows, ShellRole::Wallpaper),
            ShellState::Onscreen
        );
        assert_eq!(
            shell_state(&windows, ShellRole::FinderDesktop),
            ShellState::Offscreen
        );
        assert_eq!(
            shell_state(&windows, ShellRole::MenuBar),
            ShellState::Absent
        );

        // A matching window on the other display never contaminates this one.
        let other_display = [window(Some(ShellRole::MenuBar), false, true, false)];
        assert_eq!(
            shell_state(&other_display, ShellRole::MenuBar),
            ShellState::Absent
        );

        // An unreadable owner on this display cannot prove absence.
        let unreadable = [window(None, true, true, true)];
        assert_eq!(
            shell_state(&unreadable, ShellRole::MenuBar),
            ShellState::Unreadable
        );

        // A readable non-matching owner stays a proven absence.
        let known_other = [window(None, true, true, false)];
        assert_eq!(
            shell_state(&known_other, ShellRole::MenuBar),
            ShellState::Absent
        );
    }

    #[test]
    fn touching_display_edges_do_not_count_as_intersection() {
        let primary = Rect {
            x: 0.0,
            y: 0.0,
            w: 2240.0,
            h: 1260.0,
        };
        let secondary_edge = Rect {
            x: 2240.0,
            y: 0.0,
            w: 2240.0,
            h: 1260.0,
        };
        assert!(!primary.intersects(secondary_edge));
        let straddling = Rect {
            x: 2200.0,
            y: 0.0,
            w: 100.0,
            h: 100.0,
        };
        assert!(primary.intersects(straddling));
    }

    #[test]
    fn sampler_stops_starting_at_deadline_and_marks_in_flight_soft_timeout() {
        // No arrival: sample until the existing eight-second action bound.
        assert_eq!(sampler_step(7_999, 0, None, None), SamplerStep::Sample);
        assert_eq!(
            sampler_step(8_000, 0, None, None),
            SamplerStep::Close {
                reason: "no-arrival",
                soft_timeout: false,
            }
        );

        // Inside the two-second post-arrival window, sample.
        assert_eq!(
            sampler_step(2_999, 100, Some(1_000), None),
            SamplerStep::Sample
        );

        // At the deadline no new sample starts. A sample that returned
        // before the deadline is not a soft timeout; one started inside the
        // window but returned after it is.
        assert_eq!(
            sampler_step(3_000, 100, Some(1_000), Some((2_500, 2_900))),
            SamplerStep::Close {
                reason: "after-arrival",
                soft_timeout: false,
            }
        );
        assert_eq!(
            sampler_step(3_050, 100, Some(1_000), Some((2_900, 3_010))),
            SamplerStep::Close {
                reason: "after-arrival",
                soft_timeout: true,
            }
        );
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn shell_role_requires_the_exact_owner_and_layer() {
        let wallpaper = super::OwnerFacts {
            bundle: Some(super::WALLPAPER_AGENT_BUNDLE.to_owned()),
            exe: None,
        };
        assert_eq!(
            super::classify_shell_window(-2_147_483_625, &wallpaper, 24),
            (Some(ShellRole::Wallpaper), false)
        );
        assert_eq!(
            super::classify_shell_window(0, &wallpaper, 24),
            (None, false)
        );
        let finder = super::OwnerFacts {
            bundle: Some(crate::owned_recovery::FINDER_BUNDLE_ID.to_owned()),
            exe: None,
        };
        assert_eq!(
            super::classify_shell_window(crate::owned_recovery::FINDER_DESKTOP_LAYER, &finder, 24),
            (Some(ShellRole::FinderDesktop), false)
        );
        assert_eq!(super::classify_shell_window(-1, &finder, 24), (None, false));
        let finder_exe = super::OwnerFacts {
            bundle: None,
            exe: Some(crate::owned_recovery::FINDER_EXE.to_owned()),
        };
        assert_eq!(
            super::classify_shell_window(
                crate::owned_recovery::FINDER_DESKTOP_LAYER,
                &finder_exe,
                24
            ),
            (Some(ShellRole::FinderDesktop), false)
        );
        let window_server = super::OwnerFacts {
            bundle: None,
            exe: Some(crate::mc_probe::WINDOWSERVER_EXE.to_owned()),
        };
        assert_eq!(
            super::classify_shell_window(24, &window_server, 24),
            (Some(ShellRole::MenuBar), false)
        );
        assert_eq!(
            super::classify_shell_window(23, &window_server, 24),
            (None, false)
        );
        // A readable owner that is not one of the three exact identities is a
        // proven absence; only an owner read failure is unreadable.
        assert_eq!(
            super::classify_shell_window(24, &wallpaper, 24),
            (None, false)
        );
        assert_eq!(
            super::classify_shell_window(
                24,
                &super::OwnerFacts {
                    bundle: None,
                    exe: None
                },
                24
            ),
            (None, true)
        );
    }

    #[test]
    fn arrival_needs_the_unique_pinned_row_and_exact_current() {
        let snapshot = |identifier: &str, current: Option<u64>| TopologySnapshot {
            displays: vec![DisplaySpaces {
                identifier: Some(identifier.to_owned()),
                spaces: vec![1, 308],
                current,
            }],
        };
        assert_eq!(
            target_arrival(&snapshot("main", Some(308)), "main", 308),
            NativeState::Arrived
        );
        assert_eq!(
            target_arrival(&snapshot("main", Some(1)), "main", 308),
            NativeState::Pending
        );
        assert_eq!(
            target_arrival(&snapshot("other", Some(308)), "main", 308),
            NativeState::Unreadable
        );
        assert_eq!(
            target_arrival(&snapshot("main", None), "main", 308),
            NativeState::Unreadable
        );
        let duplicated = TopologySnapshot {
            displays: vec![
                DisplaySpaces {
                    identifier: Some("main".to_owned()),
                    spaces: vec![308],
                    current: Some(308),
                },
                DisplaySpaces {
                    identifier: Some("main".to_owned()),
                    spaces: vec![1],
                    current: Some(1),
                },
            ],
        };
        assert_eq!(
            target_arrival(&duplicated, "main", 308),
            NativeState::Unreadable
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn refused_press_starts_no_sampler_and_accepted_press_starts_one() {
        let trace = super::PressTrace::new(
            super::Identity::Action("indicator-select-fullscreen"),
            308,
            1,
            "uuid",
            0,
        );
        let mut starts = 0_usize;
        super::press_result_with(Some(&trace), Some(-25_204), |_| starts += 1);
        assert_eq!(starts, 0, "a refused AX press must not start a worker");
        super::press_result_with(Some(&trace), None, |_| starts += 1);
        assert_eq!(starts, 1, "an accepted AX press starts exactly one worker");
    }

    #[cfg(target_os = "macos")]
    fn wait_for(mut condition: impl FnMut() -> bool, what: &str) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while !condition() {
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for {what}"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    #[cfg(target_os = "macos")]
    fn fake_sampler(
        stop: std::sync::Arc<super::SamplerStop>,
        live: std::sync::Arc<std::sync::atomic::AtomicUsize>,
        ticks: std::sync::Arc<std::sync::atomic::AtomicUsize>,
        peak: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    ) -> std::io::Result<std::thread::JoinHandle<()>> {
        std::thread::Builder::new()
            .name("test-mc-sampler".to_owned())
            .spawn(move || {
                live.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                peak.fetch_max(
                    live.load(std::sync::atomic::Ordering::SeqCst),
                    std::sync::atomic::Ordering::SeqCst,
                );
                while !stop.wait(std::time::Duration::from_millis(20)) {
                    ticks.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                }
                live.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
            })
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn sampler_slot_joins_previous_before_replace_and_scope_stop() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let slot = super::SamplerSlot::new();
        let live = std::sync::Arc::new(AtomicUsize::new(0));
        let ticks = std::sync::Arc::new(AtomicUsize::new(0));
        let peak = std::sync::Arc::new(AtomicUsize::new(0));
        slot.replace(
            || true,
            |stop| fake_sampler(stop, live.clone(), ticks.clone(), peak.clone()),
        )
        .expect("first worker spawns");
        wait_for(|| live.load(Ordering::SeqCst) == 1, "first worker live");
        wait_for(|| ticks.load(Ordering::SeqCst) > 0, "first worker ticks");
        let first_ticks = ticks.load(Ordering::SeqCst);

        // Replacement joins the previous worker before spawning, so two
        // trace samplers never overlap.
        slot.replace(
            || true,
            |stop| fake_sampler(stop, live.clone(), ticks.clone(), peak.clone()),
        )
        .expect("replacement worker spawns");
        wait_for(
            || ticks.load(Ordering::SeqCst) > first_ticks,
            "replacement worker ticks",
        );
        assert_eq!(live.load(Ordering::SeqCst), 1);
        assert_eq!(peak.load(Ordering::SeqCst), 1, "samplers never overlap");

        // Scope exit wakes the timed wait and joins the current worker.
        let started = std::time::Instant::now();
        slot.stop_all();
        assert_eq!(live.load(Ordering::SeqCst), 0);
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn sampler_loop_stops_with_fake_work_between_samples() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let trace = super::PressTrace::new(
            super::Identity::Action("indicator-select-fullscreen"),
            308,
            1,
            "uuid",
            super::monotonic_ms(),
        );
        let stop = std::sync::Arc::new(super::SamplerStop::new());
        let thread_stop = std::sync::Arc::clone(&stop);
        let samples = std::sync::Arc::new(AtomicUsize::new(0));
        let thread_samples = std::sync::Arc::clone(&samples);
        let join = std::thread::spawn(move || {
            trace.run_loop(
                &thread_stop,
                super::Rect {
                    x: 0.0,
                    y: 0.0,
                    w: 100.0,
                    h: 100.0,
                },
                move |_, _| {
                    thread_samples.fetch_add(1, Ordering::SeqCst);
                    Some(super::Sample {
                        ax: super::Presence::Absent,
                        owner: "unknown",
                        wm: super::Presence::Unreadable,
                        wm_windows: Vec::new(),
                        wallpaper: super::ShellState::Unreadable,
                        finder: super::ShellState::Unreadable,
                        menubar: super::ShellState::Unreadable,
                        native: super::NativeState::Pending,
                    })
                },
            );
        });
        wait_for(|| samples.load(Ordering::SeqCst) > 0, "first fake sample");
        stop.request_stop();
        join.join().expect("sampler loop joins after a stop");
        assert!(samples.load(Ordering::SeqCst) >= 1);
    }
}
