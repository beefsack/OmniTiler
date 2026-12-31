#![forbid(unsafe_code)]

//! Phase 1 backend traits and the native macOS adapter.
//!
//! Thread-affinity rule: factories are `Send + Sync` and shared, but the
//! backends they create are used only inside their owning thread. [`AxBackend`]
//! deliberately has no `Send` bound, so a native backend holding the
//! `!Send` [`crate::ffi::AxElement`] (and the `!Send`
//! [`crate::ffi::Phase1Observer`]) needs no `unsafe impl`. Creation,
//! driving, and destruction all happen on the owner (`app_worker_main` for
//! AX, `input_main` for input; see [`crate::runtime`]).
//!
//! Honesty rule: [`AxCompletion`] reports dispatch truth only (accepted,
//! refused, timed out). It never substitutes observed truth, which arrives
//! exclusively through [`crate::runtime::AxObservation`]. Backends must not
//! place titles, keystrokes, or other user content in reasons.
//!
//! Observation seam (precise):
//!
//! - `snapshot()` returns `Result`: a failed read is an error (preserving
//!   retained engine state), never an empty window list masquerading as
//!   truth. Partial failures name requested vs observed vs failed counts in
//!   the cause; the worker logs the failure and keeps the last good state.
//! - `poll_observation()` is the autonomous path, with a default of `None`
//!   (no autonomous observations: manually driven offline tests keep working
//!   without claiming streaming). The native backend overrides it with the
//!   thread-affine [`crate::ffi::Phase1Observer`]: the notification callback
//!   does no layout/log/AX work (atomic bump plus a runloop wake of the
//!   owning worker); the owner drains the notification count and re-reads.
//!   The owner worker parks once per turn on its own runloop wake, so no
//!   fixed slice samples the source. [`AxBackend::next_poll_deadline`]
//!   carries any genuine silent-source recovery bound.
//! - Sequence and generation are stamped by the owning worker at publish
//!   time, never by the backend, so a backend cannot forge a lifetime.
//!
//! Native seams (precise):
//!
//! - Actuation and polling snapshots use the existing safe [`crate::ffi`]
//!   wrappers (`AxElement::application`, `windows`, `ax_set_messaging_timeout`,
//!   `ax_set_frame`/`ax_get_frame`, `ax_window_id`) with the shared finite
//!   [`crate::runtime::AX_CALL_TIMEOUT`]. The timeout is checked BEFORE each
//!   AX join/read/write; a setup refusal aborts the narrow operation with a
//!   timeout outcome instead of running unbounded. No new live launch CLI was
//!   added.
//! - Notification streaming is wired per-app through `Phase1Observer`
//!   (app-level session notifications plus per-window session notifications,
//!   re-synced when newly observed windows appear). The observer callback
//!   signals the owning worker's shareable runloop wake (see
//!   [`crate::ffi::MainWakeSignal`]); the command slot, focus slot,
//!   membership slot, and context cell do the same after committing their
//!   sticky state, so the worker parks in its runloop and all native
//!   sources keep servicing. No fixed pump slice and no cross-thread runloop
//!   object handoff (only the owned self-pipe handle crosses threads).
//! - Native tap installation is NOT performed here: tap activation stays an
//!   explicit separate live acceptance. [`NativeInputStub`] parks honestly
//!   (see [`native_tap_status`]); installing a tap is never needed to test
//!   the offline skeleton.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

#[cfg(target_os = "macos")]
use crate::runtime::AX_CALL_TIMEOUT;
use crate::runtime::{AxCompletion, FrameCommand, ObservedWindow};
use crate::runtime_types::{FocusCommand, ScopedBackendSnapshot};

pub use crate::runtime_observe::BackendSnapshot;

/// Raw key event from an input source. `flags` carries the raw OS modifier
/// bits (`CGEventFlags` space; see [`crate::input::cg_flag_bits`]) so the
/// input owner can apply the existing exact-mask compare
/// ([`crate::input_match::TapTuning`] /
/// [`crate::input_match::decide_tap_event`]): extra modifiers must fail the
/// match, which a single [`ProbeModifier`] cannot represent. Matching (exact
/// chord, key down only) happens in the input owner, never in the source.
/// For tap-sourced events `key_code` is the canonical catalogue identity
/// the tap forwarded (its callback already matched the hardware event
/// against the layout-resolved physical code), so downstream matching
/// must never reinterpret it through a keyboard layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RawKeyEvent {
    pub kind: TapKeyKind,
    pub flags: u64,
    pub key_code: u32,
    /// Stage-timing receipt stamp taken in the tap callback at delivery
    /// (microseconds since the stage-timing clock origin; 0 = untraced, from
    /// non-tap sources or when timing is disabled). The input owner mints
    /// the trace from this stamp, so INTAKE names callback delivery rather
    /// than post-`next` handling.
    pub tap_us: u64,
}

use crate::input_match::TapKeyKind;

/// Live effect hook bound into each scoped backend by its owning worker:
/// the shared revision source plus the worker's stop flag, frame-slot
/// handle, and freshest main-thread frontmost. The worker re-binds every
/// multiplex iteration (cheap clones), so every setter leg and every focus
/// dispatch fences against live state — a topology update, terminate, or
/// frontmost change mid-plan fences the very next leg, not just the next
/// command. In-flight calls always finish; subsequent legs withhold.
#[derive(Debug, Clone)]
pub struct EffectHook {
    /// Live native-context cell (revision-fenced domains).
    pub cell: crate::runtime::NativeContextCell,
    /// Worker stop flag (terminate/shutdown): set means withhold.
    pub stop: Arc<std::sync::atomic::AtomicBool>,
    /// Owning app's latest-wins frame slot, for mid-batch supersession
    /// checks (a newer desired set landing mid-apply withholds the rest).
    pub frames: Arc<crate::runtime_thread::FrameSlot>,
    /// Freshest main-thread frontmost: PID plus bundle (`None` = unknown
    /// session, which denies). Supplied per bind, never read off-main.
    pub frontmost: Option<(u32, Option<String>)>,
    /// Owning worker's launch generation (constant for this backend
    /// instance's lifetime): fences engine-published CG-held handoffs
    /// so a relaunched owner never arms a stale hold published for a
    /// dead lifetime. Supplied per bind from the worker's own stamp.
    pub generation: u64,
}

/// Per-app AX backend. Created, driven, and destroyed inside the owning app
/// worker thread. No `Send` bound: native state stays thread-affine without
/// `unsafe impl`.
pub trait AxBackend {
    /// Apply one desired frame with a finite messaging timeout. Returns
    /// dispatch truth only, never verified state.
    fn apply_frame(&mut self, cmd: &FrameCommand) -> AxCompletion;
    /// Apply one frame bound to the slot's single in-flight ticket
    /// (worker path). The default ignores the ticket: backends without a
    /// between-leg authority gate keep the plain apply. The scoped AX
    /// backend re-reads the ticket each leg, so it must use this entry
    /// point in production.
    fn apply_frame_bound(&mut self, cmd: &FrameCommand, _ticket: u64) -> AxCompletion {
        self.apply_frame(cmd)
    }
    /// Poll the current window list with honest per-call bounds. `Ok` is a
    /// complete observation; `Err` names the cause (with requested vs
    /// observed vs failed counts for partial reads) and must preserve
    /// retained engine state — never an empty list standing in for failure.
    fn snapshot(&mut self) -> Result<Vec<ObservedWindow>, String>;
    /// Autonomous observation, if the backend supports it. `None` means no
    /// new observation is available right now (including the default: no
    /// autonomous source at all). `Some(Ok(_))` is a fresh payload to
    /// publish; `Some(Err(_))` is an observation failure that preserves
    /// retained state. Never blocks beyond a bounded slice; `stop` bounds
    /// fake backends the same way the native slice bounds the runloop pump.
    fn poll_observation(&mut self, stop: &AtomicBool) -> Option<Result<BackendSnapshot, String>> {
        let _ = stop;
        None
    }
    /// Attach the owning worker's shareable runloop signal. A backend that
    /// installs a thread-affine notification source MUST hand it to that
    /// source so a delivered notification wakes the parked owner; the
    /// default ignores it (backends without an autonomous source).
    fn attach_worker_wake(&mut self, wake: crate::ffi::MainWakeSignal) {
        let _ = wake;
    }
    /// Absolute instant at which this backend needs a poll with no external
    /// event: a genuine silent-source recovery bound (lost-notification
    /// backstop, observer-registration retry). `None` means park until a
    /// source or explicit wake. Never a poll cadence.
    fn next_poll_deadline(&self) -> Option<std::time::Instant> {
        None
    }
    /// Tear down thread-affine state (observer unsubscribe, source
    /// invalidation). The worker logs the outcome; `Err` never becomes a
    /// silent clean. Default: nothing to tear down.
    fn shutdown(&mut self) -> Result<(), String> {
        Ok(())
    }
    /// Bind the live effect hook (revision cell, stop flag, frame slot,
    /// freshest frontmost). The owning worker re-binds every multiplex
    /// iteration, so the backend never fences against a stale revision.
    /// Default: ignored (synthetic backends have no domains).
    fn bind_effect_hook(&mut self, _hook: &EffectHook) {}
    /// Scoped snapshot with per-window Space membership plus the context
    /// revision read at snapshot time. Default maps the legacy snapshot
    /// with unknown membership (every window omits engine-side: fail
    /// closed, never guessed). The native backend overrides this with real
    /// membership; the worker calls it only in native topology mode.
    fn snapshot_scoped(&mut self) -> Result<ScopedBackendSnapshot, String> {
        self.snapshot()
            .map(|windows| ScopedBackendSnapshot::from_unscoped(windows, None, 0))
    }
    /// Autonomous scoped observation, if the backend supports it. Default:
    /// `None` (no scoped source). The native backend overrides this with
    /// the thread-affine observer; `stop` bounds it like
    /// [`AxBackend::poll_observation`].
    fn poll_scoped(&mut self, _stop: &AtomicBool) -> Option<Result<ScopedBackendSnapshot, String>> {
        None
    }
    /// Dispatch one latest-wins focus command on the owning thread (the
    /// SAME owner that observed the window). Default refuses (fail closed):
    /// only backends with a real dispatcher override this. Dispatch truth
    /// only — arrival is verified by later observations, never claimed
    /// here.
    fn dispatch_focus(&mut self, cmd: &FocusCommand) -> AxCompletion {
        let _ = cmd;
        AxCompletion::Failed {
            reason: "focus dispatch unsupported by backend".to_owned(),
        }
    }
    /// Bounded selected-oracle focus evidence on THIS owning thread (`(pid,
    /// wid)`; `None` wid is genuine windowless, `None` return unknown).
    /// Default unknown (fail closed, never a guessed read). The native
    /// backend overrides this with the SAME selected SLPS+direct read the
    /// scoped observation leg uses (the main-fallback route maps to
    /// unknown); mocks return scripted plain evidence. No new query or
    /// diagnostic route: production delegates the existing read.
    fn selected_focus_evidence(&mut self) -> Option<(u32, Option<u32>)> {
        None
    }
    /// Ordered bracket reads for arrival capture on THIS owning thread (one
    /// [`crate::runtime_types::BracketRead`] per requested window: the
    /// identity join, before legs, Space membership, frame, after legs — in
    /// that order). Only the requested `wids` are read (bounded by the frozen
    /// member set, never a whole-inventory scan). Default withholds
    /// (empty: no live reader, never a fabricated bracket). The native
    /// backend overrides this with the real ordered FFI sequence; mocks
    /// return scripted reads. The caller samples the invalidation
    /// watermark around the call; any movement invalidates the batch.
    fn capture_brackets(&mut self, wids: &[u32]) -> Vec<crate::runtime_types::BracketRead> {
        let _ = wids;
        Vec::new()
    }
    /// Read-only detached-membership proof for one frozen member on THIS
    /// owning thread. Unlike [`AxBackend::capture_brackets`], this never
    /// enumerates the app's current `AXWindows` set (a true fullscreen
    /// member is absent from that listing once Mission Control has moved it
    /// off the current Space). The native scoped backend proves the member
    /// from the exact AX anchor retained for this lifetime plus fresh CG and
    /// SLS facts; `None` on any unreadable, unattested, replaced, or
    /// tombstoned anchor. Default withholds (fail closed, never a fabricated
    /// bracket).
    fn read_retained_membership(&mut self, wid: u32) -> Option<crate::runtime_types::BracketRead> {
        let _ = wid;
        None
    }
}

/// Factory for per-app AX backends. Shared across threads; `create` is
/// always invoked inside the owning worker thread.
pub trait AxBackendFactory: Send + Sync {
    fn create(&self, pid: u32) -> Result<Box<dyn AxBackend>, String>;

    /// Worker entry point carrying the structured startup failure: the
    /// default maps the existing `create` refusal verbatim as
    /// `Permanent`; only the scoped factory overrides with its exact
    /// identity classification. The public `create` signature and
    /// every existing caller are unchanged.
    fn create_for_worker(
        &self,
        pid: u32,
    ) -> Result<Box<dyn AxBackend>, crate::runtime_types::WorkerStartupFailure> {
        self.create(pid)
            .map_err(|reason| crate::runtime_types::WorkerStartupFailure {
                kind: crate::runtime_types::WorkerStartupFailureKind::Permanent,
                reason,
            })
    }
}

/// Input event source. Created, driven, and destroyed inside the dedicated
/// input thread. `next` blocks until an event arrives or `stop` is set, and
/// must return promptly once `stop` is set. EOS contract: `None` is
/// unexpected end-of-stream (disconnect/exhaustion), not an idle tick. The
/// input owner treats a `None` without `stop` as an honest unexpected exit
/// (counted, logged, thread exits) and never busy-spins on it.
pub trait InputSource {
    fn next(&mut self, stop: &AtomicBool) -> Option<RawKeyEvent>;

    /// Optional native runloop stop wake. A source that parks in a host
    /// runloop cannot observe `std::thread::unpark`, so it returns the
    /// [`crate::ffi::MainWakeSignal`] installed by its create here; runtime
    /// stop stores the sticky `stop` flag FIRST and then signals it (plus
    /// the portable `unpark`). Portable/`park`-based sources keep the
    /// default `None`; a signal is only ever an extra wake, never the truth.
    fn stop_wake(&self) -> Option<crate::ffi::MainWakeSignal> {
        None
    }

    /// Take the canonical key codes whose physical binding moved since
    /// this source last reported (bit `code` set per moved catalogue
    /// key code), accumulated by a keyboard-layout swap inside `next`.
    /// The input owner applies it after every `next` return, before
    /// processing the returned event, to reset only the toggle holds
    /// those codes set; unchanged holds keep their real key-up release.
    /// Silent state, never an event: no diagnostic rides it. Default
    /// empty (sources without layout translation move nothing).
    fn take_toggle_hold_invalidation(&mut self) -> u128 {
        0
    }
}

/// Factory for the input source. Shared; `create` runs inside the input
/// owner thread.
pub trait InputSourceFactory: Send + Sync {
    fn create(&self) -> Result<Box<dyn InputSource>, String>;
    fn describe(&self) -> &'static str;
}

/// Honest status of native tap installation in the Phase 1 skeleton.
#[must_use]
pub const fn native_tap_status() -> &'static str {
    "not-installed: native tap activation is explicit separate live acceptance; \
     install is not needed to test the offline skeleton"
}

/// Native input stub: installs nothing, intercepts nothing. Parks until
/// stop so the input owner stays wake-driven without a tap.
pub struct NativeInputStub;

impl InputSourceFactory for NativeInputStub {
    fn create(&self) -> Result<Box<dyn InputSource>, String> {
        Ok(Box::new(NativeInputSource))
    }

    fn describe(&self) -> &'static str {
        native_tap_status()
    }
}

struct NativeInputSource;

impl InputSource for NativeInputSource {
    fn next(&mut self, stop: &AtomicBool) -> Option<RawKeyEvent> {
        // No tap installed: nothing to block on. True park (no timeout
        // polling): stop/shutdown wakes this thread via `unpark`, and an
        // `unpark` before `park` grants a permit, so no wake is lost. The
        // stop flag re-check covers spurious wakeups and races the permit.
        while !stop.load(Ordering::SeqCst) {
            std::thread::park();
        }
        None
    }
}

/// Native per-app AX backend over the existing safe FFI wrappers.
/// Constructed with plain data only; every `AxElement` is created, used,
/// and dropped inside the owning worker thread on each call. The observer
/// guard (when created, lazily on first `poll_observation`) is likewise
/// owned here and torn down here.
#[cfg(target_os = "macos")]
pub struct NativeAxFactory;

#[cfg(target_os = "macos")]
impl AxBackendFactory for NativeAxFactory {
    fn create(&self, pid: u32) -> Result<Box<dyn AxBackend>, String> {
        // Validate before any FFI: reserved PIDs are refused, and anything
        // above `i32::MAX` would truncate on the `as i32` cast at the AX
        // boundary (a wrong app observed — or a refusal misattributed).
        if pid <= 1 || pid > i32::MAX as u32 {
            return Err(format!("refusing out-of-range pid {pid}"));
        }
        Ok(Box::new(NativeAxBackend {
            pid,
            observer: None,
            worker_wake: None,
            observer_retry_at: None,
        }))
    }
}

#[cfg(target_os = "macos")]
struct NativeAxBackend {
    pid: u32,
    observer: Option<crate::ffi::Phase1Observer>,
    /// Owning worker's runloop signal, attached before the first poll. The
    /// observer callback pokes it after its sticky notification bump.
    worker_wake: Option<crate::ffi::MainWakeSignal>,
    /// Honest observer-registration retry instant after a failed create:
    /// the worker parks until it instead of sampling a pump cadence.
    observer_retry_at: Option<std::time::Instant>,
}

#[cfg(target_os = "macos")]
impl NativeAxBackend {
    /// Absolute retry instant after a failed observer create; `None` once
    /// an observer exists (the legacy backend has no silent-read backstop).
    fn observer_retry_deadline(&self) -> Option<std::time::Instant> {
        if self.observer.is_none() {
            self.observer_retry_at
        } else {
            None
        }
    }
}

#[cfg(target_os = "macos")]
fn messaging_secs() -> f32 {
    AX_CALL_TIMEOUT.as_secs_f32().max(0.5)
}

/// Genuine recovery bound after an observer registration refusal: the
/// owner retries at this absolute interval (never a pump cadence). A
/// successful registration clears it; other source/command wakes may
/// retry sooner, which is honest event-driven work, not polling.
#[cfg(target_os = "macos")]
const OBSERVER_RETRY_INTERVAL: std::time::Duration = std::time::Duration::from_secs(1);

#[cfg(target_os = "macos")]
impl AxBackend for NativeAxBackend {
    fn apply_frame(&mut self, cmd: &FrameCommand) -> AxCompletion {
        use crate::ffi::{AxElement, ax_set_frame, ax_set_messaging_timeout, ax_window_id};
        use std::time::Instant;
        let start = Instant::now();
        if cmd.pid != self.pid {
            return AxCompletion::Failed {
                reason: "pid mismatch (stale command)".to_owned(),
            };
        }
        let pid_i32 = self.pid as i32;
        let Some(app) = AxElement::application(pid_i32) else {
            return AxCompletion::Failed {
                reason: "no AX element for pid".to_owned(),
            };
        };
        // Finite timeout BEFORE any join/read/write; refusal aborts.
        if ax_set_messaging_timeout(&app, messaging_secs()) != 0 {
            return AxCompletion::Timeout {
                timeout_ms: AX_CALL_TIMEOUT.as_millis().min(u128::from(u64::MAX)) as u64,
            };
        }
        let windows = match app.windows() {
            Ok(windows) => windows,
            Err(code) => {
                return AxCompletion::Failed {
                    reason: format!("windows: {}", crate::ffi::ax_error_name(code)),
                };
            }
        };
        // Identity join per candidate with its own finite bound: a candidate
        // whose timeout refuses is skipped (narrow abort), never read
        // unbounded. When every candidate refuses, the operation times out.
        let mut refused_joins = 0usize;
        let mut joined: Option<&AxElement> = None;
        for window in windows.iter() {
            if ax_set_messaging_timeout(window, messaging_secs()) != 0 {
                refused_joins += 1;
                continue;
            }
            if ax_window_id(window) == Some(cmd.wid) {
                joined = Some(window);
                break;
            }
        }
        let Some(window) = joined else {
            if refused_joins > 0 && refused_joins == windows.len() {
                return AxCompletion::Timeout {
                    timeout_ms: AX_CALL_TIMEOUT.as_millis().min(u128::from(u64::MAX)) as u64,
                };
            }
            return AxCompletion::Failed {
                reason: "wid not joined to owned pid".to_owned(),
            };
        };
        if ax_set_messaging_timeout(window, messaging_secs()) != 0 {
            return AxCompletion::Timeout {
                timeout_ms: AX_CALL_TIMEOUT.as_millis().min(u128::from(u64::MAX)) as u64,
            };
        }
        let frame = crate::ffi::AxFrame {
            x: f64::from(cmd.x),
            y: f64::from(cmd.y),
            w: f64::from(cmd.w),
            h: f64::from(cmd.h),
        };
        if !frame.valid_for_set() {
            // No AX setter runs for a degenerate frame: typed pre-call
            // refusal (stages no attempt evidence).
            return AxCompletion::FencedNoCall {
                reason: "degenerate frame".to_owned(),
            };
        }
        // Announce before the native call: a crash inside the setter must
        // still leave the attempt on stderr.
        crate::runtime_log::emit_native_window_write(
            self.pid,
            cmd.wid,
            crate::runtime_log::NativeWriteKind::Frame,
            crate::runtime_log::NativeWriteOutcome::Called,
        );
        match ax_set_frame(window, &frame) {
            Ok(()) => AxCompletion::Applied {
                elapsed_ms: start.elapsed().as_millis().min(u128::from(u64::MAX)) as u64,
                // The legacy two-leg path keeps no bounded post-write
                // readback; `None` is the honest unreadable leg.
                readback_xywh: None,
            },
            Err(code) => AxCompletion::Failed {
                reason: format!("set: {}", crate::ffi::ax_error_name(code)),
            },
        }
    }

    fn snapshot(&mut self) -> Result<Vec<ObservedWindow>, String> {
        snapshot_windows(self.pid)
    }

    fn poll_observation(&mut self, stop: &AtomicBool) -> Option<Result<BackendSnapshot, String>> {
        if stop.load(Ordering::SeqCst) {
            return None;
        }
        // Lazy observer creation inside the owner thread (thread-affine).
        // The factory already validated `pid <= i32::MAX`, so this cast is
        // exact.
        if self.observer.is_none() {
            match crate::ffi::Phase1Observer::create(
                self.pid as i32,
                messaging_secs(),
                self.worker_wake.clone(),
            ) {
                Ok(observer) => {
                    self.observer = Some(observer);
                    self.observer_retry_at = None;
                    // Initial sync regardless of notification: preexisting
                    // startup windows need move/resize subscriptions now, not
                    // on the next app-level event (which may never come for
                    // a static window set). A sync refusal is reported
                    // honestly — a failed subscription is never assumed
                    // success — and publishes nothing, preserving retained
                    // geometry for the next event.
                    return Some(self.read_observed());
                }
                Err(reason) => {
                    // Honest recovery, never a busy retry: the next attempt
                    // is scheduled at a real absolute deadline (the worker
                    // parks until it) unless another source wake arrives.
                    self.observer_retry_at =
                        Some(std::time::Instant::now() + OBSERVER_RETRY_INTERVAL);
                    return Some(Err(reason));
                }
            }
        }
        let observer = self.observer.as_mut().expect("created above");
        // Notifications are delivered while the owner parks in its runloop;
        // the callback signalled that wake after bumping the sticky count.
        let notified = observer.take_notified() > 0;
        if stop.load(Ordering::SeqCst) {
            return None;
        }
        if !notified {
            return None;
        }
        Some(self.read_observed())
    }

    fn attach_worker_wake(&mut self, wake: crate::ffi::MainWakeSignal) {
        self.worker_wake = Some(wake);
    }

    fn next_poll_deadline(&self) -> Option<std::time::Instant> {
        self.observer_retry_deadline()
    }

    fn shutdown(&mut self) -> Result<(), String> {
        if let Some(observer) = self.observer.take() {
            observer.shutdown()
        } else {
            Ok(())
        }
    }
}

/// Snapshot plus subscription sync plus focused read for one poll: the full
/// observed truth for the owning worker to stage. Any leg failing reports
/// the error (retained geometry preserved); a failed window subscription is
/// never silently assumed success.
#[cfg(target_os = "macos")]
impl NativeAxBackend {
    fn read_observed(&mut self) -> Result<BackendSnapshot, String> {
        let windows = snapshot_windows(self.pid)?;
        let wids: Vec<u32> = windows.iter().map(|w| w.wid).collect();
        let observer = self
            .observer
            .as_mut()
            .expect("observer created before read");
        observer
            .sync_windows(&wids, messaging_secs())
            .map_err(|reason| format!("subscription sync pid {}: {reason}", self.pid))?;
        let focused_wid = observer.focused_wid(messaging_secs());
        Ok(BackendSnapshot {
            windows,
            focused_wid,
        })
    }
}

/// Complete window-list read for one pid: finite timeout before every join
/// and read; any failure is `Err` (requested vs observed vs failed counts
/// named), never a silent empty list.
#[cfg(target_os = "macos")]
fn snapshot_windows(pid: u32) -> Result<Vec<ObservedWindow>, String> {
    use crate::ffi::{AxElement, ax_get_frame, ax_set_messaging_timeout, ax_window_id};
    let Some(app) = AxElement::application(pid as i32) else {
        return Err(format!("snapshot pid {pid}: no AX element for pid"));
    };
    if ax_set_messaging_timeout(&app, messaging_secs()) != 0 {
        return Err(format!(
            "snapshot pid {pid}: messaging timeout unset ({}ms)",
            AX_CALL_TIMEOUT.as_millis()
        ));
    }
    let windows = match app.windows() {
        Ok(windows) => windows,
        Err(code) => {
            return Err(format!(
                "snapshot pid {pid}: windows: {}",
                crate::ffi::ax_error_name(code)
            ));
        }
    };
    let requested = windows.len();
    let mut out = Vec::new();
    let mut failed = 0usize;
    let mut first_cause = String::new();
    for window in windows.iter() {
        if ax_set_messaging_timeout(window, messaging_secs()) != 0 {
            failed += 1;
            if first_cause.is_empty() {
                first_cause = "messaging timeout unset".to_owned();
            }
            continue;
        }
        let Some(wid) = ax_window_id(window) else {
            failed += 1;
            if first_cause.is_empty() {
                first_cause = "window identity join failed".to_owned();
            }
            continue;
        };
        match ax_get_frame(window) {
            Ok(frame) => out.push(ObservedWindow {
                wid,
                x: frame.x as i32,
                y: frame.y as i32,
                w: frame.w as i32,
                h: frame.h as i32,
                floating: false,
                // Native fact normalization (role/fullscreen/hints) is
                // later Phase 1 work; the offline classifier fills these
                // from typed facts instead.
                fullscreen: false,
                hints: tiler_core::size_hints::WindowSizeHints::none(),
            }),
            Err(code) => {
                failed += 1;
                if first_cause.is_empty() {
                    first_cause = crate::ffi::ax_error_name(code);
                }
            }
        }
        if out.len() >= crate::config::MAX_WINDOWS {
            break;
        }
    }
    if failed > 0 {
        return Err(format!(
            "snapshot pid {pid}: requested {requested} observed {} failed {failed}: {first_cause}",
            out.len()
        ));
    }
    Ok(out)
}

/// Off-macOS stub: AX backends are macOS-only. Offline fakes implement the
/// traits for portable tests; native tap activation stays separate.
#[cfg(not(target_os = "macos"))]
pub struct NativeAxFactory;

#[cfg(not(target_os = "macos"))]
impl AxBackendFactory for NativeAxFactory {
    fn create(&self, _pid: u32) -> Result<Box<dyn AxBackend>, String> {
        Err("AX backends are macOS-only; use offline fakes".to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_factory_rejects_reserved_and_unrepresentable_pids() {
        // Offline validation before any FFI: reserved PIDs plus anything
        // above `i32::MAX` (which would truncate on the `as i32` cast at
        // the AX boundary). No live AX runs here — refusal happens first.
        let factory = NativeAxFactory;
        assert!(factory.create(0).is_err());
        assert!(factory.create(1).is_err());
        assert!(factory.create(u32::MAX).is_err());
        assert!(factory.create(i32::MAX as u32 + 1).is_err());
        #[cfg(target_os = "macos")]
        assert!(factory.create(1001).is_ok());
    }

    #[test]
    fn input_stub_parks_until_stop_without_polling() {
        // A pre-signalled stop must fall through immediately: the stub parks
        // (permit-based), it never quantizes shutdown to a poll interval.
        let stop = AtomicBool::new(true);
        let mut source = NativeInputSource;
        let start = std::time::Instant::now();
        assert_eq!(source.next(&stop), None);
        assert!(
            start.elapsed() < std::time::Duration::from_millis(50),
            "pre-stopped stub must not sleep: {:?}",
            start.elapsed()
        );
    }
}
