#![allow(unsafe_code)]
//! Sole `unsafe` module in the crate. Everything else forbids unsafe.
//!
//! Policy: public AX/CF/CG surface uses maintained bindings
//! (`objc2-application-services` for AXUIElement/AXObserver/AXValue,
//! `objc2-core-foundation` for CFString/CFArray/CFDictionary/CFNumber/CFRunLoop,
//! `objc2-app-kit`/`objc2-foundation` for process identity,
//! `objc2-core-graphics` (`CGEvent::tap_enable`/`tap_is_enabled` via the
//! existing `CGEvent` feature) for the tap-state pair, `core-foundation`/
//! `core-graphics` for the event tap itself, `libc` for `dlopen`/`dlsym`/
//! `kill`/`proc_pidpath`). The sole hand-written `extern "C"` declaration is
//! the private `_AXUIElementGetWindow` in the small `private_raw` module
//! (genuinely uncovered private SPI). The
//! SkyLight (SLS), SLPS, and read-only symbolic-hotkey dynamic tables live in
//! this module beside it (not inside it): each entry point is resolved at runtime via
//! maintained `libc::dlopen`/`libc::dlsym` with a null-checked signature, and
//! a single missing symbol fails the table closed. Each `unsafe` block carries
//! an inline justification: null checks before use, bounded lengths, no
//! retained foreign references escaping, and no panics across FFI boundaries
//! (callback bodies never panic).
//!
//! Soundness rule: no raw foreign pointer crosses this module's boundary.
//! Callers receive owned opaque handles (`AxElement`), plain data
//! (`SlsDisplay`, reports), or errors. There is deliberately no public
//! function accepting an arbitrary non-null foreign pointer.
//!
//! Honest boundary note: calling maintained `objc2` AX/CF wrappers still
//! requires isolated `unsafe` blocks at each call site (their APIs are
//! `unsafe` because they touch live AX objects). The win is two hand-written
//! `extern "C"` declarations (the private join above plus the tap-state pair
//! below) instead of dozens for
//! public AX/CF/CG/libc APIs; the remaining `unsafe` is wrapper-call boundary
//! plus the small private dynamic-symbol tables described above. Private SLS
//! top-level results are wrapped as `CFType` and checked-downcast to
//! `CFArray` before any typed view (fail closed on a non-array); nested SLS
//! container kinds are verified before typed use (see
//! `sls_display_spaces`); elements are indexed within `len().min(...)`
//! rather than materialized unbounded. No custom `unsafe impl Send/Sync` anywhere.

#[cfg(target_os = "macos")]
use std::os::unix::io::{AsFd, AsRawFd, OwnedFd};
use std::sync::atomic::AtomicU64;
use std::sync::atomic::{AtomicBool, AtomicU32};
use std::sync::{Arc, Condvar, Mutex, atomic::Ordering, mpsc::SyncSender};

use serde::{Deserialize, Serialize};

use crate::engine::EngineMessage;

/// AX error codes (SDK `AXError.h`:
/// `ApplicationServices/HIServices/AXError.h`, verified against the CLT
/// header and the maintained `objc2-application-services::AXError`
/// constants). Only named codes are reported by name; unknown codes surface
/// numerically, never guessed. The numeric arms below stay literals so this
/// function classifies identically on every platform (the `objc2` dependency
/// is macOS-only); each arm is pinned to its maintained constant by
/// `tests::ax_error_codes_bind_sdk_constants`.
pub const AX_NOT_IMPLEMENTED: i32 = -25208;

/// One named AX sub-element accessor read (`AXCloseButton`, `AXZoomButton`,
/// ...). `Absent` is only an observed `kAXErrorNoValue`; every other failure,
/// including a non-element value, stays `Indeterminate` (unknown, never
/// absence). Read-only and never guessed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AxAttributePresence {
    Present,
    Absent,
    Indeterminate,
}

/// One-handle AppKit model facts for one pid: hidden state, raw
/// activation policy discriminant, and bundle ID, read by
/// `app_model_facts_for_pid` from a single fresh `NSRunningApplication`
/// lookup. Crate-private — the only consumer is
/// `crate::native_facts::read_app_facts`. `bundle_id` is `None` when
/// the identifier is nil or empty (truthful unknown, never an error
/// on that leg).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NsAppModelFacts {
    pub(crate) hidden: bool,
    pub(crate) activation_policy_raw: i64,
    pub(crate) bundle_id: Option<String>,
}

pub fn ax_error_name(code: i32) -> String {
    match code {
        0 => "kAXErrorSuccess".to_owned(),
        -25200 => "kAXErrorFailure".to_owned(),
        -25201 => "kAXErrorIllegalArgument".to_owned(),
        -25202 => "kAXErrorInvalidUIElement".to_owned(),
        -25203 => "kAXErrorInvalidUIElementObserver".to_owned(),
        -25204 => "kAXErrorCannotComplete".to_owned(),
        -25205 => "kAXErrorAttributeUnsupported".to_owned(),
        -25206 => "kAXErrorActionUnsupported".to_owned(),
        -25207 => "kAXErrorNotificationUnsupported".to_owned(),
        -25208 => "kAXErrorNotImplemented".to_owned(),
        -25209 => "kAXErrorNotificationAlreadyRegistered".to_owned(),
        -25210 => "kAXErrorNotificationNotRegistered".to_owned(),
        -25211 => "kAXErrorAPIDisabled".to_owned(),
        -25212 => "kAXErrorNoValue".to_owned(),
        -25213 => "kAXErrorParameterizedAttributeUnsupported".to_owned(),
        -25214 => "kAXErrorNotEnoughPrecision".to_owned(),
        other => format!("AXError {other}"),
    }
}

/// Precise numeric form of an `NSDate` `timeIntervalSinceReferenceDate`
/// reading: the `f64` bits iff finite, else `None`.
///
/// SDK ground (`Foundation/NSDate.h`, CLT SDK): `NSTimeInterval` is
/// `typedef double`, documented as sub-millisecond precision over 10,000
/// years; `timeIntervalSinceReferenceDate` is the seconds since the
/// absolute reference date (00:00:00 UTC 1 Jan 2001, negative when
/// earlier). Storing `to_bits` keeps `NsAppIdentity: Eq` (an `f64`
/// field would drop `Eq`) and is an exact round-trip via
/// `f64::from_bits`; JSON diagnostics derive display `f64` from the
/// bits. Non-finite (`NaN`/`inf`, never expected from `NSDate` but
/// fail-closed here) maps to `None`, same as an unreadable date.
/// Portable pure function: no AppKit, no session, no I/O.
pub fn launch_ref_bits_from_secs(secs: f64) -> Option<u64> {
    secs.is_finite().then(|| secs.to_bits())
}

/// Pure `mach_absolute_time` tick-to-nanosecond conversion over plain data
/// (no OS touch): `ticks * numer / denom` with checked `u128` math. `None`
/// on a zero denominator or on overflow. The live [`host_now_ns`] path
/// reads ticks plus the timebase from maintained `libc` bindings on the
/// calling thread and converts here, so every diagnostic process shares one
/// host monotonic origin (`mach_absolute_time`, boot-relative, common across
/// processes); Rust `Instant` values are never exchanged across processes.
/// Portable pure function; unit-tested.
pub fn host_ticks_to_ns(ticks: u64, numer: u32, denom: u32) -> Option<u64> {
    if denom == 0 {
        return None;
    }
    let ns = (u128::from(ticks) * u128::from(numer)) / u128::from(denom);
    u64::try_from(ns).ok()
}

/// Secure Input observation. `Unknown` (missing symbol) is distinct from
/// `Inactive`: a missing symbol is never reported as inactive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SecureState {
    Active,
    Inactive,
    Unknown,
}

/// Actual window-server session lock verdict: the login-done plus on-console
/// legs of the session dictionary plus the screen-lock marker, never the
/// loginwindow-frontmost heuristic alone. `Unknown` (unreadable session or
/// malformed marker) fails closed everywhere it gates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SessionLock {
    /// Readable session, login done, on console, screen unlocked: the
    /// ordinary unlocked desktop.
    Unlocked,
    /// Screen locked, login not done, or off console: no unlocked desktop
    /// to act on.
    Locked,
    /// Unreadable session dictionary or malformed marker: refuse, never
    /// proceed.
    Unknown,
}

/// Raw screen-lock marker leg from the session dictionary: absent (normally
/// unlocked — the marker only appears to report the locked state),
/// a boolean verdict, or a malformed (present but wrong-typed) read.
/// Absence and malformation are distinct: absence proceeds under the other
/// legs, malformation fails closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ScreenLockRead {
    /// Marker absent: normally unlocked (the window server only plants the
    /// marker to report the locked state).
    Absent,
    /// Marker reads locked.
    Locked,
    /// Marker reads unlocked.
    Unlocked,
    /// Marker present but wrong-typed: fail closed, never guessed.
    Malformed,
}

/// Read-only window-server session legs plus the lock verdict. Booleans and
/// static key spellings only; never user names or content.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionState {
    pub login_done: Option<bool>,
    pub on_console: Option<bool>,
    /// Raw screen-lock marker leg (absence vs malformed distinguished).
    pub screen_lock: ScreenLockRead,
    pub lock: SessionLock,
}

impl SessionState {
    #[must_use]
    pub const fn unlocked(self) -> bool {
        matches!(self.lock, SessionLock::Unlocked)
    }

    #[must_use]
    pub const fn unknown() -> Self {
        Self {
            login_done: None,
            on_console: None,
            screen_lock: ScreenLockRead::Absent,
            lock: SessionLock::Unknown,
        }
    }
}

/// Pure lock verdict over the session legs: a locked screen marker is
/// locked (screen-lock proof, strongest leg); a malformed marker is unknown;
/// otherwise login-done AND on-console is the ordinary unlocked desktop, any
/// false leg is locked, and anything unreadable is unknown (fail closed —
/// never guessed unlocked).
#[must_use]
pub const fn lock_from_session_legs(
    login_done: Option<bool>,
    on_console: Option<bool>,
    screen_lock: ScreenLockRead,
) -> SessionLock {
    match screen_lock {
        ScreenLockRead::Locked => SessionLock::Locked,
        ScreenLockRead::Malformed => SessionLock::Unknown,
        ScreenLockRead::Absent | ScreenLockRead::Unlocked => match (login_done, on_console) {
            (Some(true), Some(true)) => SessionLock::Unlocked,
            (Some(false), _) | (_, Some(false)) => SessionLock::Locked,
            _ => SessionLock::Unknown,
        },
    }
}

/// Read-only focus-diagnose legs: per-leg AX statuses plus IDs/counts only.
/// No titles, content, paths, or owner names anywhere on this surface.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AxSystemFocusLeg {
    pub system_element: String,
    pub system_timeout_status: Option<i32>,
    pub system_timeout_name: Option<String>,
    pub focused_app_status: String,
    pub focused_pid: Option<i32>,
    pub app_timeout_status: Option<i32>,
    pub app_timeout_name: Option<String>,
    pub app_pid_status: String,
    pub focused_window_status: String,
    pub focused_wid: Option<u32>,
}

/// Direct per-application focus read for exactly one PID (the observed
/// frontmost): window count (no every-window joins: bounded diagnose
/// inspects focused/main/count only), focused/main window joins, and the
/// `AXFrontmost` pair read BEFORE and AFTER all window legs. IDs only;
/// never titles, content, or paths.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AxAppFocusLeg {
    pub pid: i32,
    pub element: String,
    pub timeout_status: Option<i32>,
    pub timeout_name: Option<String>,
    pub windows_status: String,
    pub windows_count: Option<usize>,
    pub window_join_failures: u64,
    pub joined_wids: Vec<u32>,
    pub focused_status: String,
    pub focused_wid: Option<u32>,
    pub main_status: String,
    pub main_wid: Option<u32>,
    /// `AXFrontmost` read BEFORE the window legs: `Ok(true)` is the
    /// healthy corroborating leg; `Ok(false)` or any `Err` status name is
    /// carried here (unknown/false refuses the fallback, never assumed).
    pub frontmost_before_status: String,
    pub frontmost_before: Option<bool>,
    /// `AXFrontmost` read AFTER the window legs: both sides must be
    /// `Some(true)` and stable for any corroborated candidate. A
    /// before/after disagreement is instability data, never a proven host
    /// flap claim.
    pub frontmost_after_status: String,
    pub frontmost_after: Option<bool>,
}

/// Which native route produced a focus preimage. Serialized in reports so
/// selected-route evidence is always distinguishable from raw diagnostic
/// reads. `Systemwide` is the raw system-wide `AXFocusedApplication` read:
/// diagnostic-only, never production evidence. `SlpsFrontCorroborated` is
/// the experimental unproven corroboration (behind `focus-diagnose
/// --fallback`): diagnostic-only, never production evidence. The two
/// `SlpsFrontDirect*` routes are the selected production oracle: the
/// read-only SLPS front-process PID agreeing with the NSWorkspace frontmost
/// before AND after, plus the direct per-app focused-window read on that PID
/// (`Focused` when `AXFocusedWindow` joined, `Main` when it was
/// unavailable/missing and `AXMainWindow` joined instead) with a fresh CG
/// owner join. No system-wide AX and no `AXFrontmost` gating on any selected
/// path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PreimageRoute {
    /// Raw system-wide `AXFocusedApplication` read. Diagnostic-only.
    Systemwide,
    /// System-wide service leg failed; corroborated fallback instead (see
    /// [`ax_focused_preimage_evidence`]). Diagnostic-only, unproven.
    SlpsFrontCorroborated,
    /// Selected oracle with the direct `AXFocusedWindow` leg joined.
    SlpsFrontDirectFocused,
    /// Selected oracle with the `AXFocusedWindow` leg unavailable/missing
    /// and the `AXMainWindow` leg joined instead.
    SlpsFrontDirectMain,
}

impl PreimageRoute {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Systemwide => "systemwide",
            Self::SlpsFrontCorroborated => "slps-front-corroborated",
            Self::SlpsFrontDirectFocused => "slps-front-direct-focused",
            Self::SlpsFrontDirectMain => "slps-front-direct-main",
        }
    }
}

/// Focus preimage plus its provenance: the focused PID/window with the route
/// that produced them and a per-leg detail string (IDs and status names
/// only — never titles, content, or paths).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreimageEvidence {
    pub pid: i32,
    pub wid: Option<u32>,
    pub route: PreimageRoute,
    pub detail: String,
}

/// Direct per-application focused-window read for exactly one PID (the
/// SLPS/NSWorkspace-agreed frontmost): the `AXFocusedWindow` join plus the
/// `AXMainWindow` fallback join with their status names, the AX identity PID
/// read, and the selected window with its source. `selected_source` is
/// `"focused"` when the focused leg joined nonzero, `"main"` when the
/// focused leg was unavailable/missing and the main leg joined nonzero, and
/// `"none"` otherwise (never a claim). No system-wide AX and no
/// `AXFrontmost` anywhere on this surface: those stay diagnostic-only.
/// IDs and status names only — never titles, content, or paths.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirectFocusRead {
    pub pid: i32,
    pub ax_pid: Option<i32>,
    pub focused_status: String,
    pub focused_wid: Option<u32>,
    pub main_status: String,
    pub main_wid: Option<u32>,
    pub selected_wid: Option<u32>,
    pub selected_source: String,
}

/// Pure direct-window selection over plain data: the joined `AXFocusedWindow`
/// leg wins when present and nonzero; otherwise the joined `AXMainWindow`
/// leg wins when present and nonzero (unavailable/missing focused leg only);
/// otherwise nothing. Zero WIDs are missing, never selected. The main
/// fallback never overrides a usable focused leg, and a non-exact target
/// still refuses downstream in [`selected_focus_agrees`]. Unit-tested; no
/// desktop effect.
#[must_use]
pub fn select_direct_window(
    focused_wid: Option<u32>,
    main_wid: Option<u32>,
) -> (Option<u32>, &'static str) {
    match (focused_wid, main_wid) {
        (Some(wid), _) if wid != 0 => (Some(wid), "focused"),
        (_, Some(wid)) if wid != 0 => (Some(wid), "main"),
        _ => (None, "none"),
    }
}

/// Pure selected-oracle agreement over plain data: true only when the SLPS
/// front-process PID and the workspace frontmost PID both equal `want_pid`,
/// the selected direct window equals `want_wid` (nonzero), and the fresh CG
/// owner join holds. Unknown/missing foreground legs, any PID disagreement,
/// a missing/zero selected window, or a lost CG join refuses — never
/// guessed. Unit-tested; callers perform the live reads and pass the
/// outcomes here. No system-wide AX leg and no `AXFrontmost` leg participate.
#[must_use]
pub fn selected_focus_agrees(
    want_pid: u32,
    want_wid: u32,
    slps_pid: Option<i32>,
    ws_pid: Option<i32>,
    selected_wid: Option<u32>,
    cg_owned: bool,
) -> bool {
    if want_pid <= 1 || want_wid == 0 || !cg_owned {
        return false;
    }
    let Ok(want) = i32::try_from(want_pid) else {
        return false;
    };
    if slps_pid != Some(want) || ws_pid != Some(want) {
        return false;
    }
    selected_wid == Some(want_wid)
}
/// Pure fallback trigger: the experimental corroborated route is attempted
/// ONLY for the exactly observed system-wide service failures: the missing
/// system-wide element (`system-wide AX element unavailable`) or the
/// `AXFocusedApplication` leg unreadable with `kAXErrorCannotComplete`.
/// Every other systemwide outcome — success (even a later disagreement), a
/// messaging-timeout leg, a malformed/downcast leg, a permission leg, or a
/// failure on a different leg such as `AXFocusedWindow` — never triggers.
/// Unit-tested; no desktop effect. Diagnostic-only: production preimage and
/// agreement reads use the selected SLPS+direct oracle and never consult
/// this (nor the system-wide read at all).
#[must_use]
pub fn preimage_fallback_trigger(system_err: &str) -> bool {
    matches!(
        system_err,
        "system-wide AX element unavailable"
            | "AXFocusedApplication unreadable: kAXErrorCannotComplete"
    )
}

/// Pure `AXFrontmost` stability over plain data: true only when the
/// before-leg AND the after-leg both read `Some(true)`. Any unknown, false,
/// or disagreement is instability data (refuse), never a proven host-flap
/// claim. Unit-tested; no desktop effect.
#[must_use]
pub fn frontmost_pair_stable(before: Option<bool>, after: Option<bool>) -> bool {
    before == Some(true) && after == Some(true)
}

/// Pure fallback agreement over plain data: true only when the SLPS
/// front-process PID, the workspace frontmost before AND after, the direct
/// per-app AX identity, a present nonzero focused window, and the fresh CG
/// owner join ALL agree, with `AXFrontmost` observed `Some(true)` BOTH
/// before AND after the window legs. Unknown/false/either-side disagreement,
/// any PID disagreement, workspace instability mid-read, a missing/zero
/// window, or a lost CG join refuses. Unit-tested; callers perform the live
/// reads and pass the outcomes here. The before/after split exists because
/// the diagnose direct leg reads windows/focused/main before frontmost while
/// the first fallback draft read frontmost first: the canonical acquisition
/// is frontmost-before, window legs, frontmost-after, shared by both.
#[must_use]
#[allow(clippy::too_many_arguments)]
pub fn preimage_fallback_agrees(
    psn_pid: i32,
    ws_before: Option<i32>,
    ws_after: Option<i32>,
    frontmost_before: Option<bool>,
    frontmost_after: Option<bool>,
    ax_pid: Option<i32>,
    ax_wid: Option<u32>,
    cg_owned: bool,
) -> bool {
    if psn_pid <= 1 || !cg_owned {
        return false;
    }
    if ws_before != Some(psn_pid) || ws_after != Some(psn_pid) {
        return false;
    }
    if !frontmost_pair_stable(frontmost_before, frontmost_after) {
        return false;
    }
    if ax_pid != Some(psn_pid) {
        return false;
    }
    matches!(ax_wid, Some(wid) if wid != 0)
}

/// Current UID for owned-state-dir ownership checks. The single `libc`
/// call in the crate lives here (the allowed `unsafe` module) so every
/// other module stays `#![forbid(unsafe_code)]`. `libc` was already a
/// transitive dependency; no new crate enters the lockfile for this.
#[cfg(unix)]
pub fn current_uid() -> u32 {
    // SAFETY: `geteuid` takes no arguments and only reads process state.
    unsafe { libc::geteuid() }
}

/// Non-Unix fallback: UID checks are skipped by callers that gate them on
/// `#[cfg(unix)]`; this only satisfies the shared code path.
#[cfg(not(unix))]
pub fn current_uid() -> u32 {
    0
}

/// Shareable pending Space and screen-parameter changes. The screen
/// notification is distinct so it can settle without delaying Space wakes.
#[derive(Debug, Clone, Default)]
pub struct DisplayChangeFlag {
    dirty: Arc<AtomicU64>,
    #[cfg(target_os = "macos")]
    screen_dirty: Arc<AtomicBool>,
    wake: SpaceSelectWake,
}

impl DisplayChangeFlag {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Record an active-Space change; bursts coalesce until the next take.
    pub fn mark_changed(&self) {
        self.dirty.fetch_add(1, Ordering::SeqCst);
    }

    /// Take and clear pending active-Space changes.
    #[must_use]
    pub fn take_changed(&self) -> bool {
        self.dirty.swap(0, Ordering::SeqCst) != 0
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn take_screen_changed(&self) -> bool {
        self.screen_dirty.swap(false, Ordering::SeqCst)
    }

    /// Shareable active-Space wake generation (event-driven select
    /// settlement waits on this; the main cadence keeps polling
    /// [`DisplayChangeFlag::take_changed`]).
    #[must_use]
    pub fn select_wake(&self) -> SpaceSelectWake {
        self.wake.clone()
    }
}
/// Event-driven active-Space wake shared between the main-thread observer
/// and off-main select owners. The observer bumps the generation and wakes
/// all waiters on every `NSWorkspaceActiveSpaceDidChangeNotification`.
/// Settlement uses per-job [`SpaceSelectLatch`] handles (see
/// [`SpaceSelectWake::subscribe`]) so cancellation pulses exactly the
/// waiting job without faking a space notification. Callbacks stay minimal
/// (locks, increments, notifies; no AX, no snapshot, no log). Portable:
/// pure `Mutex`/`Condvar` semantics on every host.
#[derive(Debug, Clone, Default)]
pub struct SpaceSelectWake {
    inner: Arc<WakeInner>,
}

#[derive(Debug, Default)]
struct WakeInner {
    generation: Mutex<u64>,
    subscribers: Mutex<Vec<std::sync::Weak<LatchInner>>>,
}

#[derive(Debug, Default)]
struct LatchInner {
    state: Mutex<LatchState>,
    cvar: Condvar,
}

#[derive(Debug, Default)]
struct LatchState {
    generation: u64,
    cancelled: bool,
    /// Only the select job awaiting a Dock exit needs a native cancel poke.
    cancel_wake: Option<MainWakeSignal>,
}

/// Outcome of one latch wait: the space generation advanced, the job was
/// cancelled, or the slice of the absolute deadline elapsed with neither.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LatchWait {
    Advanced(u64),
    Cancelled,
    TimedOut,
}

impl SpaceSelectWake {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Current wake generation (monotonic; every active-Space notification
    /// advances it by exactly one).
    #[must_use]
    pub fn generation(&self) -> u64 {
        *self
            .inner
            .generation
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    /// Subscribe one per-job latch at the current generation. The latch
    /// advances on every later notification and pulses promptly on
    /// [`SpaceSelectLatch::cancel`]. Dropping the latch unsubscribes
    /// (the registry prunes expired entries on the next notification).
    #[must_use]
    pub fn subscribe(&self) -> SpaceSelectLatch {
        let latch = Arc::new(LatchInner {
            state: Mutex::new(LatchState {
                generation: self.generation(),
                ..LatchState::default()
            }),
            cvar: Condvar::new(),
        });
        self.inner
            .subscribers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(Arc::downgrade(&latch));
        SpaceSelectLatch { inner: latch }
    }

    /// Record one active-Space notification: bump the generation and pulse
    /// every live subscriber latch. Minimal by construction (locks,
    /// increments, notifies; never blocks on OS reads).
    pub fn notify(&self) {
        {
            let mut generation = self
                .inner
                .generation
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            *generation = generation.wrapping_add(1);
        }
        self.pulse_subscribers();
        self.prune_subscribers();
    }

    /// Pulse every live subscriber without bumping the generation (never
    /// used by the observer: only a real notification advances it).
    fn pulse_subscribers(&self) {
        let subs = self
            .inner
            .subscribers
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        for weak in subs.iter() {
            if let Some(latch) = weak.upgrade() {
                let mut state = latch.state.lock().unwrap_or_else(|e| e.into_inner());
                state.generation = state.generation.wrapping_add(1);
                latch.cvar.notify_all();
            }
        }
    }

    /// Drop expired subscriber entries (bounded registry hygiene; called
    /// on notifications alongside the pulse).
    fn prune_subscribers(&self) {
        if let Ok(mut subs) = self.inner.subscribers.lock() {
            subs.retain(|weak| weak.strong_count() > 0);
        }
    }
}

/// Per-job active-Space plus cancellation latch. `Clone` shares the one
/// job latch (fixtures drive notifications/cancellation deterministically
/// through a clone while the settlement loop waits on the original).
#[derive(Debug, Clone)]
pub struct SpaceSelectLatch {
    inner: Arc<LatchInner>,
}

impl SpaceSelectLatch {
    /// Detached single-event latch for host signals outside the
    /// active-Space wake (the Dock MC-exit watch): no shared wake, no
    /// subscriber registry — the watch callback advances exactly this
    /// latch via [`SpaceSelectLatch::notify`], and the waiter retains an
    /// early delivery through the generation check in
    /// [`SpaceSelectLatch::wait`]. The Dock watch's native source itself
    /// returns its owner from a runloop park.
    #[must_use]
    pub fn detached() -> Self {
        Self {
            inner: Arc::new(LatchInner {
                state: Mutex::new(LatchState::default()),
                cvar: Condvar::new(),
            }),
        }
    }
}

impl SpaceSelectLatch {
    /// Current latch generation (monotonic per notification).
    #[must_use]
    pub fn generation(&self) -> u64 {
        self.inner
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .generation
    }

    /// Whether cancellation was requested for this job.
    #[must_use]
    pub fn cancelled(&self) -> bool {
        self.inner
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .cancelled
    }

    /// Request cancellation for this job and pulse its waiter promptly
    /// (never fakes a space notification: the generation is untouched, so
    /// no waiter can mistake this for arrival). A native cancel wake is
    /// poked after the sticky cancellation bit is set.
    pub fn cancel(&self) {
        let wake = {
            let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            state.cancelled = true;
            state.cancel_wake.clone()
        };
        self.inner.cvar.notify_all();
        if let Some(wake) = wake {
            wake.signal();
        }
    }

    /// Advance this latch directly. The Dock watch calls this on retained
    /// AX exit delivery; ordinary active-Space notifications advance the
    /// latches through [`SpaceSelectWake::notify`].
    pub fn notify(&self) {
        let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        state.generation = state.generation.wrapping_add(1);
        self.inner.cvar.notify_all();
    }

    /// Poke the owner's native park on cancellation. An already-requested
    /// cancellation also pokes on attach. Space notifications are not
    /// cancellations and do not wake the Dock exit wait.
    pub(crate) fn attach_cancel_wake(&self, wake: MainWakeSignal) {
        let pending = {
            let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            state.cancel_wake = Some(wake.clone());
            state.cancelled
        };
        if pending {
            wake.signal();
        }
    }

    /// Wait until the generation moves past `from`, cancellation arrives,
    /// or `timeout` elapses. The call may sleep several times within the
    /// slice; spurious or early timeout reports re-wait the remainder, so
    /// `TimedOut` always means the full slice elapsed with no event.
    pub fn wait(&self, from: u64, timeout: std::time::Duration) -> LatchWait {
        let deadline = std::time::Instant::now() + timeout;
        self.wait_until(
            from,
            deadline,
            |cvar, guard, dur| {
                let (guard, res) = cvar.wait_timeout(guard, dur).unwrap_or_else(|e| {
                    let (guard, result) = e.into_inner();
                    (guard, result)
                });
                (guard, res.timed_out())
            },
            std::time::Instant::now,
        )
    }

    fn wait_until<S, C>(
        &self,
        from: u64,
        deadline: std::time::Instant,
        mut sleep: S,
        mut clock: C,
    ) -> LatchWait
    where
        S: for<'x> FnMut(
            &'x std::sync::Condvar,
            std::sync::MutexGuard<'x, LatchState>,
            std::time::Duration,
        ) -> (std::sync::MutexGuard<'x, LatchState>, bool),
        C: FnMut() -> std::time::Instant,
    {
        let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.cancelled {
            return LatchWait::Cancelled;
        }
        if state.generation != from {
            return LatchWait::Advanced(state.generation);
        }
        loop {
            let now = clock();
            if now >= deadline {
                return LatchWait::TimedOut;
            }
            let timed_out;
            (state, timed_out) = sleep(&self.inner.cvar, state, deadline - now);
            if state.cancelled {
                return LatchWait::Cancelled;
            }
            if state.generation != from {
                return LatchWait::Advanced(state.generation);
            }
            // An early timeout report is not the bound (condvar wakes can
            // land short of the slice): re-wait the remainder so one call
            // spans the full slice. Settlers trust `TimedOut` as
            // bound-reached; an early return would spend an extra proof
            // read with no event behind it.
            if timed_out && clock() >= deadline {
                return LatchWait::TimedOut;
            }
        }
    }
}

/// Outcome of one main-thread host park: a publisher signalled since the
/// snapshot, or the deadline elapsed with no signal. Portable (returned by
/// the macOS runloop park and the stub condvar park alike).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MainPark {
    Signaled,
    TimedOut,
}

/// Outcome of one native runloop park on a thread-affine runloop wake:
/// the shared wake advanced past the caller's snapshot, some installed
/// runloop source was handled before the deadline (an AX notification,
/// app/input work), or the deadline itself elapsed. `SourceHandled` is
/// explicitly not a timeout: the caller re-takes its sticky state and
/// parks again for the remaining time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunloopPark {
    Signaled,
    SourceHandled,
    TimedOut,
}

/// Host event-driven wake generation shared between native publishers
/// (engine claim stores, effect-owner terminal finishes, owner thread
/// exits, display/Space observer callbacks) and host runloop waiters: the
/// main-thread tile controller and thread-affine worker parks such as the
/// Dock MC-exit wait.
///
/// Race-closed protocol (causal identity, never timing): every publisher
/// sets its sticky work flag FIRST (claim slot, settle atomic, display
/// dirty, retained-exit generation, cancellation bit) and calls
/// [`MainWakeSignal::signal`] SECOND; the waiter snapshots
/// [`MainWakeSignal::generation`] FIRST, takes the sticky work SECOND, and
/// parks only when no work is pending. The park rechecks the generation
/// before entering the host runloop, so a signal-before-park never sleeps;
/// a signal during the park arrives as a ready runloop source (self-pipe
/// byte on macOS) and returns promptly; a signal after the park returns is
/// caught by the next work take. Sticky flags stay the work truth — the
/// generation only shortens the wait, and the pipe byte is only the
/// runloop poke (best-effort, never correctness).
///
/// Portable: `std` atomics plus a condition variable for the non-macOS
/// stub park and offline protocol tests. No timers, no polling, no
/// retries. `Clone` shares the one wake (production publishers and
/// fixtures drive signals deterministically through a clone while the
/// waiter parks on the original); `Send + Sync` by construction (only
/// `std` atomics, containers, and an owned-pipe handle cross threads — no
/// custom `unsafe impl`, no foreign pointer; the macOS self-pipe write
/// end is a shared `Arc<OwnedFd>` whose last drop closes it, so a
/// concurrent signal can never write a closed or reused fd).
#[derive(Debug, Clone, Default)]
pub struct MainWakeSignal {
    inner: Arc<MainWakeInner>,
}

#[derive(Debug, Default)]
struct MainWakeInner {
    generation: AtomicU64,
    parked: Mutex<()>,
    cvar: Condvar,
    /// Shared ownership of the macOS self-pipe write end (`None` =
    /// detached): installed once by `MainRunloopWake`, cleared at
    /// teardown. The installing wake keeps its own clone, so the fd stays
    /// open (and every in-flight `signal` stays valid) until the last
    /// clone drops — no writer can race the reader's close, and a write
    /// after the read end closed fails closed as `EPIPE` (never `SIGPIPE`:
    /// the write end is created `NOSIGPIPE`), ignored by construction.
    #[cfg(target_os = "macos")]
    poke: Mutex<Option<Arc<OwnedFd>>>,
}

impl MainWakeSignal {
    /// Detached signal: generation bookkeeping only, no host poke. Handoff
    /// default until the tile controller installs the real wake; portable
    /// protocol tests use this directly.
    #[must_use]
    pub fn detached() -> Self {
        Self::default()
    }

    /// Current wake generation (monotonic; every [`MainWakeSignal::signal`]
    /// advances it by exactly one).
    #[must_use]
    pub fn generation(&self) -> u64 {
        self.inner.generation.load(Ordering::SeqCst)
    }

    /// Record one publisher event: bump the generation, poke the host
    /// runloop (macOS installed wake only), and pulse portable parkers.
    /// Minimal by construction (atomic bump, one nonblocking byte, notify;
    /// never blocks on OS reads). Call only AFTER setting the sticky work
    /// flag — the flag is the truth, this only shortens the wait (see the
    /// protocol on [`MainWakeSignal`]).
    pub fn signal(&self) {
        self.inner.generation.fetch_add(1, Ordering::SeqCst);
        #[cfg(target_os = "macos")]
        {
            // The shared clone keeps the write end alive across this write:
            // the installing wake's teardown can neither close nor reuse
            // the fd under us. A full pipe is already readable; EPIPE
            // means the reader tore down (NOSIGPIPE). Retry EINTR: it
            // would otherwise leave an already parked reader asleep.
            let pipe: Option<Arc<OwnedFd>> = self
                .inner
                .poke
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .clone();
            if let Some(pipe) = pipe {
                let buf = [1u8];
                loop {
                    // SAFETY: the fd and one-byte buffer are live for the
                    // call; the pipe is nonblocking.
                    if unsafe {
                        libc::write(pipe.as_fd().as_raw_fd(), buf.as_ptr().cast(), buf.len())
                    } >= 0
                        || std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted
                    {
                        break;
                    }
                }
            }
        }
        // Portable parkers (stub/offline waits) pulse under the park
        // mutex: a waiter holding it across its generation check can never
        // miss this notify (see `wait_for_advance`).
        let _guard = self
            .inner
            .parked
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        self.inner.cvar.notify_all();
    }

    /// Share ownership of the self-pipe write end at [`RunloopWake`]
    /// install (macOS only); [`MainWakeSignal::detach_pipe`] clears it
    /// again at teardown. Either side may drop first: the fd closes with
    /// the last clone.
    #[cfg(target_os = "macos")]
    pub(crate) fn attach_pipe(&self, pipe: Arc<OwnedFd>) {
        *self
            .inner
            .poke
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = Some(pipe);
    }

    /// Release the shared write end (macOS teardown only). In-flight
    /// `signal` calls hold their own clone, so they stay valid; later
    /// signals degrade to generation-only.
    #[cfg(target_os = "macos")]
    pub(crate) fn detach_pipe(&self) {
        *self
            .inner
            .poke
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = None;
    }

    /// Portable indefinite wait until the generation moves past `seen`
    /// (the stub owner's park: no host runloop exists, so every publisher
    /// must notify this condvar). Spurious wakeups re-check and re-wait;
    /// there is no timeout and no periodic wake. macOS host owners park in
    /// their runloop via [`RunloopWake::park`] instead so native sources
    /// keep servicing.
    #[cfg(not(target_os = "macos"))]
    pub fn wait_for_change(&self, seen: u64) {
        let mut guard = self
            .inner
            .parked
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        while self.inner.generation.load(Ordering::SeqCst) == seen {
            guard = self
                .inner
                .cvar
                .wait(guard)
                .unwrap_or_else(|poison| poison.into_inner());
        }
    }

    /// Portable wait until the generation moves past `from` or `timeout`
    /// elapses (stub park plus offline protocol tests; macOS host waiters
    /// park in their runloop via `RunloopWake` instead so native sources
    /// keep servicing). Spurious wakeups re-wait within the remaining
    /// slice. Returns true on signal, false on timeout.
    pub fn wait_for_advance(&self, from: u64, timeout: std::time::Duration) -> bool {
        let mut guard = self
            .inner
            .parked
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if self.inner.generation.load(Ordering::SeqCst) != from {
            return true;
        }
        let deadline = std::time::Instant::now() + timeout;
        loop {
            let now = std::time::Instant::now();
            if now >= deadline {
                return self.inner.generation.load(Ordering::SeqCst) != from;
            }
            let (next, res) = self
                .inner
                .cvar
                .wait_timeout(guard, deadline - now)
                .unwrap_or_else(|poison| {
                    let (next, res) = poison.into_inner();
                    (next, res)
                });
            guard = next;
            if self.inner.generation.load(Ordering::SeqCst) != from {
                return true;
            }
            if res.timed_out() {
                return self.inner.generation.load(Ordering::SeqCst) != from;
            }
        }
    }
}

// -- Keyboard-layout translation + change notification (portable state) --
//
// SDK ground (CLT `TextInputSources.h` / `UnicodeUtilities.h`): TIS
// copy functions return +1 sources; `TISGetInputSourceProperty` is
// Get-rule (borrowed) and yields 'uchr' `CFData` for
// `kTISPropertyUnicodeKeyLayoutData` (NULL for non-layout sources).
// The TextInputSources API is documented main-thread-only for UI
// apps, so the macOS getter takes a `MainThreadMarker`.
// `UCKeyTranslate` modifier state is `((modifiers) >> 8) & 0xFF`;
// only the base plane (modifier state 0) is translated — mnemonic
// resolution consults base glyphs only. Display action plus the
// no-dead-keys option keep calls side-effect free.
// `kTISNotifySelectedKeyboardInputSourceChanged` is a CF distributed
// notification, delivered on the main run loop in a common mode
// (Foundation distributed-center header): main-thread install, and
// the callback only marks the sticky state below.

/// Distributed notification name for a selected-source change:
/// pinned literal equal to the SDK extern
/// `kTISNotifySelectedKeyboardInputSourceChanged` value.
#[cfg(target_os = "macos")]
const KEYBOARD_LAYOUT_NOTIFY_NAME: &str =
    "com.apple.Carbon.TISNotifySelectedKeyboardInputSourceChanged";

/// `TISGetInputSourceProperty` key for the 'uchr' layout bytes:
/// pinned literal equal to the SDK extern
/// `kTISPropertyUnicodeKeyLayoutData` value.
#[cfg(target_os = "macos")]
const KEYBOARD_LAYOUT_PROPERTY_KEY: &str = "TISPropertyUnicodeKeyLayoutData";

/// Which TIS copy route produced a [`KeyboardLayoutSnapshot`]: the
/// currently selected keyboard layout, or the ASCII-capable fallback
/// used only when the current route offered no 'uchr' data or its
/// table carried no ASCII letter (a non-Latin layout). Diagnostic
/// kind only — never a source identifier or localized name.
#[cfg(target_os = "macos")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum KeyboardLayoutSourceKind {
    /// `TISCopyCurrentKeyboardLayoutInputSource`.
    CurrentLayout,
    /// `TISCopyCurrentASCIICapableKeyboardLayoutInputSource`.
    AsciiCapableFallback,
}

/// Per-virtual-keycode mnemonic glyph for one layout: index is the
/// macOS virtual keycode (0..=127); each entry is the base-plane
/// glyph, `Some` only for a single ASCII letter/digit glyph (see
/// [`keyboard_layout_glyph`]). Physical keycodes never change with the
/// layout; only these glyphs do.
#[cfg(target_os = "macos")]
type KeyboardLayoutTable = [Option<u8>; 128];

/// One layout read plus its route: the table for mnemonic matching,
/// and the source kind for diagnostics. Carries no source ID, name, or
/// localized title.
#[cfg(target_os = "macos")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct KeyboardLayoutSnapshot {
    pub source: KeyboardLayoutSourceKind,
    pub table: KeyboardLayoutTable,
}

/// Pure glyph filter over one `UCKeyTranslate` output: `Some(byte)`
/// only for exactly one UTF-16 code unit that is an ASCII letter or
/// digit. Multi-character output (sequences, compositions), dead-key
/// residue, punctuation/space, and non-ASCII glyphs are all `None` —
/// only letters/digits can be mnemonics. Unit-tested; no OS touch.
#[cfg(any(target_os = "macos", test))]
fn keyboard_layout_glyph(unichars: &[u16]) -> Option<u8> {
    let [only] = unichars else {
        return None;
    };
    let byte = u8::try_from(*only).ok()?;
    byte.is_ascii_alphanumeric().then_some(byte)
}

/// Route gate for one translated table: usable only when at least
/// one entry is an ASCII letter. Non-Latin 'uchr' layouts (Cyrillic,
/// Greek, Hebrew, Arabic) translate to no ASCII letters — digits may
/// still appear — so the current-layout route is rejected and the
/// ASCII-capable route is tried instead of resolving mnemonics
/// against US ANSI positions. Pure; unit-tested.
#[cfg(any(target_os = "macos", test))]
#[must_use]
fn keyboard_layout_table_has_ascii_letter(table: &[Option<u8>]) -> bool {
    table
        .iter()
        .any(|glyph| matches!(glyph, Some(letter) if letter.is_ascii_alphabetic()))
}

/// Sticky coalesced keyboard-layout-change state shared between the
/// main-thread distributed observer (macOS guard in this module) and
/// the main-loop consumer: the callback sets the dirty bit FIRST and
/// signals the wake SECOND (the [`MainWakeSignal`] protocol); the
/// consumer snapshots the wake generation first, takes the dirty bit
/// second, reads a fresh snapshot only on a take, and parks only when
/// nothing is pending. Bursts coalesce into one take.
#[cfg(any(target_os = "macos", test))]
#[derive(Debug, Clone, Default)]
pub(crate) struct KeyboardLayoutChangeState {
    inner: Arc<KeyboardLayoutChangeInner>,
}

#[cfg(any(target_os = "macos", test))]
#[derive(Debug, Default)]
struct KeyboardLayoutChangeInner {
    dirty: AtomicBool,
    wake: MainWakeSignal,
}

#[cfg(any(target_os = "macos", test))]
impl KeyboardLayoutChangeState {
    /// State whose marks also poke `wake` (production shape: build it
    /// with the consuming main loop's wake clone).
    pub(crate) fn with_wake(wake: MainWakeSignal) -> Self {
        Self {
            inner: Arc::new(KeyboardLayoutChangeInner {
                dirty: AtomicBool::new(false),
                wake,
            }),
        }
    }

    /// Record one layout-change notification: dirty bit first, wake
    /// signal second. Minimal by construction (one atomic store plus
    /// the wake poke; never reads TIS, never blocks on OS reads, never
    /// logs). Safe to call from the distributed-observer callback.
    pub(crate) fn mark_changed(&self) {
        self.inner.dirty.store(true, Ordering::SeqCst);
        self.inner.wake.signal();
    }

    /// Take and clear the sticky dirty bit: true when a fresh layout
    /// re-read is owed (coalesced; exactly one true per burst).
    #[must_use]
    pub(crate) fn take_changed(&self) -> bool {
        self.inner.dirty.swap(false, Ordering::SeqCst)
    }
}

/// `F_SETNOSIGPIPE` from xnu `sys/fcntl.h` (value 73; absent from the
/// pinned libc, same local constant as the runloop wake pipe): writes
/// with no reader fail closed as `EPIPE` instead of raising `SIGPIPE`.
#[cfg(target_os = "macos")]
const DIR_WATCH_SET_NOSIGPIPE: libc::c_int = 73;

/// Set nonblocking, close-on-exec, and `NOSIGPIPE` on one fresh dir-watch
/// pipe end. Fails closed; the caller owns cleanup on error.
#[cfg(target_os = "macos")]
fn dir_watch_pipe_end(fd: libc::c_int) -> Result<(), String> {
    // SAFETY: `fcntl` flag twiddles on a just-created owned pipe end;
    // checked returns, no memory access.
    unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFL);
        if flags < 0 {
            return Err("dir watch pipe flags unreadable".to_owned());
        }
        if libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) < 0 {
            return Err("dir watch pipe nonblocking refused".to_owned());
        }
        if libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) < 0 {
            return Err("dir watch pipe cloexec refused".to_owned());
        }
        if libc::fcntl(fd, DIR_WATCH_SET_NOSIGPIPE, 1) < 0 {
            return Err("dir watch pipe nosigpipe refused".to_owned());
        }
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn zero_kevent() -> libc::kevent {
    libc::kevent {
        ident: 0,
        filter: 0,
        flags: 0,
        fflags: 0,
        data: 0,
        udata: std::ptr::null_mut(),
    }
}

/// Whether `name` names a normal regular file directly inside the
/// pinned directory `dir`: `fstatat` relative to the opened fd with
/// `AT_SYMLINK_NOFOLLOW`, so neither a path replacement nor a symlink
/// or non-regular marker at the same path can impersonate the exact
/// run's marker. Pure read; `EINTR` retries, every refusal is false.
#[cfg(target_os = "macos")]
pub(crate) fn dir_marker_present(dir: &std::fs::File, name: &std::ffi::CStr) -> bool {
    use std::os::unix::io::AsFd;
    let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
    loop {
        // SAFETY: `dir` is a live opened directory fd; `name` is a
        // NUL-terminated basename owned by the caller for the call;
        // `stat` is a live stack cell the kernel fills on success.
        let rc = unsafe {
            libc::fstatat(
                dir.as_fd().as_raw_fd(),
                name.as_ptr(),
                stat.as_mut_ptr(),
                libc::AT_SYMLINK_NOFOLLOW,
            )
        };
        if rc == 0 {
            // SAFETY: success initializes the whole struct.
            let stat = unsafe { stat.assume_init() };
            return stat.st_mode & libc::S_IFMT == libc::S_IFREG;
        }
        if std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted {
            return false;
        }
    }
}

/// Wake outcome of one [`DirWatch::wait`]: the cancel pipe fired, a
/// watched directory changed, or the caller's timeout elapsed.
#[cfg(target_os = "macos")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DirWait {
    TimedOut,
    Cancelled,
    Changed,
}

/// Cancel handle for a [`DirWatch`]: [`DirWatchCancel::wake`] writes one
/// byte to the watch's self-pipe so a parked `kevent` wait returns at
/// once. The shared write end keeps the fd valid across concurrent
/// wakes; a wake after the reader closed fails closed (`EPIPE`), ignored.
#[cfg(target_os = "macos")]
#[derive(Debug, Clone)]
pub(crate) struct DirWatchCancel {
    write: Arc<OwnedFd>,
}

#[cfg(target_os = "macos")]
impl DirWatchCancel {
    pub(crate) fn wake(&self) {
        let buf = [1u8];
        loop {
            // SAFETY: the shared write end stays alive across this write
            // (the `Arc` is held by every live cancel handle); the pipe
            // is nonblocking, so a full pipe reports already-readable.
            let written = unsafe {
                libc::write(
                    self.write.as_fd().as_raw_fd(),
                    buf.as_ptr().cast(),
                    buf.len(),
                )
            };
            if written >= 0
                || std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted
            {
                break;
            }
        }
    }
}

/// macOS kqueue watch on one owned run directory: `EVFILT_VNODE` on the
/// opened directory plus `EVFILT_READ` on a cancel self-pipe.
/// [`DirWatch::wait`] parks in `kevent` until the directory changes,
/// the cancel pipe fires, or the caller's deadline elapses — there is
/// no timer and no polling interval of its own.
///
/// The opened directory fd pins the exact inode registered at
/// construction. A replacement directory at the same path is NEVER
/// followed as if it were that exact run: [`DirWatch::path_is_watched`]
/// reports false once the path stops naming the pinned inode (rename,
/// unlink, or recreation all surface as vnode events on the pinned fd),
/// and the caller treats that as watcher loss. Registration uses
/// `EV_CLEAR` (edge-delivered), so callers MUST check their predicate
/// once after construction (covering a file created before
/// registration) and again after every wake.
#[cfg(target_os = "macos")]
pub(crate) struct DirWatch {
    kq: OwnedFd,
    dir_file: std::fs::File,
    dir_key: (u64, u64),
    cancel_read: OwnedFd,
}

#[cfg(target_os = "macos")]
impl DirWatch {
    /// Open `dir`, create the queue plus cancel pipe, and register both
    /// filters before returning (the caller's post-construction
    /// predicate check therefore races no registration gap). Fails
    /// closed on any refusal; callers must not fall back to polling
    /// when this refuses.
    pub(crate) fn new(dir: &std::path::Path) -> Result<(Self, DirWatchCancel), String> {
        use std::os::unix::fs::MetadataExt;
        use std::os::unix::io::FromRawFd;
        let dir_file =
            std::fs::File::open(dir).map_err(|error| format!("dir watch open refused: {error}"))?;
        let dir_meta = dir_file
            .metadata()
            .map_err(|error| format!("dir watch stat refused: {error}"))?;
        if !dir_meta.is_dir() {
            return Err("dir watch target is not a directory".to_owned());
        }
        // SAFETY: `kqueue` creates a fresh queue fd owned below; the
        // return is checked before any other use.
        let kq = unsafe { libc::kqueue() };
        if kq < 0 {
            return Err(format!(
                "dir watch kqueue refused: {}",
                std::io::Error::last_os_error()
            ));
        }
        // SAFETY: `kqueue` succeeded, so the fd is fresh and owned here.
        let kq = unsafe { OwnedFd::from_raw_fd(kq) };
        let mut fds = [0 as libc::c_int; 2];
        // SAFETY: `pipe` writes two fresh fds into the stack array on
        // success; checked return before any other use.
        if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
            return Err(format!(
                "dir watch pipe refused: {}",
                std::io::Error::last_os_error()
            ));
        }
        // SAFETY: `pipe` succeeded, so both entries are fresh owned fds;
        // `OwnedFd` closes them on every path below.
        let cancel_read = unsafe { OwnedFd::from_raw_fd(fds[0]) };
        let cancel_write = unsafe { OwnedFd::from_raw_fd(fds[1]) };
        dir_watch_pipe_end(cancel_read.as_raw_fd())?;
        dir_watch_pipe_end(cancel_write.as_raw_fd())?;
        let watch = Self {
            kq,
            dir_file,
            dir_key: (dir_meta.dev(), dir_meta.ino()),
            cancel_read,
        };
        watch.register_vnode(watch.dir_file.as_fd().as_raw_fd())?;
        watch.register_readable()?;
        Ok((
            watch,
            DirWatchCancel {
                write: Arc::new(cancel_write),
            },
        ))
    }

    /// Park until a watched directory changes, [`DirWatchCancel::wake`]
    /// fires, or `timeout` elapses (`None` parks indefinitely; only a
    /// real event or a cancel returns). `EINTR` retries within the
    /// caller's remaining slice.
    pub(crate) fn wait(&self, timeout: Option<std::time::Duration>) -> Result<DirWait, String> {
        let deadline = timeout.map(|limit| std::time::Instant::now() + limit);
        let mut events = [zero_kevent(), zero_kevent(), zero_kevent(), zero_kevent()];
        loop {
            let mut span = libc::timespec {
                tv_sec: 0,
                tv_nsec: 0,
            };
            let span_ptr = match deadline {
                None => std::ptr::null(),
                Some(end) => {
                    let remaining = end.saturating_duration_since(std::time::Instant::now());
                    span.tv_sec =
                        libc::time_t::try_from(remaining.as_secs()).unwrap_or(libc::time_t::MAX);
                    span.tv_nsec = remaining.subsec_nanos() as libc::c_long;
                    &span
                }
            };
            // SAFETY: the queue fd is owned by `self`; the changelist is
            // empty (null/0), the event buffer is a live stack array, and
            // `span` outlives the call. Returns are checked per branch.
            let count = unsafe {
                libc::kevent(
                    self.kq.as_fd().as_raw_fd(),
                    std::ptr::null(),
                    0,
                    events.as_mut_ptr(),
                    events.len() as libc::c_int,
                    span_ptr,
                )
            };
            if count < 0 {
                let error = std::io::Error::last_os_error();
                if error.kind() == std::io::ErrorKind::Interrupted {
                    if deadline.is_some_and(|end| std::time::Instant::now() >= end) {
                        return Ok(DirWait::TimedOut);
                    }
                    continue;
                }
                return Err(format!("dir watch wait refused: {error}"));
            }
            let mut cancelled = false;
            let mut changed = false;
            for event in &events[..count as usize] {
                if event.flags & libc::EV_ERROR != 0 {
                    // `kevent` is packed: copy the payload out before use.
                    let data = event.data;
                    return Err(format!("dir watch event error: {data}"));
                }
                if event.filter == libc::EVFILT_READ
                    && event.ident == self.cancel_read.as_raw_fd() as libc::uintptr_t
                {
                    cancelled = true;
                } else if event.filter == libc::EVFILT_VNODE {
                    changed = true;
                }
            }
            return Ok(if cancelled {
                DirWait::Cancelled
            } else if changed {
                DirWait::Changed
            } else {
                DirWait::TimedOut
            });
        }
    }

    /// Whether `dir` still names the exact directory pinned at
    /// construction (same device/inode through the opened path). False
    /// when the path is missing, is not a directory, or names a
    /// replacement directory: the pinned watch must never follow a
    /// replacement as if it were the exact owned run, so callers treat
    /// false (after a vnode wake) as watcher loss.
    pub(crate) fn path_is_watched(&self, dir: &std::path::Path) -> bool {
        use std::os::unix::fs::MetadataExt;
        let Ok(file) = std::fs::File::open(dir) else {
            return false;
        };
        let Ok(meta) = file.metadata() else {
            return false;
        };
        meta.is_dir() && (meta.dev(), meta.ino()) == self.dir_key
    }

    /// Pin-validated marker read: whether `name` is a normal regular
    /// file inside the pinned directory (see [`dir_marker_present`]).
    /// Reads through the pinned fd, so a replacement directory at the
    /// same path can never present its marker as this run's.
    pub(crate) fn marker_present(&self, name: &std::ffi::CStr) -> bool {
        dir_marker_present(&self.dir_file, name)
    }

    /// Duplicate handle to the pinned directory fd, for pin-validated
    /// marker reads off the watcher thread (same inode for the run).
    pub(crate) fn pinned_dir(&self) -> Result<std::fs::File, String> {
        self.dir_file
            .try_clone()
            .map_err(|error| format!("dir watch pin clone refused: {error}"))
    }

    fn register_vnode(&self, fd: libc::c_int) -> Result<(), String> {
        self.submit(libc::kevent {
            ident: fd as libc::uintptr_t,
            filter: libc::EVFILT_VNODE,
            flags: libc::EV_ADD | libc::EV_CLEAR,
            fflags: libc::NOTE_WRITE | libc::NOTE_DELETE | libc::NOTE_RENAME | libc::NOTE_EXTEND,
            data: 0,
            udata: std::ptr::null_mut(),
        })
    }

    fn register_readable(&self) -> Result<(), String> {
        self.submit(libc::kevent {
            ident: self.cancel_read.as_raw_fd() as libc::uintptr_t,
            filter: libc::EVFILT_READ,
            flags: libc::EV_ADD | libc::EV_CLEAR,
            fflags: 0,
            data: 0,
            udata: std::ptr::null_mut(),
        })
    }

    fn submit(&self, change: libc::kevent) -> Result<(), String> {
        let mut events = [zero_kevent()];
        // Registration must not wait: a null timeout with an event
        // buffer would park until an event arrives, so submit with a
        // zero timeout and collect only the registration receipt/error.
        let zero = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        loop {
            // SAFETY: both buffers (and `zero`) are live stack values
            // for the call; the queue fd is owned by `self`. The result
            // count and any `EV_ERROR` payload are checked before
            // returning.
            let count = unsafe {
                libc::kevent(
                    self.kq.as_fd().as_raw_fd(),
                    &change,
                    1,
                    events.as_mut_ptr(),
                    1,
                    &zero,
                )
            };
            if count < 0 {
                let error = std::io::Error::last_os_error();
                if error.kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(format!("dir watch kevent refused: {error}"));
            }
            if count == 1 && events[0].flags & libc::EV_ERROR != 0 {
                // `kevent` is packed: copy the payload out before use.
                let data = events[0].data;
                return Err(format!("dir watch registration refused: {data}"));
            }
            return Ok(());
        }
    }
}

/// Outcome of one bounded per-app AX observation run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AxObserveOutcome {
    pub notifications_added: u32,
    pub notifications_received: u32,
    pub messaging_timeout_set: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AxObserveError {
    InvalidPid(String),
    Unsupported(String),
    System(String),
}

impl std::fmt::Display for AxObserveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidPid(r) => write!(f, "invalid pid: {r}"),
            Self::Unsupported(r) => write!(f, "unsupported: {r}"),
            Self::System(r) => write!(f, "AX system error: {r}"),
        }
    }
}

impl std::error::Error for AxObserveError {}

/// App-level session notification names (observed on the application
/// element; each fires for any window of the app). Names per the surveyed
/// AX notification taxonomy (AXSwift `AXNotification`: windowCreated,
/// focusedWindowChanged, windowMoved, windowResized) plus
/// `AXMainWindowChanged` (glide `src/actor/app.rs` `APP_NOTIFICATIONS`, rift
/// `src/actor/app.rs` `APP_NOTIFICATIONS`); registration success
/// is still verified per name at runtime — an unsupported name fails to add.
pub const AX_SESSION_APP_NOTIFICATIONS: &[&str] = &[
    "AXWindowCreated",
    "AXFocusedWindowChanged",
    "AXMainWindowChanged",
    "AXWindowMoved",
    "AXWindowResized",
];

/// Window-level session notification names (observed on the joined owned
/// window element, never a foreign one). `AXUIElementDestroyed` covers the
/// owned window's teardown; `AXMoved`/`AXResized` are the element-level
/// companions of the app-level move/resize notifications;
/// `AXWindowMiniaturized`/`AXWindowDeminiaturized` cover minimize/restore
/// (yabai `src/window.h` `ax_window_notification`, AeroSpace
/// `Sources/AppBundle/tree/MacApp.swift` `AxWindow.new`, glide
/// `src/actor/app.rs` `WINDOW_NOTIFICATIONS`, rift `src/actor/app.rs`
/// `WINDOW_NOTIFICATIONS` — all four subscribe minimize/deminimize on the
/// window element, never app-level only).
pub const AX_SESSION_WINDOW_NOTIFICATIONS: &[&str] = &[
    "AXMoved",
    "AXResized",
    "AXUIElementDestroyed",
    "AXWindowMiniaturized",
    "AXWindowDeminiaturized",
];

/// Outcome of one bounded owned-session observation run. `notifications_added`
/// names exactly what registered; `notifications_received` carries per-name
/// delivery counts (names absent from it delivered zero). Counts only — never
/// titles, frames, or content.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AxSessionOutcome {
    pub notifications_added: Vec<String>,
    pub notifications_received: Vec<(String, u32)>,
    pub messaging_timeout_set: bool,
}

/// One managed display's Space membership. IDs only; no names, no content.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlsDisplay {
    pub uuid: Option<String>,
    pub spaces: Vec<u64>,
    pub current: Option<u64>,
}

/// One effective symbolic-hotkey entry from public Carbon
/// `CopySymbolicHotKeys`: the effective chord (virtual keycode plus Carbon
/// modifier bits, raw as reported) plus its enabled flag. Carries NO
/// symbolic ID: the SDK documents no way to map an entry back to a
/// preference-pane hotkey, so array index is never an ID. Callers match
/// chords (with the automatic Fn bit stripped) and report corroboration,
/// never attribution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SymbolicHotKeyEntry {
    pub keycode: u32,
    pub carbon_modifiers: u32,
    pub enabled: bool,
}

/// Read-only Space type from `SLSSpaceGetType` (signature pinned against
/// yabai `src/misc/extern.h`: `extern int SLSSpaceGetType(int cid,
/// uint64_t sid)`; type ids pinned against yabai `src/space.c`
/// (`space_is_user`, `space_is_fullscreen`, `space_is_system`): 0=user,
/// 4=fullscreen, 2=system). Plain data only, never a pointer across the
/// boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SlsSpaceType {
    User,
    Fullscreen,
    System,
    Other(i32),
}

/// Pure mapping of the raw `SLSSpaceGetType` integer to [`SlsSpaceType`].
/// No live state: unknown ids stay `Other`, never guessed into a known
/// kind.
pub fn classify_space_type(raw: i32) -> SlsSpaceType {
    match raw {
        0 => SlsSpaceType::User,
        4 => SlsSpaceType::Fullscreen,
        2 => SlsSpaceType::System,
        other => SlsSpaceType::Other(other),
    }
}

/// Dock Mission Control exit notification name: yabai `dd84572`
/// `src/mission_control.c` observes exactly this private notification on
/// the Dock application element (`kAXExposeExit`) and marks Mission
/// Control inactive only in its callback. The AX `mc`-group presence the
/// close poll reads is NOT the same contract (it can read absent while
/// Dock still gates gestures), so a post-create select must wait for this
/// exact name — never a sibling (`AXExposeShowAllWindows`,
/// `AXExposeShowFrontWindows`, `AXExposeShowDesktop`) and never group
/// absence.
pub const MC_EXIT_NOTIFICATION: &str = "AXExposeExit";

/// Pure match over the exact Dock exit notification name. Wrong AX names
/// never signal (unit-tested with real-shaped names; no live state).
#[must_use]
pub fn is_mc_exit_notification(name: &str) -> bool {
    name == MC_EXIT_NOTIFICATION
}

/// Safe delegate for one Dock notification delivery: advances `latch`
/// exactly on the exit name and ignores every other AX notification. The
/// extern observer callback is the only production caller; tests drive
/// this directly with injected name streams (no live AX). Returns whether
/// this delivery was the exit.
pub fn handle_dock_exit_notification(name: &str, latch: &SpaceSelectLatch) -> bool {
    if is_mc_exit_notification(name) {
        latch.notify();
        true
    } else {
        false
    }
}

/// Outcome of one bounded event-tap run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TapRunReport {
    pub created: bool,
    /// Exact-chord matches observed (KeyDown/KeyUp with exact modifiers).
    pub matched: u32,
    /// Exact-chord events suppressed (only when armed via `--suppress`;
    /// always 0 in observe-only runs).
    pub suppressed: u32,
    /// Key deliveries seen (KeyDown/KeyUp only; FlagsChanged excluded).
    pub deliveries: u32,
    pub reenabled_after_timeout_disable: bool,
    pub stopped_on_second_disable: bool,
    /// Count of observed `TapDisabledByTimeout` notifications this run.
    pub timeout_disables: u32,
    /// True once a `TapDisabledByUserInput` notification ends the run. A
    /// user disable is never re-enabled: the run stops truthfully instead.
    pub user_disabled: bool,
    /// Whether this run armed exact-chord suppression (`--suppress`).
    pub suppress_armed: bool,
    pub requested_secs: u64,
    pub elapsed_secs: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TapSetupError {
    Denied(String),
    Runloop(String),
}

impl std::fmt::Display for TapSetupError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Denied(r) => write!(f, "event tap denied: {r}"),
            Self::Runloop(r) => write!(f, "event tap runloop error: {r}"),
        }
    }
}

impl std::error::Error for TapSetupError {}

// -- Loaded Mach-O symtab lookup for the internal bridged dispatcher --
//
// Pinned against yabai `src/yabai.c:149` (via `src/misc/macho_dlsym.h:55-80`):
// the async bridged dispatcher is looked up in the loaded SkyLight image's
// symbol table for the exact internal C++ name below. That symbol is not
// exported, so `dlsym` on the unmangled name misses it while the ObjC
// operation class still resolves. The macOS path mirrors yabai: find the
// loaded SkyLight image via dyld, read `__LINKEDIT` plus `LC_SYMTAB`, scan
// `nlist_64` for the exact name, return `n_value + slide`. Dependency-free,
// every bound checked: malformed metadata fails closed (`None`).
//
// Numeric/layout pins verified against the local CLT SDK
// (`mach-o/loader.h`, `mach-o/nlist.h`, `mach-o/dyld.h`): `MH_MAGIC_64`
// `0xfeedfacf`, `LC_SEGMENT_64` `0x19`, `LC_SYMTAB` `0x2`; `nlist_64` is
// `u32 strx, u8 type, u8 sect, u16 desc, u64 value` (16 bytes, little-endian
// on Apple Silicon); dyld getters are `_dyld_image_count`,
// `_dyld_get_image_name`, `_dyld_get_image_header`,
// `_dyld_get_image_vmaddr_slide`.
///
/// Live code plus portable unit tests share this parser, so it is gated to
/// macOS-or-test (never dead code on other platforms).
/// Exact internal bridged-dispatcher symbol (yabai `src/yabai.c:149`).
#[cfg(any(target_os = "macos", test))]
const BRIDGED_DISPATCHER_SYMBOL: &[u8] = b"__ZL54SLSPerformAsynchronousBridgedWindowManagementOperationP47SLSAsynchronousBridgedWindowManagementOperation";

/// Loaded-image path the dispatcher is resolved from (yabai `src/yabai.c:149`).
#[cfg(target_os = "macos")]
const BRIDGED_SKYLIGHT_IMAGE: &[u8] =
    b"/System/Library/PrivateFrameworks/SkyLight.framework/Versions/A/SkyLight";

#[cfg(any(target_os = "macos", test))]
const MH_MAGIC_64: u32 = 0xfeedfacf;
#[cfg(any(target_os = "macos", test))]
const LC_SEGMENT_64: u32 = 0x19;
#[cfg(any(target_os = "macos", test))]
const LC_SYMTAB: u32 = 0x2;
#[cfg(any(target_os = "macos", test))]
const MACHO_HEADER_LEN: usize = 32;
#[cfg(any(target_os = "macos", test))]
const MACHO_MAX_NCMDS: u32 = 512;
#[cfg(any(target_os = "macos", test))]
const MACHO_MAX_SIZEOFCMDS: u32 = 1 << 20;
#[cfg(any(target_os = "macos", test))]
const MACHO_MAX_NSYMS: u32 = 2_000_000;
#[cfg(any(target_os = "macos", test))]
const MACHO_MAX_SYMBOL_LEN: usize = 512;
#[cfg(target_os = "macos")]
const MACHO_MAX_IMAGE_NAME_LEN: usize = 4096;
#[cfg(target_os = "macos")]
const MACHO_MAX_IMAGES: u32 = 4096;

#[cfg(any(target_os = "macos", test))]
fn macho_le_u32(bytes: &[u8], off: usize) -> Option<u32> {
    bytes
        .get(off..off.checked_add(4)?)?
        .try_into()
        .ok()
        .map(u32::from_le_bytes)
}

#[cfg(any(target_os = "macos", test))]
fn macho_le_u64(bytes: &[u8], off: usize) -> Option<u64> {
    bytes
        .get(off..off.checked_add(8)?)?
        .try_into()
        .ok()
        .map(u64::from_le_bytes)
}

/// Validated 64-bit Mach-O header prefix: magic plus bounded load-command
/// geometry. Anything else is `None` (fail closed, never guessed).
#[cfg(any(target_os = "macos", test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct MachoHeaderView {
    ncmds: u32,
    sizeofcmds: u32,
}

#[cfg(any(target_os = "macos", test))]
fn macho_header_view(prefix: &[u8]) -> Option<MachoHeaderView> {
    if prefix.len() < MACHO_HEADER_LEN {
        return None;
    }
    if macho_le_u32(prefix, 0)? != MH_MAGIC_64 {
        return None;
    }
    let ncmds = macho_le_u32(prefix, 16)?;
    let sizeofcmds = macho_le_u32(prefix, 20)?;
    if ncmds > MACHO_MAX_NCMDS || sizeofcmds > MACHO_MAX_SIZEOFCMDS {
        return None;
    }
    Some(MachoHeaderView { ncmds, sizeofcmds })
}

/// Validated `__LINKEDIT` base plus `LC_SYMTAB` geometry out of exactly the
/// load-command bytes (`sizeofcmds` long). A missing command, a short
/// `cmdsize`, an overrun, an over-cap symbol count, or tables escaping the
/// mapped `__LINKEDIT` range is `None`. The string table has no absolute size
/// cap (a loaded framework string table can be hundreds of megabytes); it is
/// contained in the mapped segment instead, and the scan below never
/// materializes it. Containment is checked against `vmsize` (the mapped
/// range), not `filesize`: shared-cache string tables can extend slightly
/// past the file size into the zero-filled page tail, which is still mapped
/// and readable.
#[cfg(any(target_os = "macos", test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct MachoSymtabParams {
    linkedit_vmaddr: u64,
    linkedit_fileoff: u64,
    linkedit_vmsize: u64,
    symoff: u32,
    nsyms: u32,
    stroff: u32,
    strsize: u32,
}

#[cfg(any(target_os = "macos", test))]
fn macho_symtab_params(loads: &[u8], ncmds: u32) -> Option<MachoSymtabParams> {
    if ncmds > MACHO_MAX_NCMDS {
        return None;
    }
    let mut off = 0usize;
    let mut linkedit: Option<(u64, u64, u64)> = None;
    let mut symtab: Option<(u32, u32, u32, u32)> = None;
    for _ in 0..ncmds {
        let cmd = macho_le_u32(loads, off)?;
        let cmdsize = macho_le_u32(loads, off.checked_add(4)?)?;
        if cmdsize < 8 {
            return None;
        }
        let end = off.checked_add(cmdsize as usize)?;
        if end > loads.len() {
            return None;
        }
        if cmd == LC_SEGMENT_64 {
            if cmdsize < 72 {
                return None;
            }
            if loads.get(off.checked_add(8)?..off.checked_add(24)?)? == b"__LINKEDIT\0\0\0\0\0\0" {
                let vmaddr = macho_le_u64(loads, off.checked_add(24)?)?;
                let vmsize = macho_le_u64(loads, off.checked_add(32)?)?;
                let fileoff = macho_le_u64(loads, off.checked_add(40)?)?;
                linkedit = Some((vmaddr, vmsize, fileoff));
            }
        } else if cmd == LC_SYMTAB {
            if cmdsize < 24 {
                return None;
            }
            let symoff = macho_le_u32(loads, off.checked_add(8)?)?;
            let nsyms = macho_le_u32(loads, off.checked_add(12)?)?;
            let stroff = macho_le_u32(loads, off.checked_add(16)?)?;
            let strsize = macho_le_u32(loads, off.checked_add(20)?)?;
            if nsyms > MACHO_MAX_NSYMS {
                return None;
            }
            symtab = Some((symoff, nsyms, stroff, strsize));
        }
        off = end;
    }
    let (linkedit_vmaddr, linkedit_vmsize, linkedit_fileoff) = linkedit?;
    let (symoff, nsyms, stroff, strsize) = symtab?;
    if linkedit_vmsize == 0 {
        return None;
    }
    // Both tables must sit inside the mapped `__LINKEDIT` range (file offsets
    // rebased by `vmaddr - fileoff`, as in yabai's `macho_find_symbol`):
    // anything escaping it is corrupt, never read.
    let base = linkedit_vmaddr.checked_sub(linkedit_fileoff)?;
    let seg_end = linkedit_vmaddr.checked_add(linkedit_vmsize)?;
    let sym_start = base.checked_add(u64::from(symoff))?;
    if sym_start < linkedit_vmaddr {
        return None;
    }
    let sym_len = (nsyms as u64).checked_mul(16)?;
    if sym_start.checked_add(sym_len)? > seg_end {
        return None;
    }
    let str_start = base.checked_add(u64::from(stroff))?;
    if str_start < linkedit_vmaddr {
        return None;
    }
    if str_start.checked_add(u64::from(strsize))? > seg_end {
        return None;
    }
    Some(MachoSymtabParams {
        linkedit_vmaddr,
        linkedit_fileoff,
        linkedit_vmsize,
        symoff,
        nsyms,
        stroff,
        strsize,
    })
}

/// Exact-name scan over one `nlist_64` table (`sym_bytes` must hold exactly
/// `nsyms` 16-byte entries) with the string table viewed as a raw
/// `[str_base, str_base + strsize)` window: every string read is
/// range-checked against `strsize` before the copy, so an out-of-range `strx`
/// fails the whole scan closed (corrupt tables) while a short or
/// non-terminated tail simply cannot equal the target and is skipped. Returns
/// `n_value + slide` on the one exact NUL-terminated match. A zero result
/// address is refused, never returned.
///
/// The window form avoids materializing huge tables: a loaded framework
/// string table can be hundreds of megabytes (shared-cache `__LINKEDIT`), so
/// only the few target-length bytes per entry are ever copied out.
///
/// SAFETY: the caller must guarantee the full `[str_base, str_base + strsize)`
/// window stays mapped for the call (live: inside the loaded `__LINKEDIT`
/// mapping; tests: a live fixture array) and that `strsize` is the
/// containment-checked table length. Every read is confined to the window.
#[cfg(any(target_os = "macos", test))]
unsafe fn macho_scan_symtab(
    sym_bytes: &[u8],
    str_base: *const u8,
    strsize: u64,
    slide: u64,
    target: &[u8],
) -> Option<u64> {
    if target.is_empty() || target.len() > MACHO_MAX_SYMBOL_LEN || target.contains(&0) {
        return None;
    }
    if !sym_bytes.len().is_multiple_of(16) {
        return None;
    }
    if (sym_bytes.len() / 16) as u64 > u64::from(MACHO_MAX_NSYMS) {
        return None;
    }
    let need = target.len().checked_add(1)? as u64;
    let mut window = [0u8; MACHO_MAX_SYMBOL_LEN + 1];
    let mut off = 0usize;
    while off < sym_bytes.len() {
        let strx = macho_le_u32(sym_bytes, off)? as u64;
        let n_value = macho_le_u64(sym_bytes, off.checked_add(8)?)?;
        if strx >= strsize {
            return None;
        }
        let end = strx.checked_add(need)?;
        if end > strsize {
            // Short tail: cannot hold the target plus its NUL, so it can
            // never match - skip without guessing.
            off = off.checked_add(16)?;
            continue;
        }
        // SAFETY: `end <= strsize` checked above confines the copy to the
        // caller-guaranteed window; `need <= MACHO_MAX_SYMBOL_LEN + 1` fits
        // the stack buffer by construction.
        unsafe {
            std::ptr::copy_nonoverlapping(
                str_base.add(strx as usize),
                window.as_mut_ptr(),
                need as usize,
            );
        }
        if window[..target.len()] == *target && window[target.len()] == 0 {
            let addr = n_value.checked_add(slide)?;
            if addr != 0 {
                return Some(addr);
            }
        }
        off = off.checked_add(16)?;
    }
    None
}

#[cfg(target_os = "macos")]
mod macos {
    use super::*;
    use std::ffi::CString;
    use std::os::unix::io::{AsRawFd, FromRawFd, OwnedFd};
    use std::ptr::NonNull;
    use std::sync::{Arc, OnceLock};
    use std::time::{Duration, Instant};

    use crate::input_match::{TapKeyKind, TapTuning, decide_tap_event};

    use objc2_application_services::{AXError, AXObserver, AXUIElement, AXValue, AXValueType};
    use objc2_core_foundation::{
        CFArray, CFDictionary, CFFileDescriptor, CFNumber, CFOptionFlags, CFRetained, CFRunLoop,
        CFString, CFType, CGPoint, CGSize, kCFFileDescriptorReadCallBack, kCFRunLoopDefaultMode,
    };

    /// AX status codes bound to the maintained
    /// `objc2-application-services::AXError` constants (SDK `AXError.h`
    /// values; pinned by `tests::ax_error_codes_bind_sdk_constants`), never
    /// hand-numbered. Match sites use these; the cross-platform
    /// [`super::ax_error_name`] table keeps literals (the `objc2` dependency
    /// is macOS-only) with each arm pinned by the same test.
    pub const AX_FAILURE: i32 = AXError::Failure.0;
    pub const AX_ILLEGAL_ARGUMENT: i32 = AXError::IllegalArgument.0;
    pub const AX_ATTRIBUTE_UNSUPPORTED: i32 = AXError::AttributeUnsupported.0;
    pub const AX_NO_VALUE: i32 = AXError::NoValue.0;

    // -- Sole residual hand declaration (genuinely uncovered private SPI) --
    //
    // `_AXUIElementGetWindow` has no maintained Rust wrapper; it stays
    // hand-declared here with its safe wrapper (`ax_window_id`). Everything
    // else dynamic in this module (SkyLight, SLPS, and read-only
    // symbolic-hotkey entry points below) is resolved via maintained `libc::dlopen`/`libc::dlsym`
    // with null-checked signatures because no maintained Rust wrapper covers
    // those tables; missing symbols fail closed, never guessed. Process
    // signaling/identity (`kill`, `proc_pidpath`) likewise uses `libc`.

    mod private_raw {
        unsafe extern "C" {
            pub fn _AXUIElementGetWindow(element: *const std::ffi::c_void, wid: *mut u32) -> i32;
        }
    }

    // -- Raw foreign-pointer aliases (shared by the dynamic tables below) --
    //
    // Every dlsym'd signature below must match the host SDK widths exactly
    // (unsigned long/size_t/UniCharCount are 64-bit here, never u32).

    type RawRef = *mut std::ffi::c_void;
    type RawConstRef = *const std::ffi::c_void;

    // Carbon framework image for the remaining read-only dynamic table
    // (public `CopySymbolicHotKeys` below). The `RegisterEventHotKey`
    // dispatcher-target hotkey route was removed; the SLPS tables resolve
    // their own Carbon image paths inline.
    const CARBON_PATH: &[u8] = b"/System/Library/Frameworks/Carbon.framework/Carbon\0";

    // -- Read-only symbolic-hotkey effective table (public Carbon) --
    //
    // Exact signature from the CLT SDK
    // (`Carbon.framework/.../HIToolbox/Headers/CarbonEvents.h`):
    //   `extern OSStatus CopySymbolicHotKeys(CFArrayRef *outHotKeyArray)`.
    // Per-entry keys are compile-time `CFSTR` literals
    // (`"kHISymbolicHotKeyCode"`, `"kHISymbolicHotKeyModifiers"`,
    // `"kHISymbolicHotKeyEnabled"`), built here with the maintained
    // `CFString::from_str` (same content, no private symbol). The SDK
    // documents "no way to determine which hotkey ... corresponds to a
    // specific dictionary": entries carry chord + enabled only, never a
    // symbolic ID, and array index is never an ID. Raw Carbon modifiers
    // are returned unstripped; callers strip the automatic Fn bit
    // (`1 << 17`, per Hammerspoon `extensions/hotkey/libhotkey.m`)
    // at match time.

    type CopySymbolicHotKeysFn = unsafe extern "C" fn(*mut RawRef) -> i32;

    static SYMBOLIC_TABLE: OnceLock<Option<CopySymbolicHotKeysFn>> = OnceLock::new();

    fn symbolic_table() -> Option<CopySymbolicHotKeysFn> {
        *SYMBOLIC_TABLE.get_or_init(|| {
            // SAFETY: symbol null-checked before transmuting to the exact
            // SDK signature above; missing fails closed.
            unsafe {
                let handle = libc::dlopen(CARBON_PATH.as_ptr().cast(), 0x1);
                if handle.is_null() {
                    return None;
                }
                let name = CString::new("CopySymbolicHotKeys").expect("static");
                let sym = libc::dlsym(handle, name.as_ptr());
                if sym.is_null() {
                    return None;
                }
                Some(std::mem::transmute::<
                    *mut std::ffi::c_void,
                    CopySymbolicHotKeysFn,
                >(sym))
            }
        })
    }

    /// Read-only effective symbolic-hotkey table. Each entry is the
    /// effective chord (virtual keycode, raw Carbon modifiers) plus its
    /// enabled flag — never a symbolic ID. A missing symbol, OS error, or
    /// malformed container is `Err`, never fabricated chords. At most 512
    /// entries are materialized.
    pub fn copy_symbolic_hotkeys() -> Result<Vec<super::SymbolicHotKeyEntry>, String> {
        use objc2_core_foundation::CFDictionary as CFDictUntyped;
        use objc2_core_foundation::CFDictionary;
        use objc2_core_foundation::{CFArray, CFBoolean, CFNumber, CFString, CFType};
        const MAX_ENTRIES: usize = 512;
        let table = symbolic_table().ok_or_else(|| "CopySymbolicHotKeys unavailable".to_owned())?;
        // SAFETY: resolved non-null symbol with the exact SDK signature;
        // the out-pointer is a live stack local; a nonzero status returns
        // `Err` with no use of the out value. Copy rule: success yields a
        // +1 retained array, wrapped below.
        let mut raw: RawRef = std::ptr::null_mut();
        let status = unsafe { table(std::ptr::addr_of_mut!(raw)) };
        if status != 0 {
            return Err(format!("CopySymbolicHotKeys status {status}"));
        }
        if raw.is_null() {
            return Err("CopySymbolicHotKeys returned null".to_owned());
        }
        let top: CFRetained<CFType> =
            unsafe { CFRetained::from_raw(NonNull::new(raw as *mut CFType).expect("non-null")) };
        let untyped: CFRetained<CFArray> = top
            .downcast()
            .map_err(|_| "CopySymbolicHotKeys returned a non-array container".to_owned())?;
        // SAFETY: top-level kind verified by the downcast above; viewed as
        // `CFArray<CFType>` (layouts identical; all elements CF objects).
        let array: CFRetained<CFArray<CFType>> = unsafe { CFRetained::cast_unchecked(untyped) };
        let code_key = CFString::from_str("kHISymbolicHotKeyCode");
        let mods_key = CFString::from_str("kHISymbolicHotKeyModifiers");
        let enabled_key = CFString::from_str("kHISymbolicHotKeyEnabled");
        let mut out = Vec::new();
        for i in 0..array.len().min(MAX_ENTRIES) {
            let Some(item) = array.get(i) else { continue };
            if item.downcast_ref::<CFDictUntyped>().is_none() {
                continue;
            }
            // SAFETY: kind verified above; entries map `CFString` keys to
            // `CFType` values (same cast as the SLS display parser).
            let dict: CFRetained<CFDictionary<CFString, CFType>> =
                unsafe { CFRetained::cast_unchecked(item.clone()) };
            let (Some(code_val), Some(mods_val), Some(enabled_val)) = (
                dict.get(&code_key),
                dict.get(&mods_key),
                dict.get(&enabled_key),
            ) else {
                continue;
            };
            let (Ok(code_num), Ok(mods_num), Ok(enabled_bool)) = (
                code_val.downcast::<CFNumber>(),
                mods_val.downcast::<CFNumber>(),
                enabled_val.downcast::<CFBoolean>(),
            ) else {
                continue;
            };
            let (Some(code), Some(mods)) = (code_num.as_i64(), mods_num.as_i64()) else {
                continue;
            };
            if code < 0 || mods < 0 {
                continue;
            }
            out.push(super::SymbolicHotKeyEntry {
                keycode: code as u32,
                carbon_modifiers: mods as u32,
                enabled: enabled_bool.as_bool(),
            });
        }
        Ok(out)
    }

    // -- Session symbolic-hotkey enable (private SkyLight SPI; missing => Err) --
    //
    // Usage evidence (local checkout
    // `Silica/Silica/Sources/SISystemWideElement.m`
    // `eventForSwitchingToSpace:`): the Desktop-N holder ID is
    // `(unsigned short)(118 + space - 1)`; the chord resolves through
    // `CGSGetSymbolicHotKeyValue(hotKey, nil, &keyCode, &flags)` with
    // AppKit `CGKeyCode`/`CGSModifierFlags` locals; the holder enables
    // through `CGSSetSymbolicHotKeyEnabled(hotKey, true)`; the enabled leg
    // reads through `CGSIsSymbolicHotKeyEnabled(hotKey)`. The CGSInternal
    // header submodule carrying the exact declarations is absent from the
    // checkout (empty dir plus dangling symlinks), so widths below are
    // pinned to locally verified SDK types plus the usage site, with
    // fail-closed tripwires:
    // - `CGKeyCode` is `uint16_t` (local CLT
    //   `CoreGraphics/CGRemoteOperation.h`); `CGError` is `int32_t`
    //   (`CGError.h`); `CGEventFlags` is `uint64_t` (`CGEventTypes.h`).
    // - The ID param is `u32`: the usage passes an `unsigned short`
    //   value, and IDs are range-checked to 118-133 before any call
    //   (mirroring the Desktop-N range; revalidated at the call
    //   boundary), so the value is identical under any integer width of
    //   16 bits or more on AArch64.
    // - The reserved second get param receives null (the usage passes
    //   `nil`); it is never populated.
    // - Flags arrive in a zeroed `u64` buffer: a narrower writer stays
    //   safe, and nonzero high 32 bits refuse (width tripwire, never
    //   truncated or guessed).
    // - The enabled predicate is truthiness-only over a `u8` return
    //   (never Rust `bool` across the boundary: a wider C return width
    //   would make a 1-byte `bool` read unsound — invalid-bool UB — while
    //   any nonzero `u8` low byte reads `!= 0` soundly; a nonzero value
    //   with a zero low byte would misread, which the physical check
    //   proves rather than assumes).
    // - The set param is `u32` carrying 0/1 (never Rust `bool` across
    //   the boundary: identical low byte/register whether the callee
    //   declares C `bool`, ObjC `BOOL`, or `int`; any wider callee width
    //   reads the same value on AArch64 little-endian).
    // No plist is touched on any path here: enable is session-effective,
    // and logout/reboot persistence is unverified (callers report that
    // honestly, never claimed).

    /// Resolved session hotkey SPI handle. `Copy`: resolution is a
    /// read-only symbol lookup; calls through it are explicit per op.
    #[derive(Debug, Clone, Copy)]
    pub struct HotkeySpi {
        get_value: unsafe extern "C" fn(u32, RawConstRef, *mut u16, *mut u64) -> i32,
        is_enabled: unsafe extern "C" fn(u32) -> u8,
        set_enabled: unsafe extern "C" fn(u32, u32) -> i32,
    }

    static HOTKEY_SPI: OnceLock<Option<HotkeySpi>> = OnceLock::new();

    /// Read-only SPI resolution: all three symbols or nothing. Never
    /// executes hotkey code; a missing symbol fails the table closed.
    pub fn resolve_hotkey_spi() -> Option<HotkeySpi> {
        *HOTKEY_SPI.get_or_init(|| {
            // SAFETY: every symbol null-checked before transmuting (same
            // shape as the SLS/Carbon tables above); the widths follow the
            // pinned note above; a missing symbol fails closed.
            unsafe {
                let handle = libc::dlopen(SKYLIGHT.as_ptr().cast(), 0x1);
                if handle.is_null() {
                    return None;
                }
                let sym = |name: &str| {
                    let cname = CString::new(name).expect("static");
                    libc::dlsym(handle, cname.as_ptr())
                };
                let get_value = sym("CGSGetSymbolicHotKeyValue");
                let is_enabled = sym("CGSIsSymbolicHotKeyEnabled");
                let set_enabled = sym("CGSSetSymbolicHotKeyEnabled");
                if get_value.is_null() || is_enabled.is_null() || set_enabled.is_null() {
                    return None;
                }
                Some(HotkeySpi {
                    get_value: std::mem::transmute::<
                        *mut std::ffi::c_void,
                        unsafe extern "C" fn(u32, RawConstRef, *mut u16, *mut u64) -> i32,
                    >(get_value),
                    is_enabled: std::mem::transmute::<
                        *mut std::ffi::c_void,
                        unsafe extern "C" fn(u32) -> u8,
                    >(is_enabled),
                    set_enabled: std::mem::transmute::<
                        *mut std::ffi::c_void,
                        unsafe extern "C" fn(u32, u32) -> i32,
                    >(set_enabled),
                })
            }
        })
    }

    /// Whether the full session hotkey SPI resolved. Read-only lookup, no
    /// hotkey call.
    pub fn hotkey_spi_available() -> bool {
        resolve_hotkey_spi().is_some()
    }

    /// One holder's SPI-observable session state: chord keycode, raw
    /// modifier flags (event-flags domain, as posted), and enabled. The ID
    /// range is validated before any call; every OS refusal or
    /// out-of-range value is `Err`, never guessed. At most one holder is
    /// read per call.
    pub fn hotkey_read(spi: HotkeySpi, symbolic_id: u32) -> Result<(u32, u64, bool), String> {
        if !(118..=133).contains(&symbolic_id) {
            return Err(format!(
                "symbolic id {symbolic_id} outside Desktop-N 118-133; refusing"
            ));
        }
        let mut keycode: u16 = 0;
        let mut flags: u64 = 0;
        // SAFETY: resolved non-null symbols; ID range-checked above; both
        // out-pointers are live zeroed stack locals; a nonzero status
        // returns `Err` with no use of the out values.
        let status = unsafe {
            (spi.get_value)(
                symbolic_id,
                std::ptr::null(),
                std::ptr::addr_of_mut!(keycode),
                std::ptr::addr_of_mut!(flags),
            )
        };
        if status != 0 {
            return Err(format!(
                "CGSGetSymbolicHotKeyValue status {status} for id {symbolic_id}"
            ));
        }
        if flags & 0xFFFF_FFFF_0000_0000 != 0 {
            return Err(format!(
                "hotkey id {symbolic_id} flags out of 32-bit range; refusing rather than truncating"
            ));
        }
        let keycode_u32 = u32::from(keycode);
        if keycode_u32 > 255 {
            return Err(format!(
                "hotkey id {symbolic_id} keycode {keycode_u32} out of range 0..=255; refusing"
            ));
        }
        // SAFETY: resolved non-null predicate; the `u8` return is always
        // a valid value (no invalid-bool UB); truthiness-only use (a
        // nonzero value with a zero low byte would misread — proven by
        // the physical check, never assumed).
        let raw = unsafe { (spi.is_enabled)(symbolic_id) };
        Ok((keycode_u32, flags, raw != 0))
    }

    /// Session enable flip for one holder. Range-validated; a nonzero
    /// status is `Err`. No plist touch; logout/reboot persistence is
    /// unverified (callers report it honestly, never claimed).
    pub fn hotkey_set_enabled(
        spi: HotkeySpi,
        symbolic_id: u32,
        enabled: bool,
    ) -> Result<(), String> {
        if !(118..=133).contains(&symbolic_id) {
            return Err(format!(
                "symbolic id {symbolic_id} outside Desktop-N 118-133; refusing"
            ));
        }
        // SAFETY: resolved non-null symbol; ID range-checked above; the
        // `u32` 0/1 param carries the identical value under any C
        // boolean/int callee width (see the pinned note above).
        let status = unsafe { (spi.set_enabled)(symbolic_id, u32::from(enabled)) };
        if status != 0 {
            return Err(format!(
                "CGSSetSymbolicHotKeyEnabled status {status} for id {symbolic_id}"
            ));
        }
        Ok(())
    }

    /// macOS major release via the maintained `objc2-foundation`
    /// `NSProcessInfo` binding. `None` when unreadable (fail closed at the
    /// version-coupled gate, never guessed).
    pub fn macos_major() -> Option<u32> {
        use objc2_foundation::NSProcessInfo;
        let version = NSProcessInfo::processInfo().operatingSystemVersion();
        u32::try_from(version.majorVersion).ok()
    }

    /// `mach_absolute_time` ticks as a safe wrapper. The probe-only macOS 27+
    /// gesture payload stamps this into CGEvent field 169 and the IOHID queue
    /// header exactly as WhichSpace v1.5.0 `augmentedDockSwipe` /
    /// `iohidPayload` and rift v0.8.6 `cg_event_timestamp_or_now` do.
    #[allow(deprecated)]
    pub fn mach_absolute_time_ticks() -> u64 {
        // SAFETY: maintained `libc` binding with no arguments and no memory
        // access; the deprecated re-export is intentional (the crate avoids a
        // new dependency for one call, same as `host_timebase`).
        unsafe { libc::mach_absolute_time() }
    }

    /// One integer-like preference value from `application_id` in the
    /// current user's domain and `host_name` (WhichSpace v1.5.0
    /// `preferenceInt` via `CFPreferencesCopyValue`). `None` when absent or
    /// not an integer/boolean; callers apply the tagged defaults.
    fn preference_integer(
        key: &str,
        application_id: &objc2_core_foundation::CFString,
        host_name: &objc2_core_foundation::CFString,
    ) -> Option<i64> {
        use objc2_core_foundation::{
            CFBoolean, CFNumber, CFNumberType, CFPreferencesCopyValue, CFString,
            kCFPreferencesCurrentUser,
        };
        // SAFETY: CoreFoundation lifetime-static constant, read-only here;
        // the binding is a `&'static CFString`, never mutated.
        let current_user = unsafe { kCFPreferencesCurrentUser };
        let key = CFString::from_str(key);
        let value = CFPreferencesCopyValue(&key, application_id, current_user, host_name)?;
        if let Some(number) = value.downcast_ref::<CFNumber>() {
            let mut out: i64 = 0;
            // SAFETY: `out` is a valid `i64` and `SInt64Type` writes exactly
            // eight bytes; a false return leaves the initialised zero.
            let ok = unsafe {
                number.value(
                    CFNumberType::SInt64Type,
                    std::ptr::from_mut(&mut out).cast(),
                )
            };
            return ok.then_some(out);
        }
        value
            .downcast_ref::<CFBoolean>()
            .map(|boolean| if boolean.value() { 1 } else { 0 })
    }

    /// The `com.apple.swipescrolldirection` integer preference from the
    /// any-application domain, any host (WhichSpace v1.5.0
    /// `preferenceInt`). `None` means absent/unreadable; the caller applies
    /// the tagged default (on). A `defaults write` can disagree with Dock's
    /// live state until login; this read makes no stronger claim.
    pub fn natural_scrolling_preference() -> Option<i64> {
        use objc2_core_foundation::{kCFPreferencesAnyApplication, kCFPreferencesAnyHost};
        // SAFETY: CoreFoundation lifetime-static constants, read-only here;
        // both bindings are `&'static CFString`, never mutated.
        let (any_application, any_host) =
            unsafe { (kCFPreferencesAnyApplication, kCFPreferencesAnyHost) };
        preference_integer("com.apple.swipescrolldirection", any_application, any_host)
    }

    /// The six read-only horizontal Space-swipe preference values WhichSpace
    /// v1.5.0 `spaceSwipeGestureSettingEnabled` inspects: AppleMultitouch
    /// trackpad three/four, Bluetooth trackpad three/four (any host), then
    /// the global three/four keys (current host). No write, no private
    /// `MTTGestureBackEnd` call: the candidate refuses when none are enabled.
    pub fn space_swipe_gesture_preferences() -> [Option<i64>; 6] {
        use objc2_core_foundation::{
            CFString, kCFPreferencesAnyApplication, kCFPreferencesAnyHost,
            kCFPreferencesCurrentHost,
        };
        // SAFETY: CoreFoundation lifetime-static constants, read-only here;
        // the bindings are `&'static CFString`, never mutated.
        let (any_application, any_host, current_host) = unsafe {
            (
                kCFPreferencesAnyApplication,
                kCFPreferencesAnyHost,
                kCFPreferencesCurrentHost,
            )
        };
        let apple = CFString::from_str("com.apple.AppleMultitouchTrackpad");
        let bluetooth = CFString::from_str("com.apple.driver.AppleBluetoothMultitouch.trackpad");
        [
            preference_integer("TrackpadThreeFingerHorizSwipeGesture", &apple, any_host),
            preference_integer("TrackpadFourFingerHorizSwipeGesture", &apple, any_host),
            preference_integer("TrackpadThreeFingerHorizSwipeGesture", &bluetooth, any_host),
            preference_integer("TrackpadFourFingerHorizSwipeGesture", &bluetooth, any_host),
            preference_integer(
                "com.apple.trackpad.threeFingerHorizSwipeGesture",
                any_application,
                current_host,
            ),
            preference_integer(
                "com.apple.trackpad.fourFingerHorizSwipeGesture",
                any_application,
                current_host,
            ),
        ]
    }

    /// Whether any mouse button is currently pressed. WhichSpace v1.5.0 uses
    /// `NSEvent.pressedMouseButtons != 0`; a held button means WindowServer
    /// drag tracking swallows synthetic swipes without a failure signal.
    pub fn mouse_buttons_pressed() -> bool {
        objc2_app_kit::NSEvent::pressedMouseButtons() != 0
    }

    /// Host monotonic timebase `(numer, denom)` for [`host_now_ns`]:
    /// maintained `libc::mach_timebase_info` binding, fail-closed (`None`)
    /// on a nonzero return or a zero denominator. The `libc` re-export is
    /// deprecated in favor of the `mach2` crate; this module deliberately
    /// avoids a new dependency for two calls, so the deprecation is allowed
    /// on this function only. Callers that stamp many samples in a loop
    /// read this once and convert each tick read with
    /// [`super::host_ticks_to_ns`].
    #[allow(deprecated)]
    pub fn host_timebase() -> Option<(u32, u32)> {
        let mut info = std::mem::MaybeUninit::<libc::mach_timebase_info>::uninit();
        // SAFETY: maintained `libc` binding; `info` is a valid out-pointer;
        // assumed-init only on a zero return.
        let status = unsafe { libc::mach_timebase_info(info.as_mut_ptr()) };
        if status != 0 {
            return None;
        }
        // SAFETY: zero return means the out-pointer was written.
        let info = unsafe { info.assume_init() };
        if info.denom == 0 {
            return None;
        }
        Some((info.numer, info.denom))
    }

    /// Host monotonic now in nanoseconds on the shared cross-process origin:
    /// `mach_absolute_time` ticks converted with the live timebase. `None`
    /// when the timebase is unreadable (fail closed: callers emit `null`,
    /// never a wall-clock fallback or a cross-process `Instant`). This is
    /// the one clock joining dispatch-edge stamps (action process) with
    /// sampler stamps (concurrent observation process). Same deprecation
    /// note as [`host_timebase`].
    #[allow(deprecated)]
    pub fn host_now_ns() -> Option<u64> {
        // SAFETY: maintained `libc` binding; no-arg tick read.
        let ticks = unsafe { libc::mach_absolute_time() };
        let (numer, denom) = host_timebase()?;
        super::host_ticks_to_ns(ticks, numer, denom)
    }

    // -- Typed AX surface (maintained `objc2` bindings) --

    /// Owned AX element handle. Constructible only through this module's
    /// checked constructors; `Drop` is handled by `CFRetained`. Create and use
    /// the handle on its application's AX thread; do not send foreign handles
    /// across threads. `!Send + !Sync` via `PhantomData<Rc>` (no `unsafe
    /// impl`): the compiler rejects moving a handle to another thread.
    pub struct AxElement {
        inner: CFRetained<AXUIElement>,
        _not_send: std::marker::PhantomData<std::rc::Rc<()>>,
    }

    impl AxElement {
        /// AX element for an application PID. Creation itself never fails
        /// visibly (the API does not validate); failures surface on use.
        /// Note: the maintained binding asserts non-null return; a null
        /// return would panic rather than yield `None`. PIDs are pre-validated
        /// (`pid > 0`) and the OS contract is non-null here.
        pub fn application(pid: i32) -> Option<Self> {
            if pid <= 0 {
                return None;
            }
            // SAFETY: maintained `objc2-application-services` binding; pid
            // validated above; retained object owned by `CFRetained`.
            let inner = unsafe { AXUIElement::new_application(pid) };
            Some(Self {
                inner,
                _not_send: std::marker::PhantomData,
            })
        }

        pub fn system_wide() -> Option<Self> {
            // SAFETY: no-arg creator in the maintained binding; retained
            // object owned by `CFRetained`.
            let inner = unsafe { AXUIElement::new_system_wide() };
            Some(Self {
                inner,
                _not_send: std::marker::PhantomData,
            })
        }

        fn copy_attribute(&self, name: &str) -> Result<CFRetained<CFType>, i32> {
            let attr = CFString::from_str(name);
            let mut value: *const CFType = std::ptr::null();
            // SAFETY: live element + live name from the maintained crate;
            // `value` is a valid out-pointer; nonzero status returns Err with
            // no use of `value`. Copy rule: success yields +1 retained.
            let status = unsafe {
                self.inner.copy_attribute_value(
                    &attr,
                    NonNull::new(std::ptr::addr_of_mut!(value)).expect("out-pointer non-null"),
                )
            };
            if status.0 == 0 {
                NonNull::new(value as *mut CFType)
                    .map(|ptr| unsafe { CFRetained::from_raw(ptr) })
                    .ok_or(AX_NOT_IMPLEMENTED)
            } else {
                Err(status.0)
            }
        }

        /// Window elements of this application element (each retained by the
        /// maintained `CFArray::get`; caller owns each via `AxElement`).
        pub fn windows(&self) -> Result<Vec<AxElement>, i32> {
            let value = self.copy_attribute("AXWindows")?;
            let untyped: CFRetained<CFArray> = value.downcast().map_err(|_| AX_NOT_IMPLEMENTED)?;
            // SAFETY: `AXWindows` is documented to be an array of
            // `AXUIElement`; `CFArray` layout is identical across element
            // types, and elements are accessed via the checked `get`.
            let array: CFRetained<CFArray<AXUIElement>> =
                unsafe { CFRetained::cast_unchecked(untyped) };
            let count = array.len().min(crate::config::MAX_WINDOWS);
            let mut out = Vec::with_capacity(count);
            for i in 0..count {
                let elem = array.get(i).ok_or(AX_NOT_IMPLEMENTED)?;
                out.push(AxElement {
                    inner: elem,
                    _not_send: std::marker::PhantomData,
                });
            }
            Ok(out)
        }

        /// Parent element via `AXParent` (checked downcast; a missing or
        /// non-element parent is `Err`, never guessed). Used to walk the
        /// element-at-position up its bounded chain to an owning window.
        pub fn parent(&self) -> Result<AxElement, i32> {
            let value = self.copy_attribute("AXParent")?;
            let inner: CFRetained<AXUIElement> =
                value.downcast().map_err(|_| AX_NOT_IMPLEMENTED)?;
            Ok(AxElement {
                inner,
                _not_send: std::marker::PhantomData,
            })
        }

        /// AX process identifier for this element. Reserved PIDs refuse;
        /// unreadable PIDs are `Err`, never guessed.
        pub fn element_pid(&self) -> Result<i32, i32> {
            let mut pid: libc::pid_t = 0;
            // SAFETY: live element from a checked constructor; valid
            // out-pointer; status gates the read.
            let err = unsafe {
                self.inner
                    .pid(NonNull::new(std::ptr::addr_of_mut!(pid)).expect("non-null"))
            };
            if err.0 != 0 {
                return Err(err.0);
            }
            if pid <= 1 {
                return Err(AX_ILLEGAL_ARGUMENT);
            }
            Ok(pid as i32)
        }
    }

    /// Whether this process is trusted for accessibility (consent state).
    pub fn ax_is_process_trusted() -> Option<bool> {
        // SAFETY: no-arg getter in the maintained binding, no pointers.
        Some(unsafe { objc2_application_services::AXIsProcessTrusted() })
    }

    /// Best-effort per-element messaging timeout (seconds). Returns the raw
    /// AX status; callers record rather than assume it.
    pub fn ax_set_messaging_timeout(element: &AxElement, seconds: f32) -> i32 {
        // SAFETY: live element from a checked constructor, plain float, in
        // the maintained binding.
        unsafe { element.inner.set_messaging_timeout(seconds) }.0
    }

    /// Identity join: CG window ID for an AX window element (private SPI kept
    /// in `private_raw`; missing/failing join is `None`, never guessed).
    pub fn ax_window_id(element: &AxElement) -> Option<u32> {
        ax_window_id_detailed(element).ok()
    }

    /// Identity join with cause: CG window ID for an AX window element.
    /// `Err` names the `_AXUIElementGetWindow` status instead of `None`, so
    /// callers report the real join failure rather than guessing wedged-OS.
    pub fn ax_window_id_detailed(element: &AxElement) -> Result<u32, String> {
        let mut wid: u32 = 0;
        let ptr = CFRetained::as_ptr(&element.inner).as_ptr() as *const std::ffi::c_void;
        // SAFETY: live element from a checked constructor; valid out-pointer;
        // status gates the read.
        let err = unsafe { private_raw::_AXUIElementGetWindow(ptr, std::ptr::addr_of_mut!(wid)) };
        if err == 0 {
            Ok(wid)
        } else {
            Err(format!("_AXUIElementGetWindow status {err}"))
        }
    }

    /// Exact AX subject identity: `CFEqual` over two joined elements (safe
    /// maintained wrapper, never a hand-rolled pointer compare). Exact,
    /// never positional and never a wid comparison: two joins of the same
    /// live subject compare equal, joins of different subjects do not. A
    /// reused `(pid, wid)` pair naming a new subject therefore fails the
    /// anchor check instead of inheriting the old attestation. IDs only —
    /// never titles, content, or paths.
    pub fn ax_elements_equal(a: &AxElement, b: &AxElement) -> bool {
        let a_el: &AXUIElement = &a.inner;
        let b_el: &AXUIElement = &b.inner;
        let a_cf: &CFType = a_el.as_ref();
        let b_cf: &CFType = b_el.as_ref();
        objc2_core_foundation::CFEqual(Some(a_cf), Some(b_cf))
    }

    /// Maximum `AXParent` hops when resolving the element at a point to its
    /// owning window: real control hierarchies resolve within a few hops; the
    /// bound keeps a pathological chain from stalling the fixture.
    const HIT_PARENT_HOPS: usize = 16;

    /// Same-element hit detail at a screen point: the owning `(pid, wid)`
    /// plus the exact hit-element `AXRole`/`AXSubrole`. Role reads that
    /// fail or go missing surface as `None` (unknown, never guessed).
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct AxHitDetail {
        pub owner: (u32, u32),
        pub role: Option<String>,
        pub subrole: Option<String>,
    }

    /// Raw AX element at a screen point (top-left points) via the system-wide
    /// `AXUIElementCopyElementAtPosition` (maintained `objc2` binding, no new
    /// hand declaration). `Err` names the AX status; no element at the point
    /// (`kAXErrorNoValue`) is an honest miss, never a guess.
    pub fn ax_element_at_position(x: f64, y: f64) -> Result<AxElement, String> {
        let system = AxElement::system_wide()
            .ok_or_else(|| "system-wide AX element unavailable".to_owned())?;
        let timeout = ax_set_messaging_timeout(&system, 2.0);
        if timeout != 0 {
            return Err(format!(
                "system-wide AX messaging timeout unset: {}",
                super::ax_error_name(timeout)
            ));
        }
        let mut raw: *const AXUIElement = std::ptr::null();
        // SAFETY: live system element from a checked constructor; the
        // out-pointer is a live stack local; a nonzero status returns `Err`
        // with no use of the out value. Copy rule: success yields a +1
        // retained element, wrapped exactly once below.
        let status = unsafe {
            system.inner.copy_element_at_position(
                x as std::ffi::c_float,
                y as std::ffi::c_float,
                NonNull::new(std::ptr::addr_of_mut!(raw)).expect("out-pointer non-null"),
            )
        };
        if status.0 != 0 {
            return Err(format!(
                "AXUIElementCopyElementAtPosition: {}",
                super::ax_error_name(status.0)
            ));
        }
        let ptr = NonNull::new(raw as *mut AXUIElement)
            .ok_or_else(|| "AXUIElementCopyElementAtPosition returned null".to_owned())?;
        // SAFETY: success status plus a non-null out value is the +1 retained
        // element per the copy rule; owned exactly once here.
        let inner = unsafe { CFRetained::from_raw(ptr) };
        Ok(AxElement {
            inner,
            _not_send: std::marker::PhantomData,
        })
    }

    /// Owning `(pid, wid)` at a screen point: the raw element-at-position
    /// resolved up a bounded `AXParent` chain to the first element joining a
    /// nonzero CG window ID, with that element's AX process ID. This is
    /// actual positional proof (never CG list order, never focus): the live
    /// drag runner requires the result to equal the exact held `(pid, wid)`
    /// before mouse-down/drag. `Err` names the miss (no element, no window on
    /// the chain, unreadable/reserved pid). A foreign menu-bar, desktop, or
    /// chrome element resolves to ITS owner and refuses downstream by
    /// identity mismatch, never by list position.
    pub fn ax_hit_test_owner(x: f64, y: f64) -> Result<(u32, u32), String> {
        let mut current = ax_element_at_position(x, y)?;
        for _ in 0..HIT_PARENT_HOPS {
            if let Ok(wid) = ax_window_id_detailed(&current)
                && wid != 0
            {
                let pid = current.element_pid().map_err(super::ax_error_name)?;
                return Ok((pid as u32, wid));
            }
            match current.parent() {
                Ok(next) => current = next,
                Err(code) => {
                    return Err(format!(
                        "hit-test has no owning window: {}",
                        super::ax_error_name(code)
                    ));
                }
            }
        }
        Err("hit-test refused: parent chain exhausted without an owning window".to_owned())
    }

    /// Owning `(pid, wid)` plus the exact hit-element `AXRole`/`AXSubrole`
    /// at a screen point, all derived from the SAME element-at-position
    /// read: the role pair is read from the initial element before the
    /// bounded `AXParent` walk resolves the owner. Role/subrole reads that
    /// fail or go missing surface as `None` (unknown, never guessed); the
    /// owner legs keep their existing `Err` refusal. Callers skip
    /// non-plain roles and keep the established candidate order. No new
    /// `unsafe`: only the existing safe wrappers above.
    pub fn ax_hit_test_detail(x: f64, y: f64) -> Result<AxHitDetail, String> {
        let element = ax_element_at_position(x, y)?;
        let role = ax_string_attribute(&element, "AXRole").ok().flatten();
        let subrole = ax_string_attribute(&element, "AXSubrole").ok().flatten();
        let mut current = element;
        for _ in 0..HIT_PARENT_HOPS {
            if let Ok(wid) = ax_window_id_detailed(&current)
                && wid != 0
            {
                let pid = current.element_pid().map_err(super::ax_error_name)?;
                return Ok(AxHitDetail {
                    owner: (pid as u32, wid),
                    role,
                    subrole,
                });
            }
            match current.parent() {
                Ok(next) => current = next,
                Err(code) => {
                    return Err(format!(
                        "hit-test has no owning window: {}",
                        super::ax_error_name(code)
                    ));
                }
            }
        }
        Err("hit-test refused: parent chain exhausted without an owning window".to_owned())
    }

    /// Cursor warp without delivering an input event (maintained
    /// `objc2-core-graphics` `CGWarpMouseCursorPosition`: a safe binding, so
    /// no `unsafe` here). Pointer-restore only: the drag fixture never posts
    /// a `MouseMoved` event onto a baseline that may sit over a protected
    /// surface. `Err` carries the `CGError`; callers refuse the restore and
    /// report, never falling back to a synthesized move event.
    pub fn warp_cursor_position(x: f64, y: f64) -> Result<(), String> {
        let status =
            objc2_core_graphics::CGWarpMouseCursorPosition(objc2_core_foundation::CGPoint { x, y });
        if status.0 == 0 {
            Ok(())
        } else {
            Err(format!("CGWarpMouseCursorPosition status {}", status.0))
        }
    }

    /// Exact focus preimage: the currently focused application PID plus its
    /// focused window ID (when queryable). `None` means the preimage could
    /// not be proven (no consent or no focused window): callers must fail
    /// closed before changing focus rather than steal it blindly.
    pub fn ax_focused_preimage() -> Option<(i32, Option<u32>)> {
        ax_focused_preimage_detailed().ok()
    }

    /// Detailed focus preimage with the real AX cause on every leg: each
    /// failure names its `AXError` instead of collapsing to `None`, so
    /// callers never interpret an unreadable preimage as a wedged OS. A
    /// genuinely windowless frontmost (`kAXErrorNoValue` on
    /// `AXFocusedWindow`, e.g. a launcher with no key window) is
    /// `Ok((pid, None))` — the caller still fails closed, but with the
    /// windowless cause named instead of a guess. Both the system-wide
    /// element and the focused application get a finite messaging timeout
    /// before any read (a hung app stalls at most one slice past it); a
    /// timeout that refuses to set is itself an honest `Err`, never
    /// silently ignored.
    pub fn ax_focused_preimage_detailed() -> Result<(i32, Option<u32>), String> {
        let system = AxElement::system_wide()
            .ok_or_else(|| "system-wide AX element unavailable".to_owned())?;
        let timeout_status = ax_set_messaging_timeout(&system, 2.0);
        if timeout_status != 0 {
            return Err(format!(
                "system-wide AX messaging timeout unset: {}",
                ax_error_name(timeout_status)
            ));
        }
        let app_value = system
            .copy_attribute("AXFocusedApplication")
            .map_err(|code| format!("AXFocusedApplication unreadable: {}", ax_error_name(code)))?;
        let app_inner: CFRetained<AXUIElement> = app_value
            .downcast()
            .map_err(|_| "AXFocusedApplication is not an AXUIElement".to_owned())?;
        let app = AxElement {
            inner: app_inner,
            _not_send: std::marker::PhantomData,
        };
        let timeout_status = ax_set_messaging_timeout(&app, 2.0);
        if timeout_status != 0 {
            return Err(format!(
                "focused application AX messaging timeout unset: {}",
                ax_error_name(timeout_status)
            ));
        }
        let mut pid: libc::pid_t = 0;
        // SAFETY: live element; valid out-pointer; status gates the read.
        let err = unsafe {
            app.inner
                .pid(NonNull::new(std::ptr::addr_of_mut!(pid)).expect("non-null"))
        };
        if err.0 != 0 {
            return Err(format!(
                "focused application pid unreadable: {}",
                ax_error_name(err.0)
            ));
        }
        if pid <= 1 {
            return Err(format!(
                "focused application pid {pid} is reserved; refusing"
            ));
        }
        match app.copy_attribute("AXFocusedWindow") {
            Ok(window_value) => {
                let window_inner: CFRetained<AXUIElement> = window_value
                    .downcast()
                    .map_err(|_| "AXFocusedWindow is not an AXUIElement".to_owned())?;
                let window = AxElement {
                    inner: window_inner,
                    _not_send: std::marker::PhantomData,
                };
                match ax_window_id_detailed(&window) {
                    Ok(wid) => Ok((pid as i32, Some(wid))),
                    Err(e) => Err(format!("AXFocusedWindow join: {e}")),
                }
            }
            // `kAXErrorNoValue`: frontmost has no focused window
            // (windowless launcher/background). Named, still caller-fails-closed.
            Err(AX_NO_VALUE) => Ok((pid as i32, None)),
            Err(code) => Err(format!(
                "AXFocusedWindow unreadable: {}",
                ax_error_name(code)
            )),
        }
    }

    /// Whether the calling thread has queried a current run loop. Read-only
    /// observation for the focus-diagnose main-vs-worker comparison.
    /// `CFRunLoop::current` is created-on-demand, so this reports
    /// query-presence only — never pumped/live acceptance, never created,
    /// started, or modified beyond the query itself.
    pub fn runloop_present() -> bool {
        CFRunLoop::current().is_some()
    }

    /// Shared `AXFrontmost` read for the canonical acquisition order
    /// (frontmost-before, window legs, frontmost-after). One safe reader
    /// reused by the diagnose direct leg and the experimental fallback so
    /// the two never diverge in acquisition. No timeout set here: the
    /// caller sets the per-element messaging timeout before any join.
    fn ax_frontmost_read(app: &AxElement) -> (String, Option<bool>) {
        match ax_bool_attribute(app, "AXFrontmost") {
            Ok(v) => (
                if v {
                    "kAXErrorSuccess-true".to_owned()
                } else {
                    "kAXErrorSuccess-false".to_owned()
                },
                Some(v),
            ),
            Err(code) => (ax_error_name(code), None),
        }
    }

    /// Window join with its own per-element messaging timeout first. A
    /// refused timeout is an honest `Err` and the join never runs
    /// unbounded. Shared by the system leg, the direct app leg
    /// (focused/main), and the experimental fallback candidate.
    fn ax_window_join_with_timeout(window: &AxElement) -> Result<u32, String> {
        let st = ax_set_messaging_timeout(window, 2.0);
        if st != 0 {
            return Err(format!(
                "window messaging timeout unset: {}",
                ax_error_name(st)
            ));
        }
        ax_window_id_detailed(window)
    }

    /// Focused/main single-window join for the direct app leg: attribute
    /// read, downcast, then the per-element timeout plus join above. A
    /// refused window timeout stops that leg with its cause, never an
    /// unbounded join.
    fn ax_single_window_join(app: &AxElement, attr: &str) -> (String, Option<u32>) {
        match app.copy_attribute(attr) {
            Ok(v) => match v.downcast::<AXUIElement>() {
                Ok(inner) => {
                    let window = AxElement {
                        inner,
                        _not_send: std::marker::PhantomData,
                    };
                    match ax_window_join_with_timeout(&window) {
                        Ok(wid) => ("kAXErrorSuccess".to_owned(), Some(wid)),
                        Err(e) => (e, None),
                    }
                }
                Err(_) => ("not-an-AXUIElement".to_owned(), None),
            },
            Err(code) => (ax_error_name(code), None),
        }
    }

    /// Read-only system-wide focus leg with per-leg statuses: the same
    /// `AXFocusedApplication` route as [`ax_focused_preimage_detailed`], but
    /// every leg reports its own status instead of failing the whole read
    /// at the first error. Nonmutating except the two finite messaging
    /// timeouts (2s, as in the preimage); never writes attributes or
    /// settings, never fabricates a PID. IDs and status names only.
    pub fn ax_system_focus_leg() -> super::AxSystemFocusLeg {
        let Some(system) = AxElement::system_wide() else {
            return super::AxSystemFocusLeg {
                system_element: "unavailable".to_owned(),
                system_timeout_status: None,
                system_timeout_name: None,
                focused_app_status: "system-wide AX element unavailable".to_owned(),
                focused_pid: None,
                app_timeout_status: None,
                app_timeout_name: None,
                app_pid_status: "unreached".to_owned(),
                focused_window_status: "unreached".to_owned(),
                focused_wid: None,
            };
        };
        let timeout_status = ax_set_messaging_timeout(&system, 2.0);
        let timeout_name = ax_error_name(timeout_status);
        if timeout_status != 0 {
            return super::AxSystemFocusLeg {
                system_element: "ok".to_owned(),
                system_timeout_status: Some(timeout_status),
                system_timeout_name: Some(timeout_name),
                focused_app_status: "unreached (timeout unset)".to_owned(),
                focused_pid: None,
                app_timeout_status: None,
                app_timeout_name: None,
                app_pid_status: "unreached".to_owned(),
                focused_window_status: "unreached".to_owned(),
                focused_wid: None,
            };
        }
        let app_value = match system.copy_attribute("AXFocusedApplication") {
            Ok(v) => v,
            Err(code) => {
                return super::AxSystemFocusLeg {
                    system_element: "ok".to_owned(),
                    system_timeout_status: Some(timeout_status),
                    system_timeout_name: Some(timeout_name),
                    focused_app_status: ax_error_name(code),
                    focused_pid: None,
                    app_timeout_status: None,
                    app_timeout_name: None,
                    app_pid_status: "unreached".to_owned(),
                    focused_window_status: "unreached".to_owned(),
                    focused_wid: None,
                };
            }
        };
        let app_inner: CFRetained<AXUIElement> = match app_value.downcast() {
            Ok(v) => v,
            Err(_) => {
                return super::AxSystemFocusLeg {
                    system_element: "ok".to_owned(),
                    system_timeout_status: Some(timeout_status),
                    system_timeout_name: Some(timeout_name),
                    focused_app_status: "not-an-AXUIElement".to_owned(),
                    focused_pid: None,
                    app_timeout_status: None,
                    app_timeout_name: None,
                    app_pid_status: "unreached".to_owned(),
                    focused_window_status: "unreached".to_owned(),
                    focused_wid: None,
                };
            }
        };
        let app = AxElement {
            inner: app_inner,
            _not_send: std::marker::PhantomData,
        };
        let app_timeout = ax_set_messaging_timeout(&app, 2.0);
        let app_timeout_name = ax_error_name(app_timeout);
        if app_timeout != 0 {
            return super::AxSystemFocusLeg {
                system_element: "ok".to_owned(),
                system_timeout_status: Some(timeout_status),
                system_timeout_name: Some(timeout_name),
                focused_app_status: "kAXErrorSuccess".to_owned(),
                focused_pid: None,
                app_timeout_status: Some(app_timeout),
                app_timeout_name: Some(app_timeout_name),
                app_pid_status: "unreached (timeout unset)".to_owned(),
                focused_window_status: "unreached".to_owned(),
                focused_wid: None,
            };
        }
        let mut pid: libc::pid_t = 0;
        // SAFETY: live element; valid out-pointer; status gates the read.
        let pid_err = unsafe {
            app.inner
                .pid(NonNull::new(std::ptr::addr_of_mut!(pid)).expect("non-null"))
        };
        if pid_err.0 != 0 {
            return super::AxSystemFocusLeg {
                system_element: "ok".to_owned(),
                system_timeout_status: Some(timeout_status),
                system_timeout_name: Some(timeout_name),
                focused_app_status: "kAXErrorSuccess".to_owned(),
                focused_pid: None,
                app_timeout_status: Some(app_timeout),
                app_timeout_name: Some(app_timeout_name),
                app_pid_status: ax_error_name(pid_err.0),
                focused_window_status: "unreached".to_owned(),
                focused_wid: None,
            };
        }
        if pid <= 1 {
            return super::AxSystemFocusLeg {
                system_element: "ok".to_owned(),
                system_timeout_status: Some(timeout_status),
                system_timeout_name: Some(timeout_name),
                focused_app_status: "kAXErrorSuccess".to_owned(),
                focused_pid: Some(pid as i32),
                app_timeout_status: Some(app_timeout),
                app_timeout_name: Some(app_timeout_name),
                app_pid_status: "reserved-pid".to_owned(),
                focused_window_status: "unreached".to_owned(),
                focused_wid: None,
            };
        }
        match app.copy_attribute("AXFocusedWindow") {
            Ok(window_value) => {
                let window_inner: CFRetained<AXUIElement> = match window_value.downcast() {
                    Ok(v) => v,
                    Err(_) => {
                        return super::AxSystemFocusLeg {
                            system_element: "ok".to_owned(),
                            system_timeout_status: Some(timeout_status),
                            system_timeout_name: Some(timeout_name),
                            focused_app_status: "kAXErrorSuccess".to_owned(),
                            focused_pid: Some(pid as i32),
                            app_timeout_status: Some(app_timeout),
                            app_timeout_name: Some(app_timeout_name),
                            app_pid_status: "kAXErrorSuccess".to_owned(),
                            focused_window_status: "not-an-AXUIElement".to_owned(),
                            focused_wid: None,
                        };
                    }
                };
                let window = AxElement {
                    inner: window_inner,
                    _not_send: std::marker::PhantomData,
                };
                // Per-element messaging timeout precedes the join: a
                // refused timeout stops this leg with its cause, never an
                // unbounded join.
                match ax_window_join_with_timeout(&window) {
                    Ok(wid) => super::AxSystemFocusLeg {
                        system_element: "ok".to_owned(),
                        system_timeout_status: Some(timeout_status),
                        system_timeout_name: Some(timeout_name),
                        focused_app_status: "kAXErrorSuccess".to_owned(),
                        focused_pid: Some(pid as i32),
                        app_timeout_status: Some(app_timeout),
                        app_timeout_name: Some(app_timeout_name),
                        app_pid_status: "kAXErrorSuccess".to_owned(),
                        focused_window_status: "kAXErrorSuccess".to_owned(),
                        focused_wid: Some(wid),
                    },
                    Err(e) => super::AxSystemFocusLeg {
                        system_element: "ok".to_owned(),
                        system_timeout_status: Some(timeout_status),
                        system_timeout_name: Some(timeout_name),
                        focused_app_status: "kAXErrorSuccess".to_owned(),
                        focused_pid: Some(pid as i32),
                        app_timeout_status: Some(app_timeout),
                        app_timeout_name: Some(app_timeout_name),
                        app_pid_status: "kAXErrorSuccess".to_owned(),
                        focused_window_status: e,
                        focused_wid: None,
                    },
                }
            }
            Err(AX_NO_VALUE) => super::AxSystemFocusLeg {
                system_element: "ok".to_owned(),
                system_timeout_status: Some(timeout_status),
                system_timeout_name: Some(timeout_name),
                focused_app_status: "kAXErrorSuccess".to_owned(),
                focused_pid: Some(pid as i32),
                app_timeout_status: Some(app_timeout),
                app_timeout_name: Some(app_timeout_name),
                app_pid_status: "kAXErrorSuccess".to_owned(),
                focused_window_status: "kAXErrorNoValue".to_owned(),
                focused_wid: None,
            },
            Err(code) => super::AxSystemFocusLeg {
                system_element: "ok".to_owned(),
                system_timeout_status: Some(timeout_status),
                system_timeout_name: Some(timeout_name),
                focused_app_status: "kAXErrorSuccess".to_owned(),
                focused_pid: Some(pid as i32),
                app_timeout_status: Some(app_timeout),
                app_timeout_name: Some(app_timeout_name),
                app_pid_status: "kAXErrorSuccess".to_owned(),
                focused_window_status: ax_error_name(code),
                focused_wid: None,
            },
        }
    }

    /// Read-only direct per-application focus leg for exactly `pid`: the
    /// independent route that bypasses the system-wide `AXFocusedApplication`
    /// read (`AXUIElementCreateApplication` + `AXWindows` count +
    /// `AXFocusedWindow` / `AXMainWindow` joins plus the `AXFrontmost` pair).
    /// Canonical acquisition is frontmost-before, window legs,
    /// frontmost-after, shared with the experimental fallback via
    /// [`ax_frontmost_read`]. Every `AxElement` lives and dies on the
    /// calling thread. Nonmutating except the finite messaging timeouts
    /// (2s); never writes attributes. IDs, counts, and status names only.
    /// Bounded: windows contribute a count only (no every-window joins),
    /// so the worker bound never pays a per-window worst case.
    pub fn ax_app_focus_leg(pid: i32) -> super::AxAppFocusLeg {
        if pid <= 1 {
            return super::AxAppFocusLeg {
                pid,
                element: "refused-reserved-pid".to_owned(),
                timeout_status: None,
                timeout_name: None,
                windows_status: "unreached".to_owned(),
                windows_count: None,
                window_join_failures: 0,
                joined_wids: Vec::new(),
                focused_status: "unreached".to_owned(),
                focused_wid: None,
                main_status: "unreached".to_owned(),
                main_wid: None,
                frontmost_before_status: "unreached".to_owned(),
                frontmost_before: None,
                frontmost_after_status: "unreached".to_owned(),
                frontmost_after: None,
            };
        }
        let Some(app) = AxElement::application(pid) else {
            return super::AxAppFocusLeg {
                pid,
                element: "unavailable".to_owned(),
                timeout_status: None,
                timeout_name: None,
                windows_status: "unreached".to_owned(),
                windows_count: None,
                window_join_failures: 0,
                joined_wids: Vec::new(),
                focused_status: "unreached".to_owned(),
                focused_wid: None,
                main_status: "unreached".to_owned(),
                main_wid: None,
                frontmost_before_status: "unreached".to_owned(),
                frontmost_before: None,
                frontmost_after_status: "unreached".to_owned(),
                frontmost_after: None,
            };
        };
        let timeout_status = ax_set_messaging_timeout(&app, 2.0);
        let timeout_name = ax_error_name(timeout_status);
        if timeout_status != 0 {
            return super::AxAppFocusLeg {
                pid,
                element: "ok".to_owned(),
                timeout_status: Some(timeout_status),
                timeout_name: Some(timeout_name),
                windows_status: "unreached (timeout unset)".to_owned(),
                windows_count: None,
                window_join_failures: 0,
                joined_wids: Vec::new(),
                focused_status: "unreached".to_owned(),
                focused_wid: None,
                main_status: "unreached".to_owned(),
                main_wid: None,
                frontmost_before_status: "unreached".to_owned(),
                frontmost_before: None,
                frontmost_after_status: "unreached".to_owned(),
                frontmost_after: None,
            };
        }
        // Canonical order: frontmost BEFORE the window legs.
        let (frontmost_before_status, frontmost_before) = ax_frontmost_read(&app);
        // Windows contribute a count only (no every-window joins): the
        // app timeout above already bounds this read.
        let (windows_status, windows_count) = match app.windows() {
            Ok(list) => ("kAXErrorSuccess".to_owned(), Some(list.len())),
            Err(code) => (ax_error_name(code), None),
        };
        // Focused/main joins each carry their own per-element window
        // timeout inside [`ax_single_window_join`].
        let (focused_status, focused_wid) = ax_single_window_join(&app, "AXFocusedWindow");
        let (main_status, main_wid) = ax_single_window_join(&app, "AXMainWindow");
        // Canonical order: frontmost AFTER the window legs; the pair must
        // both read true/stable for any corroborated candidate.
        let (frontmost_after_status, frontmost_after) = ax_frontmost_read(&app);
        super::AxAppFocusLeg {
            pid,
            element: "ok".to_owned(),
            timeout_status: Some(timeout_status),
            timeout_name: Some(timeout_name),
            windows_status,
            windows_count,
            window_join_failures: 0,
            joined_wids: Vec::new(),
            focused_status,
            focused_wid,
            main_status,
            main_wid,
            frontmost_before_status,
            frontmost_before,
            frontmost_after_status,
            frontmost_after,
        }
    }

    /// Window frame in screen points.
    #[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
    pub struct AxFrame {
        pub x: f64,
        pub y: f64,
        pub w: f64,
        pub h: f64,
    }

    impl AxFrame {
        pub fn valid_for_set(&self) -> bool {
            self.x.is_finite()
                && self.y.is_finite()
                && self.w.is_finite()
                && self.h.is_finite()
                && self.w > 0.0
                && self.h > 0.0
        }
    }

    pub fn ax_get_frame(element: &AxElement) -> Result<AxFrame, i32> {
        let pos_value = element.copy_attribute("AXPosition")?;
        // `CFRetained` drops both values on every path; no manual release.
        let size_value = element.copy_attribute("AXSize")?;
        let pos: CFRetained<AXValue> = pos_value.downcast().map_err(|_| AX_NOT_IMPLEMENTED)?;
        let size: CFRetained<AXValue> = size_value.downcast().map_err(|_| AX_NOT_IMPLEMENTED)?;
        let mut point = CGPoint { x: 0.0, y: 0.0 };
        let mut size_s = CGSize {
            width: 0.0,
            height: 0.0,
        };
        // SAFETY: both values live in maintained wrappers; out-pointers are
        // locals; boolean results gate use.
        let ok_pos = unsafe {
            pos.value(
                AXValueType::CGPoint,
                NonNull::new(std::ptr::addr_of_mut!(point) as *mut std::ffi::c_void)
                    .expect("non-null"),
            )
        };
        let ok_size = unsafe {
            size.value(
                AXValueType::CGSize,
                NonNull::new(std::ptr::addr_of_mut!(size_s) as *mut std::ffi::c_void)
                    .expect("non-null"),
            )
        };
        if ok_pos && ok_size {
            Ok(AxFrame {
                x: point.x,
                y: point.y,
                w: size_s.width,
                h: size_s.height,
            })
        } else {
            Err(AX_NOT_IMPLEMENTED)
        }
    }

    /// Position leg of a frame write. Split from [`ax_set_frame`] so the
    /// partial-write hazard (position accepted, size refused) is explicit at
    /// the boundary: callers must restore the preimage after ANY failed
    /// frame write, never treat the first leg's acceptance as success.
    pub fn ax_set_position(element: &AxElement, frame: &AxFrame) -> Result<(), i32> {
        if !frame.valid_for_set() {
            return Err(AX_ILLEGAL_ARGUMENT);
        }
        let pos_name = CFString::from_str("AXPosition");
        let point = CGPoint {
            x: frame.x,
            y: frame.y,
        };
        // SAFETY: stack point lives for the call; maintained `AXValue::new`
        // copies it into a retained object; null means allocation failure.
        let pos_value = unsafe {
            AXValue::new(
                AXValueType::CGPoint,
                NonNull::new(std::ptr::addr_of!(point) as *mut std::ffi::c_void).expect("non-null"),
            )
        }
        .ok_or(AX_FAILURE)?;
        // SAFETY: live element/name/value in maintained wrappers; status is
        // the only effect read. `Deref` chains `&AXValue` to `&CFType`.
        let status = unsafe { element.inner.set_attribute_value(&pos_name, &pos_value) }.0;
        if status == 0 { Ok(()) } else { Err(status) }
    }

    /// Size leg of a frame write. See [`ax_set_position`]: a size refusal
    /// after an accepted position write is a partial mutation, never a clean
    /// no-op — the caller must restore.
    pub fn ax_set_size(element: &AxElement, frame: &AxFrame) -> Result<(), i32> {
        if !frame.valid_for_set() {
            return Err(AX_ILLEGAL_ARGUMENT);
        }
        let size_name = CFString::from_str("AXSize");
        let size = CGSize {
            width: frame.w,
            height: frame.h,
        };
        // SAFETY: stack size lives for the call; maintained `AXValue::new`
        // copies it into a retained object; null means allocation failure.
        let size_value = unsafe {
            AXValue::new(
                AXValueType::CGSize,
                NonNull::new(std::ptr::addr_of!(size) as *mut std::ffi::c_void).expect("non-null"),
            )
        }
        .ok_or(AX_FAILURE)?;
        // SAFETY: live element/name/value in maintained wrappers; status is
        // the only effect read.
        let status = unsafe { element.inner.set_attribute_value(&size_name, &size_value) }.0;
        if status == 0 { Ok(()) } else { Err(status) }
    }

    pub fn ax_set_frame(element: &AxElement, frame: &AxFrame) -> Result<(), i32> {
        // Ordered legs: position first, then size. A size refusal after an
        // accepted position write leaves the window partially mutated; the
        // `Err` return carries that hazard to the caller, which must attempt
        // preimage restoration on EVERY error path after this call.
        ax_set_position(element, frame)?;
        ax_set_size(element, frame)
    }

    /// Owned-window title (`AXTitle`) for the nonce-title identity fallback.
    /// `Ok(None)` means the attribute was present but not a usable title
    /// (missing/non-string/empty); `Err(code)` means the read itself failed.
    /// Callers compare the exact expected nonce title and never log titles.
    pub fn ax_window_title(element: &AxElement) -> Result<Option<String>, i32> {
        let value = element.copy_attribute("AXTitle")?;
        match value.downcast::<CFString>() {
            Ok(s) => {
                let title = s.to_string();
                if title.is_empty() {
                    Ok(None)
                } else {
                    Ok(Some(title))
                }
            }
            Err(_) => Ok(None),
        }
    }

    /// Non-prompting synthetic-input preflight: whether the window server
    /// would accept posted events from this process
    /// (`CGPreflightPostEventAccess` via the maintained
    /// `objc2-core-graphics` binding). Preflight only — never requests access
    /// and never posts. Always `Some` on macOS (the symbol links at build
    /// time); `None` off-macOS (stub reports no state).
    pub fn cg_post_event_access_known() -> Option<bool> {
        Some(objc2_core_graphics::CGPreflightPostEventAccess())
    }

    pub fn ax_raise(element: &AxElement) -> Result<(), i32> {
        let action = CFString::from_str("AXRaise");
        // SAFETY: live element + action name in the maintained binding;
        // status is the only effect read.
        let status = unsafe { element.inner.perform_action(&action) }.0;
        if status == 0 { Ok(()) } else { Err(status) }
    }

    /// Set the application's focused window to exactly `window` (public
    /// `AXFocusedWindow` attribute write on the application element). This
    /// is the documented AX way to move key-window focus inside one app;
    /// it never touches other apps, the window server graces nothing, and
    /// arrival is still verified separately by the focus agreement oracle.
    /// Callers join `window` to the owned PID first and revalidate identity
    /// around the write; a refused write is `Err` status, never assumed.
    pub fn ax_set_focused_window(app: &AxElement, window: &AxElement) -> Result<(), i32> {
        let name = CFString::from_str("AXFocusedWindow");
        // SAFETY: live app/window elements from checked constructors plus a
        // live name in the maintained binding; status is the only effect
        // read. `Deref` chains `&AXUIElement` to `&CFType` (same chain the
        // position/size legs use for `&AXValue`).
        let status = unsafe { app.inner.set_attribute_value(&name, &window.inner) }.0;
        if status == 0 { Ok(()) } else { Err(status) }
    }

    // -- Mission Control AX traversal (public AX on the Mission Control
    // surface, no synthetic input, no private SPI) --
    //
    // Shape as observed on macOS 27.2.1: the tree lives on
    // `com.apple.WindowManager`'s application element, whose direct child
    // `AXIdentifier == "mc.display"` (matched on `AXDisplayID`) is the
    // presence marker; then `"mc.spaces"`, then `"mc.spaces.add"`
    // (`AXPress` to create) or `"mc.spaces.list"[index]` (`AXPress` to go to
    // a Space, `AXRemoveDesktop` to remove one). Older Hammerspoon-era hosts
    // put the same identifiers under a `"mc"` group on the Dock
    // (`extensions/spaces/spaces.lua`); that root no longer exists here, so
    // the adapter reads the WindowManager surface only and fails closed.
    // Opens/closes ride the public `NSWorkspace` application toggle below,
    // not Hammerspoon's private
    // `CoreDockSendNotification("com.apple.expose.awake")` nor yabai's
    // `CoreDockSendNotification(CFSTR("com.apple.expose.awake"), 0)`
    // (`src/space_manager.c` `space_manager_toggle_mission_control`).
    // Source: https://github.com/Hammerspoon/hammerspoon/blob/23e387e2805a9890066366e0ac96c71b27f0cfd5/extensions/spaces/spaces.lua#L84-L152
    // and https://github.com/asmvik/yabai/blob/dd845723416f5fe92af49fad5ebab00369e07edd/src/space_manager.c#L247-L251
    // Every read below is bounded by the caller's per-element messaging
    // timeout (set before traversal); a refused timeout stops the leg, never
    // an unbounded walk. No titles, no content: identifiers and IDs only.

    /// `AXChildren` of one AX element as owned handles. The top-level kind
    /// is verified as `CFArray`; each entry is then checked-downcast from
    /// `CFType` to `AXUIElement` individually — the private Dock AX tree is
    /// never trusted element-wise, and a non-element entry fails the leg.
    /// An over-long array fails too: callers must never index into a
    /// silently truncated tree.
    pub fn ax_children(element: &AxElement) -> Result<Vec<AxElement>, i32> {
        const MAX_MC_CHILDREN: usize = 256;
        let value = element.copy_attribute("AXChildren")?;
        let untyped: CFRetained<CFArray> = value.downcast().map_err(|_| AX_NOT_IMPLEMENTED)?;
        if untyped.len() > MAX_MC_CHILDREN {
            return Err(AX_NOT_IMPLEMENTED);
        }
        // SAFETY: top-level kind verified as `CFArray` by the downcast
        // above; viewed as `CFArray<CFType>` (every CF object is a `CFType`;
        // layouts identical). Entries are checked-downcast below.
        let array: CFRetained<CFArray<CFType>> = unsafe { CFRetained::cast_unchecked(untyped) };
        let mut out = Vec::with_capacity(array.len());
        for i in 0..array.len() {
            let item = array.get(i).ok_or(AX_NOT_IMPLEMENTED)?;
            let elem: CFRetained<AXUIElement> = item.downcast().map_err(|_| AX_NOT_IMPLEMENTED)?;
            out.push(AxElement {
                inner: elem,
                _not_send: std::marker::PhantomData,
            });
        }
        Ok(out)
    }

    /// `AXIdentifier` string of one AX element. `Ok(None)` is honest unknown
    /// (missing/non-string/empty, or the element does not support the
    /// attribute at all); `Err` is a real read failure. Missing means the
    /// element carries no comparable identifier — callers scanning for one
    /// skip it, never match on it.
    pub fn ax_identifier(element: &AxElement) -> Result<Option<String>, i32> {
        match element.copy_attribute("AXIdentifier") {
            Err(AX_NO_VALUE) | Err(AX_ATTRIBUTE_UNSUPPORTED) => Ok(None),
            Err(code) => Err(code),
            Ok(value) => match value.downcast::<CFString>() {
                Ok(s) => {
                    let id = s.to_string();
                    if id.is_empty() {
                        Ok(None)
                    } else {
                        Ok(Some(id))
                    }
                }
                Err(_) => Ok(None),
            },
        }
    }

    /// `AXDisplayID` numeric read (the `mc.display` match leg: compared
    /// against the CG display ID joined via [`ns_display_snapshot`]).
    /// `Ok(None)` is honest unknown (missing/non-numeric, or the element
    /// does not support the attribute at all); `Err` is a real read failure.
    pub fn ax_display_id(element: &AxElement) -> Result<Option<i64>, i32> {
        match element.copy_attribute("AXDisplayID") {
            Err(AX_NO_VALUE) | Err(AX_ATTRIBUTE_UNSUPPORTED) => Ok(None),
            Err(code) => Err(code),
            Ok(value) => match value.downcast::<CFNumber>() {
                Ok(n) => Ok(n.as_i64()),
                Err(_) => Ok(None),
            },
        }
    }

    /// One named AX action (`AXPress`, `AXRemoveDesktop`) on one already
    /// joined element. The status is the only effect read: callers must read
    /// back Mission Control presence/topology separately — an accepted status
    /// is never state proof. Scoped to the Mission Control probe path
    /// ([`crate::mc_probe`]), which joins every target through the Dock PID
    /// plus fresh per-action SLS/AX joins; no other caller may adopt this
    /// for foreign elements.
    pub fn ax_perform_action(element: &AxElement, name: &str) -> Result<(), i32> {
        let action = CFString::from_str(name);
        // SAFETY: live element + action name in the maintained binding;
        // status is the only effect read.
        let status = unsafe { element.inner.perform_action(&action) }.0;
        if status == 0 { Ok(()) } else { Err(status) }
    }

    struct ObserverRefcon {
        tx: SyncSender<EngineMessage>,
        pid: u32,
        received: Arc<AtomicU32>,
    }

    unsafe extern "C-unwind" fn ax_observer_callback(
        _observer: NonNull<AXObserver>,
        _element: NonNull<AXUIElement>,
        _notification: NonNull<CFString>,
        refcon: *mut std::ffi::c_void,
    ) {
        // SAFETY: `refcon` is the live `Box<ObserverRefcon>` installed below,
        // reclaimed only after notifications are removed and the observer is
        // released. Minimal work: bump + non-blocking send. No panics.
        if refcon.is_null() {
            return;
        }
        let state = unsafe { &*(refcon as *const ObserverRefcon) };
        state.received.fetch_add(1, Ordering::SeqCst);
        let _ = state.tx.try_send(EngineMessage::AxEvent { pid: state.pid });
    }

    /// Bounded per-app AX observation on the calling thread's runloop.
    /// Registers window-created + focused-window-changed notifications with a
    /// finite messaging timeout, pumps the runloop until `timeout`, then
    /// tears everything down. A hung app stalls at most one slice past its
    /// messaging timeout; failures (bad PID, no consent) return fast.
    pub fn ax_observe_bounded(
        pid: i32,
        timeout: Duration,
        messaging_timeout_secs: f32,
        tx: &SyncSender<EngineMessage>,
    ) -> Result<AxObserveOutcome, AxObserveError> {
        if pid <= 1 {
            return Err(AxObserveError::InvalidPid(format!(
                "refusing reserved pid {pid}"
            )));
        }
        let app = AxElement::application(pid)
            .ok_or_else(|| AxObserveError::InvalidPid(format!("bad pid {pid}")))?;
        let messaging_timeout_set = ax_set_messaging_timeout(&app, messaging_timeout_secs) == 0;
        let mut observer_raw: *mut AXObserver = std::ptr::null_mut();
        // SAFETY: out-pointer valid; maintained `AXObserver::create`; nonzero
        // status leaves `observer_raw` null and returns fast.
        let status = unsafe {
            AXObserver::create(
                pid,
                Some(ax_observer_callback),
                NonNull::new(std::ptr::addr_of_mut!(observer_raw)).expect("non-null"),
            )
        };
        if status.0 != 0 || observer_raw.is_null() {
            return Err(AxObserveError::System(format!(
                "AXObserverCreate pid {pid}: {}",
                ax_error_name(status.0)
            )));
        }
        // SAFETY: create-rule +1 retained; owned by `CFRetained` exactly once.
        let observer: CFRetained<AXObserver> =
            unsafe { CFRetained::from_raw(NonNull::new(observer_raw).expect("non-null")) };
        let received = Arc::new(AtomicU32::new(0));
        let refcon = Box::new(ObserverRefcon {
            tx: tx.clone(),
            pid: pid as u32,
            received: received.clone(),
        });
        let refcon_ptr = Box::into_raw(refcon);
        let mut added: u32 = 0;
        // SAFETY: observer/app live in maintained wrappers; names are fresh
        // `CFString`s; refcon valid until reclaimed below after notifications
        // are removed.
        unsafe {
            for name in ["AXWindowCreated", "AXFocusedWindowChanged"] {
                let cf_name = CFString::from_str(name);
                let status = observer.add_notification(
                    &app.inner,
                    &cf_name,
                    refcon_ptr as *mut std::ffi::c_void,
                );
                if status.0 == 0 {
                    added += 1;
                }
            }
            if added == 0 {
                drop(Box::from_raw(refcon_ptr));
                return Err(AxObserveError::System(
                    "no AX notifications registered (bad pid or no consent)".to_owned(),
                ));
            }
            // Note: the maintained `run_loop_source` asserts non-null and
            // would panic on null; a null source here would mean an OS
            // contract violation (live observer must vend a source).
            let source = observer.run_loop_source();
            let rl = CFRunLoop::current().ok_or_else(|| {
                for name in ["AXWindowCreated", "AXFocusedWindowChanged"] {
                    let cf_name = CFString::from_str(name);
                    let _ = observer.remove_notification(&app.inner, &cf_name);
                }
                drop(Box::from_raw(refcon_ptr));
                AxObserveError::System("AX observer runloop unavailable".to_owned())
            })?;
            let mode = kCFRunLoopDefaultMode;
            rl.add_source(Some(&source), mode);
            let deadline = Instant::now() + timeout;
            while Instant::now() < deadline {
                CFRunLoop::run_in_mode(mode, 0.25, false);
            }
            rl.remove_source(Some(&source), mode);
            source.invalidate();
            for name in ["AXWindowCreated", "AXFocusedWindowChanged"] {
                let cf_name = CFString::from_str(name);
                let _ = observer.remove_notification(&app.inner, &cf_name);
            }
            drop(Box::from_raw(refcon_ptr));
        }
        Ok(AxObserveOutcome {
            notifications_added: added,
            notifications_received: received.load(Ordering::SeqCst),
            messaging_timeout_set,
        })
    }

    struct SessionRefcon {
        tx: SyncSender<EngineMessage>,
        pid: u32,
        counts: std::sync::Mutex<std::collections::HashMap<String, u32>>,
    }

    unsafe extern "C-unwind" fn ax_session_callback(
        _observer: NonNull<AXObserver>,
        _element: NonNull<AXUIElement>,
        notification: NonNull<CFString>,
        refcon: *mut std::ffi::c_void,
    ) {
        // SAFETY: `refcon` is the live `Box<SessionRefcon>` installed below,
        // reclaimed only after notifications are removed and the observer is
        // released. `notification` is borrowed (no ownership transfer); only
        // its string copy leaves. Minimal work: count + non-blocking send.
        // No panics.
        if refcon.is_null() {
            return;
        }
        let state = unsafe { &*(refcon as *const SessionRefcon) };
        let name = unsafe { notification.as_ref() }.to_string();
        if let Ok(mut counts) = state.counts.lock() {
            *counts.entry(name).or_insert(0) += 1;
        }
        let _ = state.tx.try_send(EngineMessage::AxEvent { pid: state.pid });
    }

    /// Bounded owned-session observation on the calling thread's runloop.
    /// Registers the app-level session set on the application element plus,
    /// when `window_wid` joins an owned window, the window-level set on that
    /// exact window element (never a foreign one). Pumps the runloop until
    /// `timeout`, then tears everything down and reports per-name delivery
    /// counts. A hung app stalls at most one slice past its messaging
    /// timeout; failures (bad PID, unjoined WID, no consent) return fast.
    /// Every `AxElement` is constructed, used, and dropped on the calling
    /// (observer) thread.
    pub fn ax_observe_session(
        pid: i32,
        window_wid: Option<u32>,
        timeout: Duration,
        messaging_timeout_secs: f32,
        tx: &SyncSender<EngineMessage>,
    ) -> Result<AxSessionOutcome, AxObserveError> {
        if pid <= 1 {
            return Err(AxObserveError::InvalidPid(format!(
                "refusing reserved pid {pid}"
            )));
        }
        let app = AxElement::application(pid)
            .ok_or_else(|| AxObserveError::InvalidPid(format!("bad pid {pid}")))?;
        let messaging_timeout_set = ax_set_messaging_timeout(&app, messaging_timeout_secs) == 0;
        // Join the requested window before creating the observer: an
        // unjoined WID fails here, never as a silent empty watch.
        let window: Option<AxElement> = match window_wid {
            None => None,
            Some(wid) => {
                let windows = app.windows().map_err(|code| {
                    AxObserveError::System(format!("windows: {}", ax_error_name(code)))
                })?;
                match windows.into_iter().find(|w| ax_window_id(w) == Some(wid)) {
                    Some(w) => {
                        let _ = ax_set_messaging_timeout(&w, messaging_timeout_secs);
                        Some(w)
                    }
                    None => {
                        return Err(AxObserveError::System(format!(
                            "wid {wid} not joined to pid {pid}"
                        )));
                    }
                }
            }
        };
        let mut observer_raw: *mut AXObserver = std::ptr::null_mut();
        // SAFETY: out-pointer valid; maintained `AXObserver::create`; nonzero
        // status leaves `observer_raw` null and returns fast.
        let status = unsafe {
            AXObserver::create(
                pid,
                Some(ax_session_callback),
                NonNull::new(std::ptr::addr_of_mut!(observer_raw)).expect("non-null"),
            )
        };
        if status.0 != 0 || observer_raw.is_null() {
            return Err(AxObserveError::System(format!(
                "AXObserverCreate pid {pid}: {}",
                ax_error_name(status.0)
            )));
        }
        // SAFETY: create-rule +1 retained; owned by `CFRetained` exactly once.
        let observer: CFRetained<AXObserver> =
            unsafe { CFRetained::from_raw(NonNull::new(observer_raw).expect("non-null")) };
        let refcon = Box::new(SessionRefcon {
            tx: tx.clone(),
            pid: pid as u32,
            counts: std::sync::Mutex::new(std::collections::HashMap::new()),
        });
        let refcon_ptr = Box::into_raw(refcon);
        let mut added: Vec<String> = Vec::new();
        // SAFETY: observer/app/window live in maintained wrappers; names are
        // fresh `CFString`s; refcon valid until reclaimed below after
        // notifications are removed.
        unsafe {
            for name in AX_SESSION_APP_NOTIFICATIONS {
                let cf_name = CFString::from_str(name);
                let status = observer.add_notification(
                    &app.inner,
                    &cf_name,
                    refcon_ptr as *mut std::ffi::c_void,
                );
                if status.0 == 0 {
                    added.push((*name).to_owned());
                }
            }
            if let Some(window) = window.as_ref() {
                for name in AX_SESSION_WINDOW_NOTIFICATIONS {
                    let cf_name = CFString::from_str(name);
                    let status = observer.add_notification(
                        &window.inner,
                        &cf_name,
                        refcon_ptr as *mut std::ffi::c_void,
                    );
                    if status.0 == 0 {
                        added.push((*name).to_owned());
                    }
                }
            }
            if added.is_empty() {
                drop(Box::from_raw(refcon_ptr));
                return Err(AxObserveError::System(
                    "no AX notifications registered (bad pid or no consent)".to_owned(),
                ));
            }
            // Note: the maintained `run_loop_source` asserts non-null and
            // would panic on null; a null source here would mean an OS
            // contract violation (live observer must vend a source).
            let source = observer.run_loop_source();
            let rl = CFRunLoop::current().ok_or_else(|| {
                for name in added.clone() {
                    let cf_name = CFString::from_str(&name);
                    let _ = observer.remove_notification(&app.inner, &cf_name);
                    if let Some(window) = window.as_ref() {
                        let _ = observer.remove_notification(&window.inner, &cf_name);
                    }
                }
                drop(Box::from_raw(refcon_ptr));
                AxObserveError::System("AX observer runloop unavailable".to_owned())
            })?;
            let mode = kCFRunLoopDefaultMode;
            rl.add_source(Some(&source), mode);
            let deadline = Instant::now() + timeout;
            while Instant::now() < deadline {
                CFRunLoop::run_in_mode(mode, 0.25, false);
            }
            rl.remove_source(Some(&source), mode);
            source.invalidate();
            // Counts are collected while the refcon is still owned (shared
            // borrow of the live Box); reclaim happens last, after removals,
            // so no callback can observe a freed refcon.
            // SAFETY: `refcon_ptr` is the live Box installed above; no
            // callback runs past `invalidate()` on this thread's runloop, and
            // the observer belongs to this thread only.
            let mut received: Vec<(String, u32)> = (&*refcon_ptr)
                .counts
                .lock()
                .map(|counts| {
                    let mut out: Vec<(String, u32)> =
                        counts.iter().map(|(k, v)| (k.clone(), *v)).collect();
                    out.sort_unstable();
                    out
                })
                .unwrap_or_default();
            // Removal targets both elements (a name registered on one is a
            // harmless miss on the other); statuses are teardown-only.
            // `added_names` preserves the registered set for the outcome:
            // added-but-silent names must appear there too.
            let added_names = added.clone();
            for name in added {
                let cf_name = CFString::from_str(&name);
                let _ = observer.remove_notification(&app.inner, &cf_name);
                if let Some(window) = window.as_ref() {
                    let _ = observer.remove_notification(&window.inner, &cf_name);
                }
            }
            // SAFETY: notifications removed and the runloop source
            // invalidated above; no callback can fire afterwards, so the
            // refcon is reclaimed exactly once here.
            drop(Box::from_raw(refcon_ptr));
            Ok(AxSessionOutcome {
                notifications_added: added_names,
                notifications_received: std::mem::take(&mut received),
                messaging_timeout_set,
            })
        }
    }

    // -- Phase 1 thread-affine observer guard (isolated) --
    //
    // Long-lived per-app observer for the Phase 1 runtime worker. Shape
    // pinned against yabai `src/application.c` (`AXObserverCreate` per app +
    // `AXObserverAddNotification` on the application element +
    // `CFRunLoopAddSource(CFRunLoopGetMain(),
    // AXObserverGetRunLoopSource(...), kCFRunLoopDefaultMode)`; teardown
    // invalidates the source) and the rift/glide `Observer` builder shape
    // (`Observer::new(pid)` then install on the current thread's runloop;
    // callbacks carry no layout work; the handle is `!Send` without any
    // `unsafe impl`):
    // - yabai dd845723416f5fe92af49fad5ebab00369e07edd
    //   `src/application.c` (observer create/add/runloop-source wiring)
    // - rift 8114ccc534b5c9a7e6a77ce27568d8739be9216f
    //   `src/sys/observer.rs` + `src/sys/run_loop.rs` (thread-affine
    //   `Observer`, runloop install)
    // - glide ef3b30f88445fe4b517eb4c60023011f6d3725dd
    //   `src/sys/observer.rs` + `src/sys/run_loop.rs` (same builder shape)
    //
    // Differences from those sources (deliberate): the callback here does NO
    // subscription work and NO AX reads — it only bumps an atomic and then
    // signals the owning worker's shareable runloop wake (sticky count
    // first, signal second). Registration covers the shared session sets
    // ([`AX_SESSION_APP_NOTIFICATIONS`] plus per-window
    // [`AX_SESSION_WINDOW_NOTIFICATIONS`]); per-window subscriptions re-sync
    // when newly observed windows appear. The wake handle is a plain
    // atomic + owned self-pipe handle ([`super::MainWakeSignal`]), never a
    // runloop object, so it crosses threads without any `unsafe impl Send`
    // (rift/glide instead unsafe-impl `Send` on their `WakeupHandle`). The
    // owner parks in its own runloop; delivery services the AX source and
    // the signal returns the park, so command/stop latency needs no pump
    // slice. Create, sync, focused-read, and teardown all run on the owning
    // worker thread.

    use objc2_core_foundation::CFRunLoopSource;

    struct Phase1Refcon {
        notified: Arc<AtomicU32>,
        wake: super::MainWakeSignal,
    }

    unsafe extern "C-unwind" fn phase1_observer_callback(
        _observer: NonNull<AXObserver>,
        _element: NonNull<AXUIElement>,
        _notification: NonNull<CFString>,
        refcon: *mut std::ffi::c_void,
    ) {
        // SAFETY: `refcon` is the live `Box<Phase1Refcon>` installed by
        // `Phase1Observer::create`, reclaimed only after notifications are
        // removed and the runloop source is invalidated on the owner thread.
        // Minimal work only: bump then signal (non-blocking self-pipe poke).
        // No AX, no layout, no log, no panics.
        if refcon.is_null() {
            return;
        }
        let state = unsafe { &*(refcon as *const Phase1Refcon) };
        state.notified.fetch_add(1, Ordering::SeqCst);
        state.wake.signal();
    }

    struct Phase1WindowWatch {
        wid: u32,
        element: AxElement,
        names: Vec<String>,
    }

    /// Thread-affine Phase 1 observer guard. `!Send + !Sync` via
    /// `PhantomData<Rc>` (no `unsafe impl`): the compiler rejects moving it
    /// off the owning worker thread. Prefer explicit [`Self::shutdown`] for
    /// an honest teardown report; `Drop` repeats the same steps
    /// best-effort when the owner exits without it.
    pub struct Phase1Observer {
        observer: CFRetained<AXObserver>,
        app: AxElement,
        app_names: Vec<String>,
        windows: Vec<Phase1WindowWatch>,
        source: Option<CFRetained<CFRunLoopSource>>,
        refcon: Option<*mut Phase1Refcon>,
        notified: Arc<AtomicU32>,
        _not_send: std::marker::PhantomData<std::rc::Rc<()>>,
    }

    impl Drop for Phase1Observer {
        fn drop(&mut self) {
            // SAFETY: same teardown ordering as `shutdown` (removals, then
            // source invalidation, then refcon reclaim); statuses ignored —
            // explicit `shutdown` is the honest path.
            let _ = self.teardown();
        }
    }

    impl Phase1Observer {
        /// Create and install the observer on the calling (owner) thread's
        /// runloop. Registers the app-level session set; per-window
        /// subscriptions arrive via [`Self::sync_windows`]. The messaging
        /// timeout is set BEFORE any registration; refusal fails creation.
        /// `wake` is the owning worker's runloop signal: every delivered
        /// notification pokes it after bumping the sticky count (a detached
        /// signal when no owner park exists, e.g. rootless unit use).
        pub fn create(
            pid: i32,
            messaging_timeout_secs: f32,
            wake: Option<super::MainWakeSignal>,
        ) -> Result<Self, String> {
            if pid <= 1 {
                return Err(format!("refusing reserved pid {pid}"));
            }
            let app = AxElement::application(pid).ok_or_else(|| format!("bad pid {pid}"))?;
            if ax_set_messaging_timeout(&app, messaging_timeout_secs) != 0 {
                return Err(format!(
                    "pid {pid}: messaging timeout unset before observer registration"
                ));
            }
            let mut observer_raw: *mut AXObserver = std::ptr::null_mut();
            // SAFETY: out-pointer valid; maintained `AXObserver::create`;
            // nonzero status leaves `observer_raw` null and returns fast.
            let status = unsafe {
                AXObserver::create(
                    pid,
                    Some(phase1_observer_callback),
                    NonNull::new(std::ptr::addr_of_mut!(observer_raw)).expect("non-null"),
                )
            };
            if status.0 != 0 || observer_raw.is_null() {
                return Err(format!(
                    "AXObserverCreate pid {pid}: {}",
                    super::ax_error_name(status.0)
                ));
            }
            // SAFETY: create-rule +1 retained; owned exactly once.
            let observer: CFRetained<AXObserver> =
                unsafe { CFRetained::from_raw(NonNull::new(observer_raw).expect("non-null")) };
            let notified = Arc::new(AtomicU32::new(0));
            let refcon = Box::new(Phase1Refcon {
                notified: notified.clone(),
                wake: wake.unwrap_or_default(),
            });
            let refcon_ptr = Box::into_raw(refcon);
            let mut app_names: Vec<String> = Vec::new();
            // SAFETY: observer/app live in maintained wrappers; names are
            // fresh `CFString`s; refcon valid until reclaimed in `teardown`
            // after removals + source invalidation.
            unsafe {
                for name in super::AX_SESSION_APP_NOTIFICATIONS {
                    let cf_name = CFString::from_str(name);
                    let status = observer.add_notification(
                        &app.inner,
                        &cf_name,
                        refcon_ptr as *mut std::ffi::c_void,
                    );
                    if status.0 == 0 {
                        app_names.push((*name).to_owned());
                    }
                }
            }
            if app_names.is_empty() {
                // SAFETY: nothing registered and no source installed, so no
                // callback can fire; reclaim exactly once.
                unsafe {
                    drop(Box::from_raw(refcon_ptr));
                }
                return Err(format!(
                    "pid {pid}: no AX notifications registered (bad pid or no consent)"
                ));
            }
            // SAFETY: live observer must vend a runloop source (OS contract);
            // the maintained accessor asserts non-null. Installed on the
            // calling (owner) thread's runloop.
            let source: CFRetained<CFRunLoopSource> = unsafe { observer.run_loop_source() };
            let rl = match CFRunLoop::current() {
                Some(rl) => rl,
                None => {
                    unsafe {
                        for name in app_names {
                            let cf_name = CFString::from_str(&name);
                            let _ = observer.remove_notification(&app.inner, &cf_name);
                        }
                        drop(Box::from_raw(refcon_ptr));
                    }
                    return Err("AX observer runloop unavailable".to_owned());
                }
            };
            // SAFETY: extern-static default-mode read; source/runloop live.
            unsafe {
                let mode = kCFRunLoopDefaultMode;
                rl.add_source(Some(&source), mode);
            }
            Ok(Self {
                observer,
                app,
                app_names,
                windows: Vec::new(),
                source: Some(source),
                refcon: Some(refcon_ptr),
                notified,
                _not_send: std::marker::PhantomData,
            })
        }

        /// Notifications delivered since the last call (counter reset).
        /// Delivery is wake-driven: the owner parks in its runloop, each
        /// callback bumps this count then signals the park, and the owner
        /// drains the count when it re-takes its state.
        pub fn take_notified(&self) -> u32 {
            self.notified.swap(0, Ordering::SeqCst)
        }

        /// Re-sync per-window subscriptions to the currently observed set.
        /// New windows join (unjoined wids are skipped, never watched
        /// foreign); gone windows are removed best-effort. At most 64
        /// watched windows. App-level join/timeout failures are `Err`;
        /// per-window misses are skipped without failing the whole sync.
        pub fn sync_windows(
            &mut self,
            wids: &[u32],
            messaging_timeout_secs: f32,
        ) -> Result<(), String> {
            const MAX_WATCHED: usize = 64;
            let wanted: Vec<u32> = wids.iter().copied().take(MAX_WATCHED).collect();
            if ax_set_messaging_timeout(&self.app, messaging_timeout_secs) != 0 {
                return Err("observer window sync: messaging timeout unset".to_owned());
            }
            let mut windows = self
                .app
                .windows()
                .map_err(|code| format!("observer window sync: {}", super::ax_error_name(code)))?;
            // Drop gone watches (removals best-effort; teardown retries).
            let mut kept = Vec::with_capacity(self.windows.len());
            for watch in std::mem::take(&mut self.windows) {
                if wanted.contains(&watch.wid) {
                    kept.push(watch);
                } else {
                    // SAFETY: live observer/element; statuses teardown-only.
                    unsafe {
                        for name in &watch.names {
                            let cf_name = CFString::from_str(name);
                            let _ = self
                                .observer
                                .remove_notification(&watch.element.inner, &cf_name);
                        }
                    }
                }
            }
            self.windows = kept;
            let Some(refcon_ptr) = self.refcon else {
                return Err("observer window sync: torn down".to_owned());
            };
            for wid in wanted {
                if self.windows.iter().any(|w| w.wid == wid) {
                    continue;
                }
                // Per-candidate join with its own finite bound FIRST: a
                // candidate whose timeout refuses is skipped (narrow abort),
                // never read unbounded. When every candidate refuses, the
                // whole sync fails honestly instead of joining unbounded.
                let mut refused_joins = 0usize;
                let mut joined: Option<usize> = None;
                for (index, window) in windows.iter().enumerate() {
                    if ax_set_messaging_timeout(window, messaging_timeout_secs) != 0 {
                        refused_joins += 1;
                        continue;
                    }
                    if ax_window_id(window) == Some(wid) {
                        joined = Some(index);
                        break;
                    }
                }
                let Some(pos) = joined else {
                    if refused_joins > 0 && refused_joins == windows.len() {
                        return Err(
                            "observer window sync: messaging timeout unset for all candidates"
                                .to_owned(),
                        );
                    }
                    continue;
                };
                let mut names: Vec<String> = Vec::new();
                // SAFETY: live observer/element; refcon installed until
                // `teardown` (checked above).
                unsafe {
                    for name in super::AX_SESSION_WINDOW_NOTIFICATIONS {
                        let cf_name = CFString::from_str(name);
                        let status = self.observer.add_notification(
                            &windows[pos].inner,
                            &cf_name,
                            refcon_ptr as *mut std::ffi::c_void,
                        );
                        if status.0 == 0 {
                            names.push((*name).to_owned());
                        }
                    }
                }
                if names.is_empty() {
                    windows.remove(pos);
                    continue;
                }
                let element = windows.remove(pos);
                self.windows.push(Phase1WindowWatch {
                    wid,
                    element,
                    names,
                });
            }
            Ok(())
        }

        /// Best-effort focused window of the observed app: the direct
        /// `AXFocusedWindow` join, falling back to the `AXMainWindow` join
        /// only when the focused leg is unavailable/missing (same selection
        /// as [`super::select_direct_window`]). `None` is honest unknown —
        /// never a claim of "no focus". The app-level timeout gates the
        /// attribute reads and a per-window timeout gates each identity
        /// join: a join that refuses its bound yields unknown, never an
        /// unbounded read. Global promotion still requires the selected
        /// oracle agreement (SLPS + workspace foreground, exact PID/WID, CG
        /// ownership) — never this leg alone.
        pub fn focused_wid(&self, messaging_timeout_secs: f32) -> Option<u32> {
            if ax_set_messaging_timeout(&self.app, messaging_timeout_secs) != 0 {
                return None;
            }
            let join = |attr: &str| {
                let value = self.app.copy_attribute(attr).ok()?;
                let inner: CFRetained<AXUIElement> = value.downcast().ok()?;
                let window = AxElement {
                    inner,
                    _not_send: std::marker::PhantomData,
                };
                if ax_set_messaging_timeout(&window, messaging_timeout_secs) != 0 {
                    return None;
                }
                ax_window_id(&window).filter(|wid| *wid != 0)
            };
            join("AXFocusedWindow").or_else(|| join("AXMainWindow"))
        }

        /// Honest teardown: removes every registration, invalidates the
        /// runloop source, and reclaims the refcon exactly once. `Err`
        /// names failed removals (OS status names only); the guard is
        /// consumed so teardown runs once (`Drop` becomes a no-op).
        pub fn shutdown(mut self) -> Result<(), String> {
            let failures = self.teardown();
            if failures.is_empty() {
                Ok(())
            } else {
                Err(format!("observer teardown: {}", failures.join("; ")))
            }
        }

        fn teardown(&mut self) -> Vec<String> {
            let mut failures = Vec::new();
            // SAFETY: observer/app/watches live until reclaimed below;
            // statuses recorded, never assumed.
            unsafe {
                for name in std::mem::take(&mut self.app_names) {
                    let cf_name = CFString::from_str(&name);
                    let status = self.observer.remove_notification(&self.app.inner, &cf_name);
                    if status.0 != 0 {
                        failures.push(format!("{name}: {}", super::ax_error_name(status.0)));
                    }
                }
                for watch in std::mem::take(&mut self.windows) {
                    for name in watch.names {
                        let cf_name = CFString::from_str(&name);
                        let status = self
                            .observer
                            .remove_notification(&watch.element.inner, &cf_name);
                        if status.0 != 0 {
                            failures.push(format!("{name}: {}", super::ax_error_name(status.0)));
                        }
                    }
                }
                if let Some(source) = self.source.take() {
                    if let Some(rl) = CFRunLoop::current() {
                        let mode = kCFRunLoopDefaultMode;
                        rl.remove_source(Some(&source), mode);
                    }
                    source.invalidate();
                }
                if let Some(refcon_ptr) = self.refcon.take() {
                    drop(Box::from_raw(refcon_ptr));
                }
            }
            failures
        }
    }

    // -- Dock Mission Control exit watch (thread-affine, one notification) --
    //
    // Registers exactly `AXExposeExit` on the Dock application element and
    // retains an early delivery in the latch generation, so a post-create
    // select dispatches its gesture only after Dock itself reports Mission
    // Control exited. Shape pinned against yabai `dd84572`
    // `src/mission_control.c` (`AXObserverCreate` on the Dock PID +
    // `AXObserverAddNotification(..., kAXExposeExit, ...)` + runloop-source
    // install; the exit posts `MISSION_CONTROL_EXIT`, and
    // `space_manager_focus_space` refuses gestures while the mode is
    // active). Differences from that source (deliberate): one notification
    // only (never the show/entry siblings), the refcon carries a detached
    // [`super::SpaceSelectLatch`] (the callback only advances it — no AX,
    // no log, no panics), and teardown is explicit plus a `Drop` backstop.
    // No `unsafe impl Send/Sync`: `!Send + !Sync` via `PhantomData<Rc>`
    // (the compiler rejects moving the watch off the owning select-owner
    // thread).

    struct DockExitRefcon {
        latch: super::SpaceSelectLatch,
    }

    unsafe extern "C-unwind" fn dock_exit_callback(
        _observer: NonNull<AXObserver>,
        _element: NonNull<AXUIElement>,
        notification: NonNull<CFString>,
        refcon: *mut std::ffi::c_void,
    ) {
        // SAFETY: `refcon` is the live `Box<DockExitRefcon>` installed by
        // `DockExitWatch::arm`, reclaimed only after the notification is
        // removed and the runloop source is invalidated on the owner
        // thread. `notification` is borrowed (no ownership transfer); only
        // its string copy plus a latch advance leave. No AX, no log, no
        // panics.
        if refcon.is_null() {
            return;
        }
        let state = unsafe { &*(refcon as *const DockExitRefcon) };
        let name = unsafe { notification.as_ref() }.to_string();
        let _ = super::handle_dock_exit_notification(&name, &state.latch);
    }

    /// Thread-affine Dock MC-exit watch. `!Send + !Sync` via
    /// `PhantomData<Rc>` (no `unsafe impl`): the compiler rejects moving it
    /// off the owning select-owner thread. Arm BEFORE the create leg opens
    /// Mission Control (no lost exit); park the same thread's runloop while
    /// awaiting delivery (see [`Self::park_until`]). The AX source itself
    /// returns the park after recording exit; cancellation uses the
    /// wake's self-pipe. Prefer explicit [`Self::shutdown`] for an honest
    /// teardown report; `disarm` covers the armed-but-never-awaited path and
    /// `Drop` repeats the same steps best-effort.
    pub struct DockExitWatch {
        observer: CFRetained<AXObserver>,
        app: AxElement,
        source: Option<CFRetained<CFRunLoopSource>>,
        refcon: Option<*mut DockExitRefcon>,
        wake: RunloopWake,
        _not_send: std::marker::PhantomData<std::rc::Rc<()>>,
    }

    impl Drop for DockExitWatch {
        fn drop(&mut self) {
            // SAFETY: same teardown ordering as `shutdown` (removal, then
            // source invalidation, then refcon reclaim); statuses ignored —
            // explicit `shutdown` is the honest path.
            let _ = self.teardown();
        }
    }

    impl DockExitWatch {
        /// Arm the exit watch on the calling (owner) thread's runloop: one
        /// `AXExposeExit` registration on the Dock application element. The
        /// messaging timeout is set BEFORE registration; refusal fails the
        /// arm (the caller refuses pre-effect — nothing appended, nothing
        /// to adopt).
        pub fn arm(
            pid: i32,
            latch: super::SpaceSelectLatch,
            messaging_timeout_secs: f32,
        ) -> Result<Self, String> {
            if pid <= 1 {
                return Err(format!("refusing reserved pid {pid}"));
            }
            // The select job can cancel from another thread; keep its
            // native cancel source on this runloop alongside the AX source.
            let wake = RunloopWake::install()?;
            let app = AxElement::application(pid).ok_or_else(|| format!("bad pid {pid}"))?;
            if ax_set_messaging_timeout(&app, messaging_timeout_secs) != 0 {
                return Err(format!(
                    "pid {pid}: messaging timeout unset before exit-watch registration"
                ));
            }
            let mut observer_raw: *mut AXObserver = std::ptr::null_mut();
            // SAFETY: out-pointer valid; maintained `AXObserver::create`;
            // nonzero status leaves `observer_raw` null and returns fast.
            let status = unsafe {
                AXObserver::create(
                    pid,
                    Some(dock_exit_callback),
                    NonNull::new(std::ptr::addr_of_mut!(observer_raw)).expect("non-null"),
                )
            };
            if status.0 != 0 || observer_raw.is_null() {
                return Err(format!(
                    "AXObserverCreate pid {pid}: {}",
                    super::ax_error_name(status.0)
                ));
            }
            // SAFETY: create-rule +1 retained; owned by `CFRetained` exactly
            // once.
            let observer: CFRetained<AXObserver> =
                unsafe { CFRetained::from_raw(NonNull::new(observer_raw).expect("non-null")) };
            let refcon = Box::new(DockExitRefcon { latch });
            let refcon_ptr = Box::into_raw(refcon);
            // SAFETY: observer/app live in maintained wrappers; the name is
            // a fresh `CFString`; refcon valid until reclaimed in `teardown`
            // after removal + source invalidation.
            unsafe {
                let cf_name = CFString::from_str(super::MC_EXIT_NOTIFICATION);
                let status = observer.add_notification(
                    &app.inner,
                    &cf_name,
                    refcon_ptr as *mut std::ffi::c_void,
                );
                if status.0 != 0 {
                    drop(Box::from_raw(refcon_ptr));
                    return Err(format!(
                        "pid {pid}: {} registration refused ({})",
                        super::MC_EXIT_NOTIFICATION,
                        super::ax_error_name(status.0)
                    ));
                }
            }
            // SAFETY: live observer must vend a runloop source (OS
            // contract); the maintained accessor asserts non-null.
            // Installed on the calling (owner) thread's runloop.
            let source: CFRetained<CFRunLoopSource> = unsafe { observer.run_loop_source() };
            let rl = match CFRunLoop::current() {
                Some(rl) => rl,
                None => {
                    unsafe {
                        let cf_name = CFString::from_str(super::MC_EXIT_NOTIFICATION);
                        let _ = observer.remove_notification(&app.inner, &cf_name);
                        drop(Box::from_raw(refcon_ptr));
                    }
                    return Err("AX exit watch runloop unavailable".to_owned());
                }
            };
            // SAFETY: extern-static default-mode read; source/runloop live.
            unsafe {
                let mode = kCFRunLoopDefaultMode;
                rl.add_source(Some(&source), mode);
            }
            Ok(Self {
                observer,
                app,
                source: Some(source),
                refcon: Some(refcon_ptr),
                wake,
                _not_send: std::marker::PhantomData,
            })
        }

        /// Shareable wake handle: the owning job's settle-latch cancellation
        /// attaches it so `latch.cancel()` pokes this wait immediately.
        #[must_use]
        pub fn wake_handle(&self) -> super::MainWakeSignal {
            self.wake.signal_handle()
        }

        /// Current wake generation. Snapshot this FIRST, then take the
        /// sticky latch/cancel state, then call [`Self::park_until`].
        #[must_use]
        pub fn wake_generation(&self) -> u64 {
            self.wake.generation()
        }

        /// Park the owning thread's runloop until the shared wake advances
        /// past `seen`, any installed source is handled (the Dock exit
        /// callback among them), or `deadline` actually elapses. The park
        /// receives the remaining time, so one call spans the genuine bound
        /// (never a fixed slice) and the caller re-takes its sticky state on
        /// every return.
        pub fn park_until(&self, seen: u64, deadline: std::time::Instant) -> super::RunloopPark {
            self.wake.park_until(seen, deadline)
        }

        /// Honest teardown: removes the registration, invalidates the
        /// runloop source, and reclaims the refcon exactly once. `Err`
        /// names failed removals (OS status names only); the guard is
        /// consumed so teardown runs once (`Drop` becomes a no-op).
        pub fn shutdown(mut self) -> Result<(), String> {
            let failures = self.teardown();
            if failures.is_empty() {
                Ok(())
            } else {
                Err(format!("exit-watch teardown: {}", failures.join("; ")))
            }
        }

        /// Idempotent disarm for the armed-but-never-awaited path (the
        /// create leg failed, so no select follows). Statuses ignored —
        /// explicit `shutdown` is the honest path; `Drop` is the backstop.
        pub fn disarm(&mut self) {
            let _ = self.teardown();
        }

        fn teardown(&mut self) -> Vec<String> {
            let mut failures = Vec::new();
            // SAFETY: observer/app live until reclaimed below; statuses
            // recorded, never assumed. Skipped once the refcon is gone
            // (teardown already ran — `shutdown`/`disarm`/`Drop` converge
            // here).
            unsafe {
                if self.refcon.is_some() {
                    let cf_name = CFString::from_str(super::MC_EXIT_NOTIFICATION);
                    let status = self.observer.remove_notification(&self.app.inner, &cf_name);
                    if status.0 != 0 {
                        failures.push(format!(
                            "{}: {}",
                            super::MC_EXIT_NOTIFICATION,
                            super::ax_error_name(status.0)
                        ));
                    }
                }
                if let Some(source) = self.source.take() {
                    if let Some(rl) = CFRunLoop::current() {
                        let mode = kCFRunLoopDefaultMode;
                        rl.remove_source(Some(&source), mode);
                    }
                    source.invalidate();
                }
                if let Some(refcon_ptr) = self.refcon.take() {
                    drop(Box::from_raw(refcon_ptr));
                }
            }
            failures
        }
    }

    /// Observe Secure Input state. `None` (missing symbol) is unknown, never
    /// inactive.
    pub fn secure_input_known() -> Option<bool> {
        type FnTy = unsafe extern "C" fn() -> bool;
        // SAFETY: `libc::dlsym` lookups null-checked; the getter takes no
        // args. Failure to resolve means "unknown", reported as `None`.
        unsafe {
            const CANDIDATES: &[&[u8]] = &[
                b"/System/Library/Frameworks/Carbon.framework/Carbon\0",
                b"/System/Library/PrivateFrameworks/HIServices.framework/HIServices\0",
            ];
            for path in CANDIDATES {
                let handle = libc::dlopen(path.as_ptr().cast(), 0x1);
                if handle.is_null() {
                    continue;
                }
                let name = CString::new("IsSecureEventInputEnabled").expect("static");
                let sym = libc::dlsym(handle, name.as_ptr());
                if !sym.is_null() {
                    let f: FnTy = std::mem::transmute::<*mut std::ffi::c_void, FnTy>(sym);
                    return Some(f());
                }
            }
            let self_handle = libc::dlopen(std::ptr::null(), 0x1);
            if !self_handle.is_null() {
                let name = CString::new("IsSecureEventInputEnabled").expect("static");
                let sym = libc::dlsym(self_handle, name.as_ptr());
                if !sym.is_null() {
                    let f: FnTy = std::mem::transmute::<*mut std::ffi::c_void, FnTy>(sym);
                    return Some(f());
                }
            }
            None
        }
    }

    // -- Window-server session lock state (actual, not just loginwindow) --
    //
    // `CGSessionCopyCurrentDictionary` rides the maintained
    // `objc2-core-graphics` `CGSession` binding (no hand declaration, no new
    // `unsafe` beyond the single cast below): a plain C call that is
    // read-only, touches no AppKit, and runs on no runloop, so it is callable
    // from any thread — the tap owner, the per-app AX owners, and the main
    // thread all read it live. Same class as Hammerspoon's
    // `hs.caffeinate.sessionProperties`, which calls it from a Lua C-function
    // context (hammerspoon `extensions/caffeinate/libcaffeinate.m`).
    // CGSession.h uses different literal spellings for these two macros:
    // `kCGSessionLoginDoneKey` → `"kCGSessionLoginDoneKey"`, and
    // `kCGSessionOnConsoleKey` → `"kCGSSessionOnConsoleKey"`.
    // The `CGSSessionScreenIsLocked` boolean
    // marker is undocumented window-server state (no surveyed local checkout
    // names it; typed session-dict marker reads have skhd precedent —
    // `skhd.c` `secure_keyboard_entry_process_info` reads
    // `kCGSSessionSecureInputPID` from the session dictionary): it is read
    // tier2-style with fail-closed typing (absent is normally unlocked, a
    // wrong-typed marker is unknown), and login/console/frontmost gates stay
    // regardless. A NULL dictionary (not running inside a Quartz GUI session)
    // or any missing documented leg is `Unknown` — fail closed, never guessed
    // unlocked.

    /// Live window-server session legs plus the lock verdict. Read-only C
    /// call, callable from any thread (see the note above). Booleans only.
    pub fn session_state() -> SessionState {
        use objc2_core_foundation::{CFBoolean, CFDictionary, CFString, CFType};
        let raw = objc2_core_graphics::CGSessionCopyCurrentDictionary();
        let Some(raw) = raw else {
            return SessionState::unknown();
        };
        // SAFETY: the window-server session dictionary has string keys
        // (same cast as glide `src/sys/session.rs` `current_session_dict`).
        let dict: CFRetained<CFDictionary<CFString, CFType>> =
            unsafe { CFRetained::cast_unchecked(raw) };
        let flag = |key: &'static str| {
            dict.get(&CFString::from_static_str(key))
                .and_then(|value| value.downcast::<CFBoolean>().ok())
                .map(|boolean| boolean.as_bool())
        };
        let login_done = flag("kCGSessionLoginDoneKey");
        let on_console = flag("kCGSSessionOnConsoleKey");
        // Undocumented screen-lock marker: absence is normally unlocked
        // (proceeds under the other legs); presence must be boolean —
        // anything else is malformed (unknown, never guessed).
        let screen_lock = match dict.get(&CFString::from_static_str("CGSSessionScreenIsLocked")) {
            None => ScreenLockRead::Absent,
            Some(value) => match value.downcast::<CFBoolean>() {
                Ok(boolean) => {
                    if boolean.as_bool() {
                        ScreenLockRead::Locked
                    } else {
                        ScreenLockRead::Unlocked
                    }
                }
                Err(_) => ScreenLockRead::Malformed,
            },
        };
        SessionState {
            login_done,
            on_console,
            screen_lock,
            lock: lock_from_session_legs(login_done, on_console, screen_lock),
        }
    }

    /// This process's own bundle identifier via the maintained
    /// `objc2-foundation` `NSBundle` binding. `None` for unbundled
    /// (direct-spawn) processes. The owned helper calls this on its main
    /// thread to select regular activation when running inside the signed
    /// helper `.app`; every other module treats the value as an opaque ID.
    /// No titles, no content.
    pub fn own_bundle_id() -> Option<String> {
        use objc2_foundation::NSBundle;
        NSBundle::mainBundle()
            .bundleIdentifier()
            .map(|id| id.to_string())
    }

    // -- Dynamic SkyLight reads (private symbols; missing => Err) --

    const SKYLIGHT: &[u8] = b"/System/Library/PrivateFrameworks/SkyLight.framework/SkyLight\0";

    struct SlsTable {
        connection: unsafe extern "C" fn() -> i32,
        copy_spaces: unsafe extern "C" fn(i32) -> RawRef,
        copy_displays: unsafe extern "C" fn(i32) -> RawRef,
        current_space: unsafe extern "C" fn(i32, RawConstRef) -> u64,
    }

    static SLS_TABLE: OnceLock<Option<SlsTable>> = OnceLock::new();

    fn sls_table() -> Option<&'static SlsTable> {
        SLS_TABLE
            .get_or_init(|| {
                // SAFETY: every symbol null-checked; signatures match the
                // reference declarations (`int SLSMainConnectionID(void)`,
                // `CFArrayRef SLSCopyManagedDisplaySpaces(int)`,
                // `CFArrayRef SLSCopyManagedDisplays(int)`,
                // `uint64_t SLSManagedDisplayGetCurrentSpace(int, CFStringRef)`).
                // Returned arrays are retained and wrapped by the caller by
                // copy-rule contract (top-level kind not rechecked).
                unsafe {
                    let handle = libc::dlopen(SKYLIGHT.as_ptr().cast(), 0x1);
                    if handle.is_null() {
                        return None;
                    }
                    let sym = |name: &str| {
                        let cname = CString::new(name).expect("static");
                        libc::dlsym(handle, cname.as_ptr())
                    };
                    let connection = sym("SLSMainConnectionID");
                    let copy_spaces = sym("SLSCopyManagedDisplaySpaces");
                    let copy_displays = sym("SLSCopyManagedDisplays");
                    let current_space = sym("SLSManagedDisplayGetCurrentSpace");
                    if connection.is_null()
                        || copy_spaces.is_null()
                        || copy_displays.is_null()
                        || current_space.is_null()
                    {
                        return None;
                    }
                    Some(SlsTable {
                        connection: std::mem::transmute::<
                            *mut std::ffi::c_void,
                            unsafe extern "C" fn() -> i32,
                        >(connection),
                        copy_spaces: std::mem::transmute::<
                            *mut std::ffi::c_void,
                            unsafe extern "C" fn(i32) -> RawRef,
                        >(copy_spaces),
                        copy_displays: std::mem::transmute::<
                            *mut std::ffi::c_void,
                            unsafe extern "C" fn(i32) -> RawRef,
                        >(copy_displays),
                        current_space: std::mem::transmute::<
                            *mut std::ffi::c_void,
                            unsafe extern "C" fn(i32, RawConstRef) -> u64,
                        >(current_space),
                    })
                }
            })
            .as_ref()
    }

    pub fn sls_connection_available() -> bool {
        sls_table().is_some()
    }

    pub fn sls_main_connection_id() -> Option<i32> {
        let table = sls_table()?;
        // SAFETY: resolved non-null symbol, no args.
        Some(unsafe { (table.connection)() })
    }

    // -- Scoped SLS relative-order writes (private SPI; missing => Err) --
    //
    // Signatures pinned against local reference checkouts (no Dock injection,
    // no scripting addition, SIP left on — this connection orders only its
    // OWN windows relative to a foreign target, the JankyBorders shape):
    // - yabai `src/misc/extern.h:33`:
    //   `extern CGError SLSOrderWindow(int cid, uint32_t wid, int mode,
    //   uint32_t rel_wid);` with raise `mode=1` / lower `mode=-1`
    //   (`src/message.c` window-raise/window-lower commands).
    // - JankyBorders `src/misc/extern.h:43,48,52` plus `src/border.c`
    //   `border_update_internal`: `SLSTransactionCreate(int cid)`,
    //   `SLSTransactionOrderWindow(CFTypeRef, uint32_t, int, uint32_t)` with
    //   `BORDER_ORDER_BELOW -1` (`src/border.h`), `SLSTransactionCommit
    //   (CFTypeRef, int)` with `0`, transaction released after commit.
    // Both entry points order the CALLER's window; ordering a foreign window
    // outright (the scripting-addition route) is never attempted here.

    /// Relative-order mode for both SLS order entry points: `-1` below the
    /// relative target (JankyBorders `BORDER_ORDER_BELOW`, yabai lower).
    /// The above mode (`1`) is deliberately not exposed: this fixture only
    /// ever places its own carrier below foreign members.
    pub const SLS_ORDER_BELOW: i32 = -1;

    struct SlsOrderTable {
        order_window: unsafe extern "C" fn(i32, u32, i32, u32) -> i32,
    }

    static SLS_ORDER_TABLE: OnceLock<Option<SlsOrderTable>> = OnceLock::new();

    fn sls_order_table() -> Option<&'static SlsOrderTable> {
        SLS_ORDER_TABLE
            .get_or_init(|| {
                // SAFETY: symbol null-checked before transmuting to the exact
                // yabai-pinned signature above; missing fails closed.
                unsafe {
                    let handle = libc::dlopen(SKYLIGHT.as_ptr().cast(), 0x1);
                    if handle.is_null() {
                        return None;
                    }
                    let name = CString::new("SLSOrderWindow").expect("static");
                    let sym = libc::dlsym(handle, name.as_ptr());
                    if sym.is_null() {
                        return None;
                    }
                    Some(SlsOrderTable {
                        order_window: std::mem::transmute::<
                            *mut std::ffi::c_void,
                            unsafe extern "C" fn(i32, u32, i32, u32) -> i32,
                        >(sym),
                    })
                }
            })
            .as_ref()
    }

    struct SlsOrderTxnTable {
        create: unsafe extern "C" fn(i32) -> RawRef,
        order: unsafe extern "C" fn(RawRef, u32, i32, u32) -> i32,
        commit: unsafe extern "C" fn(RawRef, i32) -> i32,
    }

    static SLS_ORDER_TXN_TABLE: OnceLock<Option<SlsOrderTxnTable>> = OnceLock::new();

    fn sls_order_txn_table() -> Option<&'static SlsOrderTxnTable> {
        SLS_ORDER_TXN_TABLE
            .get_or_init(|| {
                // SAFETY: every symbol null-checked before transmuting to the
                // exact JankyBorders-pinned signatures above; any missing
                // symbol fails the table closed.
                unsafe {
                    let handle = libc::dlopen(SKYLIGHT.as_ptr().cast(), 0x1);
                    if handle.is_null() {
                        return None;
                    }
                    let sym = |name: &str| {
                        let cname = CString::new(name).expect("static");
                        libc::dlsym(handle, cname.as_ptr())
                    };
                    let create = sym("SLSTransactionCreate");
                    let order = sym("SLSTransactionOrderWindow");
                    let commit = sym("SLSTransactionCommit");
                    if create.is_null() || order.is_null() || commit.is_null() {
                        return None;
                    }
                    Some(SlsOrderTxnTable {
                        create: std::mem::transmute::<
                            *mut std::ffi::c_void,
                            unsafe extern "C" fn(i32) -> RawRef,
                        >(create),
                        order: std::mem::transmute::<
                            *mut std::ffi::c_void,
                            unsafe extern "C" fn(RawRef, u32, i32, u32) -> i32,
                        >(order),
                        commit: std::mem::transmute::<
                            *mut std::ffi::c_void,
                            unsafe extern "C" fn(RawRef, i32) -> i32,
                        >(commit),
                    })
                }
            })
            .as_ref()
    }

    /// Whether the direct SLS relative-order symbol resolved. Read-only
    /// lookup, no order call.
    pub fn sls_order_available() -> bool {
        sls_order_table().is_some()
    }

    /// Whether the full SLS order-transaction trio resolved. Read-only
    /// lookup, no order call.
    pub fn sls_order_txn_available() -> bool {
        sls_order_txn_table().is_some()
    }

    /// Order one OWN window (`carrier_wid`, e.g. the AppKit carrier) below a
    /// foreign target window via direct `SLSOrderWindow`. `Ok` carries the raw
    /// `CGError` (0 = accepted — never proof; the caller must read back the
    /// global CG order); `Err` is unavailable/refused-before-call, never a
    /// guessed placement. Zero or self-relative targets refuse.
    pub fn sls_order_below(carrier_wid: u32, target_wid: u32) -> Result<i32, String> {
        if carrier_wid == 0 || target_wid == 0 {
            return Err("SLS order needs nonzero carrier and target window IDs".to_owned());
        }
        if carrier_wid == target_wid {
            return Err("SLS order refuses a self-relative target".to_owned());
        }
        let table = sls_order_table().ok_or_else(|| "SLSOrderWindow unavailable".to_owned())?;
        let cid =
            sls_main_connection_id().ok_or_else(|| "SLS connection unavailable".to_owned())?;
        // SAFETY: resolved non-null symbol with the pinned signature; live
        // connection ID; plain integer window IDs; status recorded, never
        // treated as placement proof.
        let status = unsafe { (table.order_window)(cid, carrier_wid, SLS_ORDER_BELOW, target_wid) };
        Ok(status)
    }

    /// Order one OWN window below a foreign target via the JankyBorders
    /// transaction shape (create, order below, commit, release). Same
    /// `Ok(status)` / `Err` contract as [`sls_order_below`]; a null
    /// transaction is `Err`, never retried blindly.
    pub fn sls_order_below_txn(carrier_wid: u32, target_wid: u32) -> Result<i32, String> {
        if carrier_wid == 0 || target_wid == 0 {
            return Err("SLS order needs nonzero carrier and target window IDs".to_owned());
        }
        if carrier_wid == target_wid {
            return Err("SLS order refuses a self-relative target".to_owned());
        }
        let table =
            sls_order_txn_table().ok_or_else(|| "SLS order transaction unavailable".to_owned())?;
        let cid =
            sls_main_connection_id().ok_or_else(|| "SLS connection unavailable".to_owned())?;
        // SAFETY: resolved non-null create symbol; the cid is live; a null
        // result returns `Err` with no use of the value. Copy rule: success
        // yields a +1 retained transaction, owned exactly once below (the
        // JankyBorders release pairing).
        let raw = unsafe { (table.create)(cid) };
        if raw.is_null() {
            return Err("SLSTransactionCreate returned null".to_owned());
        }
        let txn: CFRetained<CFType> =
            unsafe { CFRetained::from_raw(NonNull::new(raw as *mut CFType).expect("non-null")) };
        let txn_ptr = CFRetained::as_ptr(&txn).as_ptr() as RawRef;
        // SAFETY: live retained transaction borrowed across both calls (it
        // outlives them; the callee does not consume it); plain integer args;
        // statuses recorded, never treated as placement proof.
        let order_status =
            unsafe { (table.order)(txn_ptr, carrier_wid, SLS_ORDER_BELOW, target_wid) };
        if order_status != 0 {
            return Ok(order_status);
        }
        let commit_status = unsafe { (table.commit)(txn_ptr, 0) };
        Ok(commit_status)
    }

    /// WindowServer input hit-test, matching yabai's unfiltered
    /// `window_manager_find_window_at_point` call. No rectangle/stack guess.
    /// Resolve separately so an absent optional diagnostic cannot disable reads.
    pub fn sls_window_at_point(x: f64, y: f64) -> Result<u32, String> {
        if !x.is_finite() || !y.is_finite() {
            return Err("input hit-test needs finite coordinates".to_owned());
        }
        type Find = unsafe extern "C" fn(
            i32,
            u32,
            i32,
            i32,
            *const objc2_core_foundation::CGPoint,
            *mut objc2_core_foundation::CGPoint,
            *mut u32,
            *mut i32,
        ) -> i32;
        static FIND: OnceLock<Option<Find>> = OnceLock::new();
        let find = FIND
            .get_or_init(|| {
                // SAFETY: fixed framework/symbol and yabai's pinned signature;
                // null checked, handle retained for the function's lifetime.
                unsafe {
                    let h = libc::dlopen(SKYLIGHT.as_ptr().cast(), 0x1);
                    if h.is_null() {
                        return None;
                    }
                    let s = libc::dlsym(h, c"SLSFindWindowAndOwner".as_ptr());
                    if s.is_null() {
                        return None;
                    }
                    Some(std::mem::transmute::<*mut std::ffi::c_void, Find>(s))
                }
            })
            .ok_or("SLSFindWindowAndOwner unavailable")?;
        let cid = sls_main_connection_id().ok_or("SLS connection unavailable")?;
        let point = objc2_core_foundation::CGPoint { x, y };
        let mut local = objc2_core_foundation::CGPoint { x: 0.0, y: 0.0 };
        let mut wid = 0;
        let mut owner = 0;
        // SAFETY: live stack in/out values; resolved signature; status gates read.
        let status = unsafe { find(cid, 0, 1, 0, &point, &mut local, &mut wid, &mut owner) };
        if status != 0 || wid == 0 {
            Err(format!("SLSFindWindowAndOwner status {status}, wid {wid}"))
        } else {
            Ok(wid)
        }
    }

    const MAX_DISPLAYS: usize = 64;
    const MAX_SPACES_PER_DISPLAY: usize = 256;
    const MAX_MEMBERSHIP_WINDOWS: usize = 16;

    /// Read-only managed display/Space/current read. IDs and counts only;
    /// no names, no window content. Every container null-checked; nested
    /// container kinds verified via `downcast_ref` before typed use. The two
    /// top-level SLS arrays are wrapped by copy-rule contract (kind not
    /// rechecked); UUID strings and Space IDs come from checked per-element
    /// downcasts.
    pub fn sls_display_spaces() -> Result<Vec<SlsDisplay>, String> {
        let table = sls_table().ok_or_else(|| "SLS symbols unavailable".to_owned())?;
        // SAFETY: resolved symbols; retained top-level results are wrapped
        // as `CFType` and checked-downcast to `CFArray` before any typed
        // view; elements are indexed within `len().min(...)` (no unbounded
        // materialization); nested container kinds verified below before
        // typed use; strings via `to_string`.
        unsafe {
            use objc2_core_foundation::CFDictionary as CFDictUntyped;
            let cid = (table.connection)();
            let spaces_raw = (table.copy_spaces)(cid);
            if spaces_raw.is_null() {
                return Err("SLSCopyManagedDisplaySpaces returned null".to_owned());
            }
            let spaces_top: CFRetained<CFType> =
                CFRetained::from_raw(NonNull::new(spaces_raw as *mut CFType).expect("non-null"));
            let spaces_untyped: CFRetained<CFArray> = spaces_top.downcast().map_err(|_| {
                "SLSCopyManagedDisplaySpaces returned a non-array top-level container".to_owned()
            })?;
            // SAFETY: top-level kind verified by the downcast above; viewed
            // as `CFArray<CFType>` (layouts identical; all elements CFTypes).
            let spaces_array: CFRetained<CFArray<CFType>> =
                CFRetained::cast_unchecked(spaces_untyped);
            let displays_raw = (table.copy_displays)(cid);
            let display_uuids: Vec<Option<String>> = if displays_raw.is_null() {
                Vec::new()
            } else {
                let displays_top: CFRetained<CFType> = CFRetained::from_raw(
                    NonNull::new(displays_raw as *mut CFType).expect("non-null"),
                );
                let displays_untyped: CFRetained<CFArray> =
                    displays_top.downcast().map_err(|_| {
                        "SLSCopyManagedDisplays returned a non-array top-level container".to_owned()
                    })?;
                // SAFETY: top-level kind verified; managed-display entries
                // are CFStrings per SkyLight copy-rule contract, checked per
                // element below.
                let displays_array: CFRetained<CFArray<CFType>> =
                    CFRetained::cast_unchecked(displays_untyped);
                let mut uuids = Vec::new();
                for i in 0..displays_array.len().min(MAX_DISPLAYS) {
                    uuids.push(
                        displays_array
                            .get(i)
                            .and_then(|item| item.downcast::<CFString>().ok())
                            .map(|s| s.to_string()),
                    );
                }
                uuids
            };
            let spaces_key = CFString::from_str("Spaces");
            let id_key = CFString::from_str("id64");
            let mut out = Vec::new();
            for index in 0..spaces_array.len().min(MAX_DISPLAYS) {
                let display_item = match spaces_array.get(index) {
                    Some(item) => item,
                    None => continue,
                };
                let mut entry = SlsDisplay {
                    uuid: display_uuids.get(index).cloned().flatten(),
                    spaces: Vec::new(),
                    current: None,
                };
                // Verify dictionary kind untyped, then view typed via a
                // retained clone (owner stays alive; no borrowed raw view).
                if display_item.downcast_ref::<CFDictUntyped>().is_some() {
                    // SAFETY: kind verified above; SLS display entries map
                    // `CFString` keys to `CFType` values; layouts identical.
                    let display_dict: CFRetained<CFDictionary<CFString, CFType>> =
                        CFRetained::cast_unchecked(display_item.clone());
                    if let Some(spaces_val) = display_dict.get(&spaces_key)
                        && spaces_val.downcast_ref::<CFArray>().is_some()
                    {
                        // SAFETY: kind verified; space list holds
                        // dictionaries (each a CFType).
                        let spaces_list: CFRetained<CFArray<CFType>> =
                            CFRetained::cast_unchecked(spaces_val.clone());
                        for j in 0..spaces_list.len().min(MAX_SPACES_PER_DISPLAY) {
                            let space_item = match spaces_list.get(j) {
                                Some(item) => item,
                                None => continue,
                            };
                            if space_item.downcast_ref::<CFDictUntyped>().is_some() {
                                // SAFETY: kind verified; space entries map
                                // `CFString` keys to `CFType` values.
                                let space_dict: CFRetained<CFDictionary<CFString, CFType>> =
                                    CFRetained::cast_unchecked(space_item.clone());
                                if let Some(sid_val) = space_dict.get(&id_key)
                                    && let Ok(num) = sid_val.downcast::<CFNumber>()
                                    && let Some(sid) = num.as_i64()
                                    && sid >= 0
                                {
                                    entry.spaces.push(sid as u64);
                                }
                            }
                        }
                    }
                }
                if let Some(uuid) = entry.uuid.clone() {
                    let uuid_cf = CFString::from_str(&uuid);
                    let uuid_ptr = CFRetained::as_ptr(&uuid_cf).as_ptr() as *const std::ffi::c_void;
                    entry.current = Some((table.current_space)(cid, uuid_ptr));
                }
                out.push(entry);
            }
            Ok(out)
        }
    }

    // -- Read-only per-window Space membership (pinned yabai signature) --
    //
    // Signature pinned against yabai `src/misc/extern.h`:
    //   `CFArrayRef SLSCopySpacesForWindows(int cid, int selector,
    //   CFArrayRef window_list);`
    // Call shape pinned against yabai `src/window.c` (`window_space_list`):
    // selector `0x7`, `window_list` a CFArray of CFNumber/SInt32 window IDs,
    // returning a CFArray of CFNumber Space IDs (NULL on failure, in which
    // case yabai falls back to the window's display Space). Read-only: no
    // SLS write symbol is resolved or called anywhere in this module.
    // Source: https://github.com/asmvik/yabai/blob/dd845723416f5fe92af49fad5ebab00369e07edd/src/misc/extern.h#L22-L22
    // and https://github.com/asmvik/yabai/blob/dd845723416f5fe92af49fad5ebab00369e07edd/src/window.c#L89-L111
    // (live behavior still UNVERIFIED on a Mac — a
    // missing symbol or null result is `Err`, never guessed data).

    const SLS_SPACES_SELECTOR: i32 = 0x7;

    struct SlsMembership {
        copy_spaces_for_windows: unsafe extern "C" fn(i32, i32, RawConstRef) -> RawRef,
    }

    static SLS_MEMBERSHIP: OnceLock<Option<SlsMembership>> = OnceLock::new();

    fn sls_membership() -> Option<&'static SlsMembership> {
        SLS_MEMBERSHIP
            .get_or_init(|| {
                // SAFETY: symbol null-checked; signature matches the pinned
                // yabai declaration above. Returned array is retained and
                // wrapped by the caller by copy-rule contract.
                unsafe {
                    let handle = libc::dlopen(SKYLIGHT.as_ptr().cast(), 0x1);
                    if handle.is_null() {
                        return None;
                    }
                    let cname = CString::new("SLSCopySpacesForWindows").expect("static");
                    let sym = libc::dlsym(handle, cname.as_ptr());
                    if sym.is_null() {
                        return None;
                    }
                    Some(SlsMembership {
                        copy_spaces_for_windows: std::mem::transmute::<
                            *mut std::ffi::c_void,
                            unsafe extern "C" fn(i32, i32, RawConstRef) -> RawRef,
                        >(sym),
                    })
                }
            })
            .as_ref()
    }

    /// Read-only Space membership for up to [`MAX_MEMBERSHIP_WINDOWS`]
    /// window IDs. Returns the Space IDs owning those windows (IDs only).
    /// Missing symbols, null results, or malformed containers are `Err`
    /// with the cause named — never fabricated membership.
    pub fn sls_spaces_for_windows(wids: &[u32]) -> Result<Vec<u64>, String> {
        if wids.is_empty() || wids.len() > MAX_MEMBERSHIP_WINDOWS {
            return Err(format!(
                "window count out of bound 1..={MAX_MEMBERSHIP_WINDOWS}"
            ));
        }
        let table = sls_table().ok_or_else(|| "SLS symbols unavailable".to_owned())?;
        let membership =
            sls_membership().ok_or_else(|| "SLSCopySpacesForWindows unavailable".to_owned())?;
        // SAFETY: window list built with the maintained `CFNumber`/`CFArray`
        // wrappers; the private call receives a live pointer; the retained
        // top-level result is wrapped as `CFType` and checked-downcast to
        // `CFArray` before any typed view; elements are indexed within
        // `len().min(...)` (no unbounded materialization); Space IDs come
        // from checked per-element downcasts below.
        unsafe {
            let cid = (table.connection)();
            let numbers: Vec<CFRetained<CFNumber>> = wids
                .iter()
                .map(|wid| CFNumber::new_i32(*wid as i32))
                .collect();
            let window_list: CFRetained<CFArray<CFNumber>> =
                CFArray::from_retained_objects(&numbers);
            let list_ptr = CFRetained::as_ptr(&window_list).as_ptr() as *const std::ffi::c_void;
            let spaces_raw =
                (membership.copy_spaces_for_windows)(cid, SLS_SPACES_SELECTOR, list_ptr);
            if spaces_raw.is_null() {
                return Err("SLSCopySpacesForWindows returned null".to_owned());
            }
            let spaces_top: CFRetained<CFType> =
                CFRetained::from_raw(NonNull::new(spaces_raw as *mut CFType).expect("non-null"));
            let spaces_untyped: CFRetained<CFArray> = spaces_top.downcast().map_err(|_| {
                "SLSCopySpacesForWindows returned a non-array top-level container".to_owned()
            })?;
            // SAFETY: top-level kind verified by the downcast above; viewed
            // as `CFArray<CFType>` (layouts identical; all elements CFTypes).
            let spaces: CFRetained<CFArray<CFType>> = CFRetained::cast_unchecked(spaces_untyped);
            let mut out = Vec::new();
            for i in 0..spaces.len().min(MAX_SPACES_PER_DISPLAY) {
                if let Some(item) = spaces.get(i)
                    && let Ok(num) = item.downcast::<CFNumber>()
                    && let Some(sid) = num.as_i64()
                    && sid >= 0
                {
                    out.push(sid as u64);
                }
            }
            Ok(out)
        }
    }

    /// Read-only Space membership for exactly one window ID. Single-element
    /// call over [`sls_spaces_for_windows`]: this matches the pinned yabai
    /// usage (`window_space_list` in `src/window.c` queries one window and
    /// reads the flat Space list), so per-window membership never depends
    /// on the undocumented multi-window result structure. A total SLS
    /// failure is `Err` (nothing publishable as scoped); callers treat an
    /// empty list as unknown home (omit, never destroy).
    /// Source: https://github.com/asmvik/yabai/blob/dd845723416f5fe92af49fad5ebab00369e07edd/src/window.c
    pub fn sls_spaces_for_window(wid: u32) -> Result<Vec<u64>, String> {
        if wid == 0 {
            return Err("refusing window id 0".to_owned());
        }
        sls_spaces_for_windows(std::slice::from_ref(&wid))
    }

    // -- Read-only Space type (`SLSSpaceGetType`, pinned yabai signature) --
    //
    // Signature pinned against yabai `src/misc/extern.h`:
    //   `extern int SLSSpaceGetType(int cid, uint64_t sid);`
    // Type ids pinned against yabai `src/space.c` (`space_is_user` 0,
    // `space_is_fullscreen` 4, `space_is_system` 2). Read-only: gates the
    // Tier-2 move/restore target and preimage to user Spaces (no proven
    // restore out of fullscreen/system Spaces).
    // Source: https://github.com/asmvik/yabai/blob/dd845723416f5fe92af49fad5ebab00369e07edd/src/misc/extern.h#L56-L56
    // and https://github.com/asmvik/yabai/blob/dd845723416f5fe92af49fad5ebab00369e07edd/src/space.c#L88-L101
    // (live behavior still UNVERIFIED on a Mac — a missing symbol is `Err`,
    // never a guessed type).

    struct SlsSpaceTypeTable {
        get_type: unsafe extern "C" fn(i32, u64) -> i32,
    }

    static SLS_SPACE_TYPE_TABLE: OnceLock<Option<SlsSpaceTypeTable>> = OnceLock::new();

    fn sls_space_type_table() -> Option<&'static SlsSpaceTypeTable> {
        SLS_SPACE_TYPE_TABLE
            .get_or_init(|| {
                // SAFETY: symbol null-checked before transmuting to its
                // pinned yabai declaration; a missing symbol fails the table
                // closed, never guessed.
                unsafe {
                    let handle = libc::dlopen(SKYLIGHT.as_ptr().cast(), 0x1);
                    if handle.is_null() {
                        return None;
                    }
                    let cname = CString::new("SLSSpaceGetType").expect("static");
                    let sym = libc::dlsym(handle, cname.as_ptr());
                    if sym.is_null() {
                        return None;
                    }
                    Some(SlsSpaceTypeTable {
                        get_type: std::mem::transmute::<
                            *mut std::ffi::c_void,
                            unsafe extern "C" fn(i32, u64) -> i32,
                        >(sym),
                    })
                }
            })
            .as_ref()
    }

    /// Read-only Space type for one Space ID (see [`super::classify_space_type`]).
    /// Missing symbols are `Err` with the cause named — never a guessed type.
    pub fn sls_space_type(sid: u64) -> Result<super::SlsSpaceType, String> {
        let base = sls_table().ok_or_else(|| "SLS symbols unavailable".to_owned())?;
        let table =
            sls_space_type_table().ok_or_else(|| "SLSSpaceGetType unavailable".to_owned())?;
        // SAFETY: resolved non-null symbols; plain integer data; the return
        // value is classified by the pure mapper, never trusted raw.
        unsafe {
            Ok(super::classify_space_type((table.get_type)(
                (base.connection)(),
                sid,
            )))
        }
    }

    // -- Public CGWindowList identity (maintained `core-graphics` binding) --
    //
    // Owned helper window IDs come from `CGWindowListCopyWindowInfo` via the
    // maintained `core-graphics` 0.25.0 crate (pinned in Cargo.lock), never
    // from AX: no Accessibility consent and no AX dependency. The list uses
    // `kCGWindowListOptionAll` (not on-screen-only) so owned windows on
    // inactive Spaces still join; an on-screen-only snapshot cannot serve
    // hidden-membership reads. IDs, PIDs, layers, on-screen flags, bounds,
    // and the window title are surfaced — never owner names or content. The
    // owned helper's title carries its per-run nonce (see
    // [`crate::probe_target`]); a missing title fails closed at the live
    // nonce check, never guessed.

    /// Bounds in screen points (`kCGWindowBounds` X/Y/Width/Height).
    #[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
    pub struct CgBounds {
        pub x: f64,
        pub y: f64,
        pub w: f64,
        pub h: f64,
    }

    /// One CGWindowList entry: identity plus geometry plus window title.
    /// The title is identity only (the owned helper's nonce title); owner
    /// names are never surfaced.
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    pub struct CgWindow {
        pub wid: u32,
        pub pid: u32,
        pub layer: i32,
        pub onscreen: bool,
        pub bounds: CgBounds,
        /// `kCGWindowName` when the window server reports one; `None` when
        /// absent (e.g. untitled windows or withheld names). A missing owned
        /// title fails closed at the live nonce check.
        pub title: Option<String>,
    }

    /// Full window list via the maintained `core-graphics` binding, parsed
    /// with maintained `core-foundation` accessors. Bounded to
    /// [`crate::config::MAX_WINDOWS`]; entries missing a positive numeric ID
    /// or PID are skipped (never guessed); a null list is `Err`, never an
    /// empty claim.
    pub fn cg_window_list_all() -> Result<Vec<CgWindow>, String> {
        cg_window_list_inner(true)
    }

    /// Shared parser: `with_title == false` skips the `kCGWindowName` leg
    /// entirely (no title acquisition, not even transiently). Production
    /// callers keep the [`crate::config::MAX_WINDOWS`] truncation; the
    /// qualification-only complete variant below never truncates and
    /// counts every skipped entry instead.
    fn cg_window_list_inner(with_title: bool) -> Result<Vec<CgWindow>, String> {
        Ok(cg_window_list_inner_full(with_title, false)?.0)
    }

    /// Parser accounting for the complete inventory: the array's total
    /// entry count plus how many entries were skipped without a readable
    /// positive window ID and owner PID (unknown-owner rows a global
    /// absence proof must never silently drop).
    struct CgListStats {
        total: usize,
        skipped: usize,
    }

    fn cg_window_list_inner_full(
        with_title: bool,
        complete: bool,
    ) -> Result<(Vec<CgWindow>, CgListStats), String> {
        use core_foundation::array::CFArray;
        use core_foundation::base::TCFType;
        use core_foundation::boolean::CFBoolean;
        use core_foundation::dictionary::{CFDictionary, CFDictionaryRef};
        use core_foundation::number::{CFNumber, CFNumberRef};
        use core_foundation::string::CFString;
        use core_graphics::window as cgwin;

        let list: CFArray =
            cgwin::copy_window_info(cgwin::kCGWindowListOptionAll, cgwin::kCGNullWindowID)
                .ok_or_else(|| "CGWindowListCopyWindowInfo returned null".to_owned())?;
        let total = usize::try_from(list.len()).unwrap_or(usize::MAX);
        let mut skipped = 0_usize;
        // SAFETY: `kCGWindow*` are live framework constants;
        // `wrap_under_get_rule` borrows without ownership transfer; the list
        // outlives this call; numeric reads are gated by `to_*` results and
        // every raw pointer is null-checked before wrapping.
        unsafe {
            let key_number = CFString::wrap_under_get_rule(cgwin::kCGWindowNumber);
            let key_pid = CFString::wrap_under_get_rule(cgwin::kCGWindowOwnerPID);
            let key_layer = CFString::wrap_under_get_rule(cgwin::kCGWindowLayer);
            let key_onscreen = CFString::wrap_under_get_rule(cgwin::kCGWindowIsOnscreen);
            let key_bounds = CFString::wrap_under_get_rule(cgwin::kCGWindowBounds);
            let key_name = CFString::wrap_under_get_rule(cgwin::kCGWindowName);
            let raw_key = |key: &CFString| key.as_concrete_TypeRef() as *const std::ffi::c_void;
            let true_ref = CFBoolean::true_value().as_concrete_TypeRef() as *const std::ffi::c_void;
            let as_number =
                |dict: &CFDictionary, key: *const std::ffi::c_void| -> Option<CFNumber> {
                    let raw: *const std::ffi::c_void = *dict.find(key)?;
                    if raw.is_null() {
                        return None;
                    }
                    Some(CFNumber::wrap_under_get_rule(raw as CFNumberRef))
                };
            let bounds_of = |dict: &CFDictionary| -> Option<CgBounds> {
                let raw: *const std::ffi::c_void = *dict.find(raw_key(&key_bounds))?;
                if raw.is_null() {
                    return None;
                }
                let sub: CFDictionary = CFDictionary::wrap_under_get_rule(raw as CFDictionaryRef);
                let get = |name: &str| -> Option<f64> {
                    let k = CFString::new(name);
                    let r: *const std::ffi::c_void =
                        *sub.find(k.as_concrete_TypeRef() as *const std::ffi::c_void)?;
                    if r.is_null() {
                        return None;
                    }
                    CFNumber::wrap_under_get_rule(r as CFNumberRef).to_f64()
                };
                Some(CgBounds {
                    x: get("X")?,
                    y: get("Y")?,
                    w: get("Width")?,
                    h: get("Height")?,
                })
            };
            let mut out = Vec::new();
            for i in 0..list.len() {
                if !complete && out.len() >= crate::config::MAX_WINDOWS {
                    break;
                }
                let item = match list.get(i) {
                    Some(v) => v,
                    None => {
                        skipped += 1;
                        continue;
                    }
                };
                let dict_ref: *const std::ffi::c_void = *item;
                if dict_ref.is_null() {
                    skipped += 1;
                    continue;
                }
                let dict = CFDictionary::wrap_under_get_rule(dict_ref as CFDictionaryRef);
                let wid = as_number(&dict, raw_key(&key_number))
                    .and_then(|n| n.to_i64())
                    .filter(|v| *v > 0);
                let pid = as_number(&dict, raw_key(&key_pid))
                    .and_then(|n| n.to_i64())
                    .filter(|v| *v > 0);
                let (wid, pid) = match (wid, pid) {
                    (Some(w), Some(p)) => (w as u32, p as u32),
                    _ => {
                        skipped += 1;
                        continue;
                    }
                };
                if wid == 0 {
                    skipped += 1;
                    continue;
                }
                let layer = as_number(&dict, raw_key(&key_layer))
                    .and_then(|n| n.to_i32())
                    .unwrap_or(0);
                let onscreen = dict
                    .find(raw_key(&key_onscreen))
                    .map(|v| *v == true_ref)
                    .unwrap_or(false);
                let bounds = bounds_of(&dict).unwrap_or(CgBounds {
                    x: 0.0,
                    y: 0.0,
                    w: 0.0,
                    h: 0.0,
                });
                // Window title (`kCGWindowName`) when the window server
                // reports one; absent (nil/missing/non-string) is `None`,
                // never guessed. Only the owned helper's nonce title is
                // ever compared; foreign titles are opaque here. Skipped
                // entirely when `with_title` is false (no acquisition).
                let title = if with_title {
                    dict.find(raw_key(&key_name))
                        .and_then(|v| {
                            let raw = *v;
                            if raw.is_null() {
                                None
                            } else {
                                Some(CFString::wrap_under_get_rule(
                                    raw as core_foundation::string::CFStringRef,
                                ))
                            }
                        })
                        .map(|s| s.to_string())
                        .filter(|s| !s.is_empty())
                } else {
                    None
                };
                out.push(CgWindow {
                    wid,
                    pid,
                    layer,
                    onscreen,
                    bounds,
                    title,
                });
            }
            Ok((out, CgListStats { total, skipped }))
        }
    }

    // -- Bridged dispatcher via the loaded Mach-O symtab (pinned yabai shape) --
    //
    // yabai `src/yabai.c:149` binds the async bridged dispatcher with
    // `macho_find_symbol(<SkyLight>, "<mangled>")`
    // (`src/misc/macho_dlsym.h:55-80`): the symbol is internal (not
    // exported), so `dlsym` on the unmangled name misses it. The lookup below
    // mirrors yabai exactly: find the loaded SkyLight image via dyld, read
    // its `__LINKEDIT` plus `LC_SYMTAB` commands, and scan `nlist_64` for the
    // exact mangled name (`n_value + slide`). The cached address is called
    // only by the gated bridged probe dispatch below, never by diagnostics.
    // Handles are intentionally never closed (process-lifetime retention).

    mod dyld_raw {
        unsafe extern "C" {
            pub fn _dyld_image_count() -> u32;
            pub fn _dyld_get_image_name(image_index: u32) -> *const std::ffi::c_char;
            pub fn _dyld_get_image_header(image_index: u32) -> *const std::ffi::c_void;
            pub fn _dyld_get_image_vmaddr_slide(image_index: u32) -> isize;
        }
    }

    static BRIDGED_DISPATCHER: OnceLock<Option<usize>> = OnceLock::new();

    /// Non-null bridged-dispatcher address from the loaded Mach-O symtab, or
    /// `None` (image/symtab/symbol missing or malformed - fail closed, never
    /// guessed). Called only by the gated bridged dispatch below.
    fn bridged_dispatcher_address() -> Option<usize> {
        *BRIDGED_DISPATCHER.get_or_init(|| {
            // SAFETY: dyld getters only read loader state; derived lengths
            // are capped before copying into owned `Vec`s, which the safe
            // checked parser validates before any scan. The header extents
            // themselves are loader-trusted (see
            // `macho_find_bridged_dispatcher`); the resolved address is
            // returned as an integer and only called through the pinned
            // yabai signature in `sls_move_windows_bridged`.
            unsafe { macho_find_bridged_dispatcher() }
        })
    }

    /// Whether the internal bridged dispatcher resolved. Read-only lookup,
    /// no dispatcher call.
    fn bridged_dispatcher_present() -> bool {
        bridged_dispatcher_address().is_some()
    }

    // -- Destination front pin (yabai `send_window_to_space` follow shape) --
    //
    // Source pins (local checkouts, no web fetch):
    //   yabai `src/window_manager.c:2116`
    //   (`space_manager_move_window_to_space(dst_sid, window);` then
    //   `SLSSpaceSetFrontPSN(g_connection, dst_sid,
    //   window->application->psn);`) inside
    //   `window_manager_send_window_to_space` - the front pin lands
    //   immediately after the async move dispatch, never after a membership
    //   wait, and the gesture/view select follows it (same pair order in
    //   `src/event_loop.c:371,666`: front pin then
    //   `space_manager_focus_space_using_gesture`).
    //   yabai `src/misc/extern.h:55`:
    //   `extern CGError SLSSpaceSetFrontPSN(int cid, uint64_t sid,
    //   ProcessSerialNumber psn);` - the PSN travels BY VALUE (Carbon
    //   8-byte `ProcessSerialNumber`, our existing `#[repr(C)] SlpsPsn`),
    //   never by pointer (unlike the SLPS front pointer shape above). The
    //   PSN comes from the existing `GetProcessForPID` mapping
    //   (`slps_psn_for_pid`); no new PID source is introduced. `Ok` means
    //   dispatched, never effected - the caller still reads back exact
    //   membership/current/focus.

    struct SlsSpaceFrontTable {
        set_front_psn: unsafe extern "C" fn(i32, u64, SlpsPsn) -> i32,
    }

    static SLS_SPACE_FRONT_TABLE: OnceLock<Option<SlsSpaceFrontTable>> = OnceLock::new();

    fn sls_space_front_table() -> Option<&'static SlsSpaceFrontTable> {
        SLS_SPACE_FRONT_TABLE
            .get_or_init(|| {
                // SAFETY: symbol null-checked before transmuting to the exact
                // yabai-pinned `SLSSpaceSetFrontPSN` signature above (by-value
                // PSN); missing fails closed.
                unsafe {
                    let handle = libc::dlopen(SKYLIGHT.as_ptr().cast(), 0x1);
                    if handle.is_null() {
                        return None;
                    }
                    let name = CString::new("SLSSpaceSetFrontPSN").expect("static");
                    let sym = libc::dlsym(handle, name.as_ptr());
                    if sym.is_null() {
                        return None;
                    }
                    Some(SlsSpaceFrontTable {
                        set_front_psn: std::mem::transmute::<
                            *mut std::ffi::c_void,
                            unsafe extern "C" fn(i32, u64, SlpsPsn) -> i32,
                        >(sym),
                    })
                }
            })
            .as_ref()
    }

    /// Whether `SLSSpaceSetFrontPSN` resolved. Read-only lookup, no call.
    pub fn sls_space_front_available() -> bool {
        sls_space_front_table().is_some()
    }

    /// Pin the destination Space's front process to `psn` (by value).
    /// `Ok` means dispatched (CGError 0), never effected - the caller must
    /// read back exact membership/current/focus. Nonzero status is `Err`.
    pub fn sls_space_set_front_psn(sid: u64, psn: SlpsPsn) -> Result<(), i32> {
        let table = sls_space_front_table().ok_or(-25200)?;
        let cid = sls_main_connection_id().ok_or(-25200)?;
        // SAFETY: resolved non-null symbol with the pinned by-value-PSN
        // signature; the connection ID and SID are plain data; the `SlpsPsn`
        // argument is a caller-owned 8-byte copy (no borrow escapes the
        // call); status is the only effect read.
        let status = unsafe { (table.set_front_psn)(cid, sid, psn) };
        if status == 0 { Ok(()) } else { Err(status) }
    }

    /// Pinned ObjC operation selector (yabai `src/space_manager.c:670,691`):
    /// `initWithWindows:spaceID:`. Presence is resolved read-only through the
    /// maintained `objc2` runtime and reported in availability; dispatch
    /// resolves it again at the call site.
    fn bridged_operation_selector() -> objc2::runtime::Sel {
        objc2::runtime::Sel::register(c"initWithWindows:spaceID:")
    }

    /// Whether the operation class answers the pinned init selector. Read-only
    /// (no instance created); `false` when the class itself is absent.
    fn bridged_selector_present() -> bool {
        static PRESENT: OnceLock<bool> = OnceLock::new();
        *PRESENT.get_or_init(|| {
            let Some(cls) =
                objc2::runtime::AnyClass::get(c"SLSBridgedMoveWindowsToManagedSpaceOperation")
            else {
                return false;
            };
            cls.instance_method(bridged_operation_selector()).is_some()
        })
    }

    /// Bounded NUL-terminated comparison of one dyld image name against the
    /// pinned SkyLight path: at most `MACHO_MAX_IMAGE_NAME_LEN` bytes are
    /// read, and an unterminated name never matches.
    unsafe fn dyld_image_name_matches(name: *const std::ffi::c_char, want: &[u8]) -> bool {
        // SAFETY: caller guarantees a live dyld image-name pointer; reads
        // stop at the first NUL or the cap, whichever comes first.
        unsafe {
            let mut len = 0usize;
            while len < super::MACHO_MAX_IMAGE_NAME_LEN {
                if *name.cast::<u8>().add(len) == 0 {
                    break;
                }
                len += 1;
            }
            if len >= super::MACHO_MAX_IMAGE_NAME_LEN {
                return false;
            }
            std::slice::from_raw_parts(name.cast::<u8>(), len) == want
        }
    }

    unsafe fn macho_find_bridged_dispatcher() -> Option<usize> {
        // SAFETY: the dyld header pointer and the load-command extents it
        // describes are loader-trusted (dyld mapped the image; the mapping
        // itself is not re-proved here). Derived lengths are capped before
        // copying into owned `Vec`s and all offsets use checked arithmetic;
        // the copied content is then validated by the checked parser
        // (malformed content fails closed) and the string table is only
        // read through the containment-checked scan window.
        unsafe {
            use dyld_raw::{
                _dyld_get_image_header, _dyld_get_image_name, _dyld_get_image_vmaddr_slide,
                _dyld_image_count,
            };
            let count = _dyld_image_count().min(super::MACHO_MAX_IMAGES);
            for index in 0..count {
                let name = _dyld_get_image_name(index);
                if name.is_null() || !dyld_image_name_matches(name, super::BRIDGED_SKYLIGHT_IMAGE) {
                    continue;
                }
                let header = _dyld_get_image_header(index).cast::<u8>();
                if header.is_null() {
                    return None;
                }
                let slide = u64::try_from(_dyld_get_image_vmaddr_slide(index)).ok()?;
                let mut hdr = [0u8; super::MACHO_HEADER_LEN];
                std::ptr::copy_nonoverlapping(header, hdr.as_mut_ptr(), hdr.len());
                let view = super::macho_header_view(&hdr)?;
                let mut loads = vec![0u8; view.sizeofcmds as usize];
                std::ptr::copy_nonoverlapping(
                    header.add(super::MACHO_HEADER_LEN),
                    loads.as_mut_ptr(),
                    loads.len(),
                );
                let params = super::macho_symtab_params(&loads, view.ncmds)?;
                if params.nsyms == 0 || params.strsize == 0 {
                    return None;
                }
                let base = params
                    .linkedit_vmaddr
                    .checked_sub(params.linkedit_fileoff)?;
                let sym_addr = base
                    .checked_add(u64::from(params.symoff))?
                    .checked_add(slide)?;
                let str_addr = base
                    .checked_add(u64::from(params.stroff))?
                    .checked_add(slide)?;
                let sym_len = (params.nsyms as usize).checked_mul(16)?;
                let mut sym_bytes = vec![0u8; sym_len];
                std::ptr::copy_nonoverlapping(
                    sym_addr as *const u8,
                    sym_bytes.as_mut_ptr(),
                    sym_len,
                );
                // The string table stays mapped (never copied): the scan below
                // copies at most target-length bytes per entry, each
                // range-checked against the containment-checked `strsize`.
                // SAFETY: `str_addr` is inside the loaded `__LINKEDIT` mapping
                // by the containment check in `macho_symtab_params` (both
                // tables sit in the `__LINKEDIT` file range) plus the live
                // slide, so the full `[str_addr, str_addr + strsize)` window
                // stays mapped for this call; the scan never reads outside it.
                let addr = super::macho_scan_symtab(
                    &sym_bytes,
                    str_addr as *const u8,
                    u64::from(params.strsize),
                    slide,
                    super::BRIDGED_DISPATCHER_SYMBOL,
                )?;
                return Some(addr as usize);
            }
            None
        }
    }

    // -- Tier-2 Space-move writes (direct + gated bridged; SA and compat DISABLED) --
    //
    // Route determination pinned against yabai `src/space_manager.c`:
    // `space_manager_move_window_list_to_space` /
    // `space_manager_move_window_to_space` try (1) the async bridged operation
    // when the internal dispatcher resolves via the loaded Mach-O symtab
    // (yabai `src/yabai.c:149` through `src/misc/macho_dlsym.h:55-80`; plain
    // `dlsym` on the unmangled name misses the non-exported symbol, so a
    // `dlsym`-only check is a false negative), else (2) direct
    // `SLSMoveWindowsToManagedSpace` when `workspace_use_macos_space_workaround()`
    // is false, else (3) an SA attempt first and then the compat-ID fallback
    // (`SLSSpaceSetCompatID(sid, 0x79616265)` +
    // `SLSSetWindowListWorkspace(..., 0x79616265)` + reset to `0x0`).
    // Source: https://github.com/asmvik/yabai/blob/dd845723416f5fe92af49fad5ebab00369e07edd/src/space_manager.c#L665-L705
    // Declarations pinned against yabai `src/misc/extern.h`:
    // https://github.com/asmvik/yabai/blob/dd845723416f5fe92af49fad5ebab00369e07edd/src/misc/extern.h#L63-L63
    // (`SLSMoveWindowsToManagedSpace`) and
    // https://github.com/asmvik/yabai/blob/dd845723416f5fe92af49fad5ebab00369e07edd/src/misc/extern.h#L96-L97
    // (compat pair). The workaround gate forcing branch (3) on macOS 15 is in
    // yabai `src/workspace.m`:
    // https://github.com/asmvik/yabai/blob/dd845723416f5fe92af49fad5ebab00369e07edd/src/workspace.m#L17-L26
    // Tier-2 omits every SA attempt. The compat-ID route is additionally
    // DISABLED as a mutation: `SLSSpaceSetCompatID` mutates global Space
    // metadata, only the setter is covered locally (no getter, no exact
    // preimage), the `0x79616265` workspace tag collides with yabai, and a
    // reset-to-zero on an unproven baseline is not restoration — so compat
    // stays symbol-availability diagnostics only, never a callable write.
    // Both SLS writes below return void: dispatch is never effect
    // evidence — callers must read back `SLSCopySpacesForWindows`
    // membership afterwards. Live behavior of either path is experimental
    // (the direct leg observed no-effect on one owned fixture; the bridged
    // leg is gated behind its own probe flag); dispatch plus readbacks are
    // the evidence.

    struct SlsMoveTable {
        move_direct: Option<unsafe extern "C" fn(i32, RawConstRef, u64)>,
        /// Compat pair presence (diagnostics only; never called).
        compat_pair_present: bool,
        bridged_async: bool,
    }

    static SLS_MOVE_TABLE: OnceLock<Option<SlsMoveTable>> = OnceLock::new();

    fn sls_move_table() -> Option<&'static SlsMoveTable> {
        SLS_MOVE_TABLE
            .get_or_init(|| {
                // SAFETY: the one transmuted symbol is null-checked before
                // transmuting to its pinned yabai declaration; compat symbols
                // are presence-checked only and never transmuted to a callable
                // type; the bridged dispatcher is an internal (non-exported)
                // symbol resolved via the loaded Mach-O symtab above - plain
                // `dlsym` on the unmangled name misses it - and is called
                // only through its pinned signature in
                // `sls_move_windows_bridged`.
                unsafe {
                    let handle = libc::dlopen(SKYLIGHT.as_ptr().cast(), 0x1);
                    if handle.is_null() {
                        return None;
                    }
                    let sym = |name: &str| {
                        let cname = CString::new(name).expect("static");
                        libc::dlsym(handle, cname.as_ptr())
                    };
                    let direct = sym("SLSMoveWindowsToManagedSpace");
                    let set_id = sym("SLSSpaceSetCompatID");
                    let set_ws = sym("SLSSetWindowListWorkspace");
                    Some(SlsMoveTable {
                        move_direct: if direct.is_null() {
                            None
                        } else {
                            Some(std::mem::transmute::<
                                *mut std::ffi::c_void,
                                unsafe extern "C" fn(i32, RawConstRef, u64),
                            >(direct))
                        },
                        compat_pair_present: !set_id.is_null() && !set_ws.is_null(),
                        bridged_async: bridged_dispatcher_present(),
                    })
                }
            })
            .as_ref()
    }

    /// Which Tier-2 move symbols resolved. Fail-closed readback surface for
    /// route selection; never guessed. `compat_pair` reports presence only:
    /// the compat route is blocked (no exact restoration) and has no callable
    /// wrapper.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
    pub struct SlsMoveSymbols {
        pub direct: bool,
        pub compat_pair: bool,
        pub bridged_async: bool,
    }

    pub fn sls_move_symbols() -> SlsMoveSymbols {
        match sls_move_table() {
            None => SlsMoveSymbols {
                direct: false,
                compat_pair: false,
                bridged_async: false,
            },
            Some(t) => SlsMoveSymbols {
                direct: t.move_direct.is_some(),
                compat_pair: t.compat_pair_present,
                bridged_async: t.bridged_async,
            },
        }
    }

    /// Direct dispatch. The API returns void: `Ok` means dispatched, never
    /// effected — the caller must read back membership.
    pub fn sls_move_windows_direct(sid: u64, wids: &[u32]) -> Result<(), String> {
        if wids.is_empty() || wids.len() > MAX_MEMBERSHIP_WINDOWS {
            return Err(format!(
                "window count out of bound 1..={MAX_MEMBERSHIP_WINDOWS}"
            ));
        }
        let table = sls_move_table().ok_or_else(|| "SLS symbols unavailable".to_owned())?;
        let direct = table
            .move_direct
            .ok_or_else(|| "SLSMoveWindowsToManagedSpace unavailable".to_owned())?;
        let base = sls_table().ok_or_else(|| "SLS symbols unavailable".to_owned())?;
        // SAFETY: window list built with maintained wrappers; the private
        // call receives a live pointer; void return carries no data.
        unsafe {
            let cid = (base.connection)();
            let numbers: Vec<CFRetained<CFNumber>> = wids
                .iter()
                .map(|wid| CFNumber::new_i32(*wid as i32))
                .collect();
            let window_list: CFRetained<CFArray<CFNumber>> =
                CFArray::from_retained_objects(&numbers);
            let list_ptr = CFRetained::as_ptr(&window_list).as_ptr() as *const std::ffi::c_void;
            direct(cid, list_ptr, sid);
            Ok(())
        }
    }

    /// Bridged-route availability: the async dispatcher presence (resolved via
    /// the loaded Mach-O symtab for the exact internal symbol, never `dlsym` -
    /// see the note above) plus the ObjC operation-class presence plus the
    /// pinned init-selector presence, each diagnosed separately.
    /// `available` is true only when ALL THREE resolve; a newer runtime may
    /// lack any of them, and an absent dispatcher is never called.
    /// Pinned against yabai `src/space_manager.c`
    /// `space_manager_move_window_list_to_space` (bridged first branch):
    /// https://github.com/asmvik/yabai/blob/dd845723416f5fe92af49fad5ebab00369e07edd/src/space_manager.c#L665-L705
    /// whose dispatcher address yabai binds via `src/yabai.c` through
    /// `src/misc/macho_dlsym.h` (loaded symtab, not `dlsym`) and whose
    /// operation class is `SLSBridgedMoveWindowsToManagedSpaceOperation` with
    /// selector `initWithWindows:spaceID:`. Compat stays diagnostics-only elsewhere:
    /// no exact compat-tag preimage exists (setter-only locally, yabai tag
    /// collision), so no tag getter is added and compat is never a callable
    /// write.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
    pub struct SlsBridgedAvailability {
        pub fn_present: bool,
        pub class_present: bool,
        pub selector_present: bool,
        pub available: bool,
    }

    /// Diagnose bridged availability without dispatching: dispatcher-symbol
    /// presence from the move table plus a null-checked ObjC class lookup
    /// plus the pinned init-selector check. Never calls the dispatcher,
    /// never instantiates the operation.
    pub fn sls_bridged_availability() -> SlsBridgedAvailability {
        let fn_present = sls_move_table().map(|t| t.bridged_async).unwrap_or(false);
        let class_present = bridged_operation_class_present();
        let selector_present = bridged_selector_present();
        SlsBridgedAvailability {
            fn_present,
            class_present,
            selector_present,
            available: fn_present && class_present && selector_present,
        }
    }

    /// Bridged dispatch, pinned to yabai
    /// `space_manager_move_window_list_to_space`'s first branch
    /// (`src/space_manager.c:667-673`): `[cls alloc]` plus
    /// `initWithWindows:spaceID:` through the maintained `objc2` runtime,
    /// then the internal `void`-shaped dispatcher
    /// (yabai `src/misc/extern.h`: `int64_t (*)(void *)`), then `release`.
    /// The API is async: `Ok` means dispatched, never effected - the caller
    /// must read back membership. Every pre-dispatch absence (dispatcher,
    /// class, selector) fails closed before any allocation.
    pub fn sls_move_windows_bridged(sid: u64, wids: &[u32]) -> Result<(), String> {
        use objc2::runtime::{AnyClass, AnyObject};
        if wids.is_empty() || wids.len() > MAX_MEMBERSHIP_WINDOWS {
            return Err(format!(
                "window count out of bound 1..={MAX_MEMBERSHIP_WINDOWS}"
            ));
        }
        let dispatcher = bridged_dispatcher_address()
            .ok_or_else(|| "bridged dispatcher unavailable".to_owned())?;
        let cls = AnyClass::get(c"SLSBridgedMoveWindowsToManagedSpaceOperation")
            .ok_or_else(|| "bridged operation class unavailable".to_owned())?;
        if cls.instance_method(bridged_operation_selector()).is_none() {
            return Err("bridged init selector unavailable".to_owned());
        }
        // SAFETY: class, selector, and dispatcher are all resolved above;
        // the window list is built with maintained wrappers and the operation
        // is released on every non-null path. The dispatcher keeps the yabai
        // `int64_t (*)(void *)` shape; its return is ignored like upstream.
        unsafe {
            let numbers: Vec<CFRetained<CFNumber>> = wids
                .iter()
                .map(|wid| CFNumber::new_i32(*wid as i32))
                .collect();
            let window_list: CFRetained<CFArray<CFNumber>> =
                CFArray::from_retained_objects(&numbers);
            let list_ptr = CFRetained::as_ptr(&window_list).as_ptr() as *mut AnyObject;
            let alloc: *mut AnyObject = objc2::msg_send![cls, alloc];
            if alloc.is_null() {
                return Err("bridged operation alloc returned null".to_owned());
            }
            let operation: *mut AnyObject =
                objc2::msg_send![alloc, initWithWindows: list_ptr, spaceID: sid];
            if operation.is_null() {
                // No release: `init` consumes the receiver and may release
                // it before returning nil, so the receiver must not be
                // touched again (the maintained binding models this as
                // `init(this: Allocated<Self>)` by value for exactly this
                // reason). Releasing here would double-release.
                return Err("bridged operation init returned null".to_owned());
            }
            let dispatch: unsafe extern "C" fn(*mut AnyObject) -> i64 =
                std::mem::transmute(dispatcher as *mut std::ffi::c_void);
            dispatch(operation);
            let _: () = objc2::msg_send![operation, release];
            Ok(())
        }
    }

    /// Null-checked ObjC class lookup for the bridged move operation, cached.
    /// Presence only: no selector is resolved and no instance is created.
    fn bridged_operation_class_present() -> bool {
        static PRESENT: OnceLock<bool> = OnceLock::new();
        *PRESENT.get_or_init(|| {
            // SAFETY: `objc_getClass` null-checked before transmuting to its
            // documented signature; the returned class pointer is only
            // null-checked, never dereferenced or messaged. Handles are
            // intentionally never closed (process-lifetime retention).
            unsafe {
                let getter_name = CString::new("objc_getClass").expect("static");
                let self_handle = libc::dlopen(std::ptr::null(), 0x1);
                let mut getter: Option<
                    unsafe extern "C" fn(*const std::ffi::c_char) -> *const std::ffi::c_void,
                > = None;
                if !self_handle.is_null() {
                    let sym = libc::dlsym(self_handle, getter_name.as_ptr());
                    if !sym.is_null() {
                        getter = Some(std::mem::transmute::<
                            *mut std::ffi::c_void,
                            unsafe extern "C" fn(
                                *const std::ffi::c_char,
                            )
                                -> *const std::ffi::c_void,
                        >(sym));
                    }
                }
                if getter.is_none() {
                    const OBJC: &[u8] = b"/usr/lib/libobjc.A.dylib\0";
                    let handle = libc::dlopen(OBJC.as_ptr().cast(), 0x1);
                    if !handle.is_null() {
                        let sym = libc::dlsym(handle, getter_name.as_ptr());
                        if !sym.is_null() {
                            getter = Some(std::mem::transmute::<
                                *mut std::ffi::c_void,
                                unsafe extern "C" fn(
                                    *const std::ffi::c_char,
                                )
                                    -> *const std::ffi::c_void,
                            >(sym));
                        }
                    }
                }
                let Some(get_class) = getter else {
                    return false;
                };
                let class_name =
                    CString::new("SLSBridgedMoveWindowsToManagedSpaceOperation").expect("static");
                !get_class(class_name.as_ptr()).is_null()
            }
        })
    }

    // -- Process identity (live proof, not caller claims) --

    /// Live (pid, bundle-id) pairs from NSWorkspace. Trusted `objc2`
    /// wrappers; no custom bindings. Threading: same read-only model-object
    /// class as [`frontmost_app`] (see its note); callable off the main
    /// thread for discovery snapshots.
    pub fn running_apps() -> Vec<(i32, String)> {
        use objc2_app_kit::NSWorkspace;
        let workspace = NSWorkspace::sharedWorkspace();
        let apps = workspace.runningApplications();
        let count = apps.count();
        let mut out = Vec::with_capacity(count.min(4096));
        for i in 0..count.min(4096) {
            let app = apps.objectAtIndex(i);
            let pid = app.processIdentifier();
            let bundle = app
                .bundleIdentifier()
                .map(|b| b.to_string())
                .unwrap_or_default();
            out.push((pid, bundle));
        }
        out
    }

    pub fn bundle_id_for_pid(pid: i32) -> Option<String> {
        running_apps()
            .into_iter()
            .find(|(p, _)| *p == pid)
            .map(|(_, b)| b)
            .filter(|b| !b.is_empty())
    }

    /// Live process-start token for PID-reuse binding: the
    /// `NSRunningApplication.launchDate` description for `pid` via the
    /// maintained `objc2-app-kit` binding. Plain string data only; `None`
    /// when unreadable or off the main runloop state the table needs. The
    /// scoped backend binds this alongside bundle plus executable path; a
    /// PID reuse with a new launch date refuses instead of authorizing.
    /// Directly spawned helpers have no LaunchServices entry (`None`):
    /// callers fall back to the spawn nonce as the start token.
    pub fn launch_date_for_pid(pid: i32) -> Option<String> {
        use objc2_app_kit::NSRunningApplication;
        if pid <= 1 {
            return None;
        }
        let app = NSRunningApplication::runningApplicationWithProcessIdentifier(pid)?;
        app.launchDate().map(|date| format!("{date:?}"))
    }

    /// Thread-safe process identity triple for PID-reuse binding: bundle ID
    /// plus launch date from one `NSRunningApplication` lookup plus the
    /// executable path. `NSRunningApplication` model-object reads involve no
    /// view, window, runloop, or notification state, so per-app AX owners
    /// may call this (the one justified AppKit exception); every other
    /// AppKit/UI read stays on the main thread. No titles, no content, no
    /// owner names — IDs and currency only. Fields are independently
    /// optional (`None` = unreadable there, never a claim); callers refuse
    /// whatever their contract requires (the scoped backend requires all
    /// three — a missing launch date refuses, never falls back).
    /// `launch_ref_bits` is the exact
    /// `NSDate.timeIntervalSinceReferenceDate` `f64` bits (finite-only,
    /// `None` when `launchDate` is nil or non-finite) beside the preserved
    /// whole-second `launch_date` debug string. D4's adapter-owned macOS
    /// intent store converts these bits to integer nanoseconds and uses the
    /// result as the persisted app-lifetime binding; that store decision is
    /// the only promotion of this value. It still never feeds ownership, the
    /// scoped backend identity, or protocol decisions: other production
    /// binding compares the `launch_date` string. It is not a boot/login
    /// fence: it carries no boot
    /// nonce and no audit session (`kern.boottime` via `KERN_BOOTTIME`
    /// fences boot only, not relogin within one boot; own-process
    /// `getaudit_addr` `ai_asid`/`ai_auid` is tested same-login only and
    /// the per-session `audit_session_self` entry is `__APPLE_API_PRIVATE`
    /// SPI, deliberately not used — see `audit_self`). Relogin/PID-reuse
    /// behavior across logins is untested; no relogin claim is made.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct NsAppIdentity {
        pub bundle: Option<String>,
        pub launch_date: Option<String>,
        pub launch_ref_bits: Option<u64>,
        pub exe: Option<String>,
    }

    pub fn ns_app_identity_for_pid(pid: i32) -> NsAppIdentity {
        use objc2_app_kit::NSRunningApplication;
        if pid <= 1 {
            return NsAppIdentity {
                bundle: None,
                launch_date: None,
                launch_ref_bits: None,
                exe: None,
            };
        }
        let (bundle, launch_date, launch_ref_bits) =
            match NSRunningApplication::runningApplicationWithProcessIdentifier(pid) {
                Some(app) => {
                    let bundle = app.bundleIdentifier().map(|b| b.to_string());
                    // One `launchDate` read feeds both outputs: the
                    // preserved whole-second debug string (production
                    // identity compares this) and the exact numeric bits
                    // (diagnostic only) via public
                    // `NSDate::timeIntervalSinceReferenceDate`
                    // (`objc2-foundation 0.3.2`, SDK `NSDate.h` readonly
                    // `NSTimeInterval` = `double`, seconds since
                    // 2001-01-01T00:00:00Z). `launchDate` is nullable per
                    // SDK `NSRunningApplication.h` (nil for apps not
                    // launched via LaunchServices); precision is taken
                    // from the `NSDate`, never parsed back from the
                    // string.
                    let (launch_date, launch_ref_bits) = match app.launchDate() {
                        Some(date) => (
                            Some(format!("{date:?}")),
                            super::launch_ref_bits_from_secs(date.timeIntervalSinceReferenceDate()),
                        ),
                        None => (None, None),
                    };
                    (bundle, launch_date, launch_ref_bits)
                }
                None => (None, None, None),
            };
        NsAppIdentity {
            bundle,
            launch_date,
            launch_ref_bits,
            exe: process_executable_path(pid),
        }
    }

    /// Own-process login-namespace token via public `getaudit_addr(2)`:
    /// returns `(audit user id, audit session id)`. Read-only, own process
    /// only - the syscall has no pid parameter, so this never observes a
    /// foreign process; each observer process reports its own pair and
    /// equality is compared across those reports. `Err` carries the errno.
    /// Layout below is the exact CLT SDK `struct auditinfo_addr`
    /// (`bsm/audit.h`): `au_id_t` is `uid_t` (u32), `au_mask_t` is two
    /// `unsigned int`, `au_tid_addr_t` is `dev_t` (i32) + u32 + u32[4],
    /// `au_asid_t` is `pid_t` (i32), `au_asflgs_t` is 8-aligned u64.
    pub fn audit_self() -> Result<(u32, i32), String> {
        #[repr(C)]
        struct AuditInfoAddr {
            auid: u32,
            am_success: u32,
            am_failure: u32,
            at_port: i32,
            at_type: u32,
            at_addr: [u32; 4],
            asid: i32,
            flags: u64,
        }
        unsafe extern "C" {
            fn getaudit_addr(info: *mut AuditInfoAddr, length: std::ffi::c_int) -> std::ffi::c_int;
        }
        let mut info = std::mem::MaybeUninit::<AuditInfoAddr>::zeroed();
        // SAFETY: `getaudit_addr` is a public libSystem syscall taking a
        // caller-owned out-pointer plus its size; the struct above matches
        // the SDK layout and `length` gates the kernel write. No other
        // process state is touched (own-process read only).
        let ret = unsafe {
            getaudit_addr(
                info.as_mut_ptr(),
                std::mem::size_of::<AuditInfoAddr>() as std::ffi::c_int,
            )
        };
        if ret != 0 {
            return Err(format!(
                "getaudit_addr failed: {}",
                std::io::Error::last_os_error()
            ));
        }
        // SAFETY: success above fully initialized the struct.
        let info = unsafe { info.assume_init() };
        Ok((info.auid, info.asid))
    }

    /// Frontmost application identity (PID plus bundle ID) from the maintained
    /// `objc2-app-kit` binding. No AX involved (works without consent) and no
    /// titles/content: PIDs and bundle IDs only. `None` when unreadable.
    /// Used for focus preimage baselines and frontmost-restore verification.
    ///
    /// Threading (reviewed, not asserted): this is a read-only model-object
    /// query — shared workspace plus `NSRunningApplication` PID/bundle
    /// strings, no view, window, runloop, or notification involvement — and
    /// the maintained binding marks it accordingly: `NSWorkspace::
    /// sharedWorkspace` and `frontmostApplication(&self)` take NO
    /// `MainThreadMarker`, while genuinely main-confined entry points in the
    /// same binding version do (`NSApplication::sharedApplication(mtm)` in
    /// `objc2-app-kit 0.3.2`, which the tile controller and the owned helper
    /// both call with a live marker). Local-source precedent matches:
    /// rift `src/actor/notification_center.rs` and glide
    /// `src/actor/notification_center.rs` both call `NSWorkspace::
    /// sharedWorkspace().frontmostApplication()` from actor (non-main)
    /// contexts — glide in the same constructor that gates its
    /// `NSApplication::sharedApplication(MainThreadMarker::new().unwrap())`
    /// on the main thread, i.e. the same maintained-binding authors mark
    /// main confinement explicitly where it applies. The scoped tile route
    /// still prefers main-thread evidence where it already exists (the
    /// controller publishes frontmost via `update_focus_evidence` and the
    /// effect hook carries it to `NativeGates::session_safe`); the tap
    /// owner (`live_gate`) and the standalone focus dispatch keep this
    /// direct read under the justification above. No blind main-only claim
    /// is made either way: if the binding ever gains a marker here, every
    /// off-main caller fails to compile and must reroute.
    pub fn frontmost_app() -> Option<(i32, String)> {
        use objc2_app_kit::NSWorkspace;
        let workspace = NSWorkspace::sharedWorkspace();
        let app = workspace.frontmostApplication()?;
        let pid = app.processIdentifier();
        if pid <= 1 {
            return None;
        }
        let bundle = app
            .bundleIdentifier()
            .map(|b| b.to_string())
            .unwrap_or_default();
        Some((pid, bundle))
    }

    /// Normal application activation (no synthetic input, no window actions):
    /// asks the running application for `pid` to activate with default
    /// options. Returns whether the request was sent — focus arrival is async
    /// and MUST be verified separately (AX focused preimage or frontmost
    /// poll). Callers restrict targets to the owned helper (focus leg) and
    /// the recorded pre-frontmost app (restore leg); anything else,
    /// especially the controlling terminal's windows, is out of scope.
    pub fn activate_app(pid: i32) -> bool {
        if pid <= 1 {
            return false;
        }
        use objc2_app_kit::{NSApplicationActivationOptions, NSRunningApplication};
        match NSRunningApplication::runningApplicationWithProcessIdentifier(pid) {
            Some(app) => app.activateWithOptions(NSApplicationActivationOptions::empty()),
            None => false,
        }
    }

    /// Public Mission Control toggle via application launch (no synthetic
    /// input, no AppleScript/System Events, no private Dock SPI). Launches
    /// (or re-activates) the public `Mission Control` app through the
    /// maintained `objc2-app-kit` `NSWorkspace::launchApplication:` binding;
    /// the return only means the launch was sent — callers must read back
    /// Mission Control AX-group presence afterwards, never claim toggle
    /// state from this boolean alone. This replaces Hammerspoon's private
    /// `_coreDesktopNotification("com.apple.expose.awake")` toggle
    /// (`extensions/spaces/libspaces.m`) and yabai's
    /// `CoreDockSendNotification(CFSTR("com.apple.expose.awake"), 0)`
    /// (`src/space_manager.c`) with a public route: launching an app needs
    /// no Accessibility trust and no Automation consent, while the AX
    /// traversal/actions above still require trust (observed, never
    /// prompted). Source: https://github.com/Hammerspoon/hammerspoon/blob/23e387e2805a9890066366e0ac96c71b27f0cfd5/extensions/spaces/libspaces.m#L241-L246
    /// Live toggle semantics (launch opens; re-launch closes) are UNPROVEN
    /// here: the close path re-reads presence and reports honestly.
    #[allow(deprecated)]
    pub fn mc_launch_toggle() -> bool {
        use objc2_app_kit::NSWorkspace;
        use objc2_foundation::NSString;
        // `launchApplication:` is deprecated but still public API. The async
        // replacement needs a runloop-held completion handler and is not a
        // drop-in for the caller's synchronous dispatch proof. The select
        // owner can time out and report an unproved toggle, but cannot
        // preempt this call: AppKit can block the tile main loop (including
        // the shutdown drain) until launchApplication returns.
        let workspace = NSWorkspace::sharedWorkspace();
        let name = NSString::from_str("Mission Control");
        workspace.launchApplication(&name)
    }

    /// Live executable path via maintained `libc::proc_pidpath`. Bounded buffer.
    pub fn process_executable_path(pid: i32) -> Option<String> {
        if pid <= 1 {
            return None;
        }
        let mut buf = vec![0u8; 4096];
        // SAFETY: scratch buffer with valid length; return value gates use.
        let ret = unsafe {
            libc::proc_pidpath(
                pid,
                buf.as_mut_ptr() as *mut std::ffi::c_void,
                buf.len() as u32,
            )
        };
        if ret > 0 {
            String::from_utf8(buf[..ret as usize].to_vec()).ok()
        } else {
            None
        }
    }

    /// Fresh `(pid, executable path)` pairs from libproc's process table.
    /// Read-only OS evidence: no AppKit/NSWorkspace table, no UID filter,
    /// no titles, no owner names. A PID whose path could not be read keeps
    /// its entry with `None`, so callers can refuse to prove absence from an
    /// incomplete table instead of mistaking unreadability for absence. The
    /// buffer grows when processes appear between the size query and the
    /// fill.
    pub fn process_executables() -> Result<Vec<(i32, Option<String>)>, String> {
        let count = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
        if count <= 0 {
            return Err(format!("proc_listallpids size query returned {count}"));
        }
        let mut capacity = (count as usize).saturating_add(64).max(64);
        for _ in 0..4 {
            let buffer_bytes = capacity
                .checked_mul(std::mem::size_of::<libc::pid_t>())
                .and_then(|bytes| i32::try_from(bytes).ok())
                .ok_or_else(|| "process table buffer too large".to_owned())?;
            let mut pids = vec![0 as libc::pid_t; capacity];
            // SAFETY: `pids` owns `capacity` pid-sized slots and
            // `buffer_bytes` describes exactly that allocation; the call
            // only writes PIDs into it.
            let written = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), buffer_bytes) };
            if written < 0 {
                return Err(format!("proc_listallpids returned {written}"));
            }
            let written = written as usize;
            if written >= capacity {
                capacity = capacity.saturating_mul(2);
                continue;
            }
            pids.truncate(written);
            return Ok(pids
                .into_iter()
                .filter(|pid| *pid > 1)
                .map(|pid| (pid, process_executable_path(pid)))
                .collect());
        }
        Err("process table kept filling during enumeration".to_owned())
    }

    pub fn process_exists(pid: i32) -> bool {
        if pid <= 1 {
            return false;
        }
        // SAFETY: signal 0 performs no delivery; return code is existence.
        unsafe { libc::kill(pid, 0) == 0 }
    }

    /// Live process start time via libproc `proc_pidinfo`
    /// (`PROC_PIDTBSDINFO`): `(pbi_start_tvsec, pbi_start_tvusec)` from
    /// `proc_bsdinfo`. Single-PID kernel read: no AppKit, no allocation,
    /// safe on any thread. `None` when unreadable (dead/reserved PID,
    /// short read, or the returned struct's PID not echoing `pid`).
    pub fn process_start_time(pid: i32) -> Option<(u64, u64)> {
        if pid <= 1 {
            return None;
        }
        let expected = i32::try_from(std::mem::size_of::<libc::proc_bsdinfo>()).ok()?;
        let mut info = std::mem::MaybeUninit::<libc::proc_bsdinfo>::uninit();
        // SAFETY: caller-owned out-buffer of exactly `expected` bytes; the
        // call writes only within it, and the return length plus the
        // echoed PID gate any use of the contents.
        let ret = unsafe {
            libc::proc_pidinfo(
                pid,
                libc::PROC_PIDTBSDINFO,
                0,
                info.as_mut_ptr().cast(),
                expected,
            )
        };
        if ret != expected {
            return None;
        }
        // SAFETY: the full struct was written (`ret == expected` above).
        let info = unsafe { info.assume_init() };
        if info.pbi_pid != u32::try_from(pid).ok()? {
            return None;
        }
        Some((info.pbi_start_tvsec, info.pbi_start_tvusec))
    }

    /// Send SIGTERM once. Returns whether the signal was delivered (not
    /// whether the process exited; callers poll `process_exists`).
    pub fn terminate_process(pid: i32) -> bool {
        if pid <= 1 {
            return false;
        }
        // SAFETY: exact PID supplied by the caller after identity checks.
        unsafe { libc::kill(pid, 15) == 0 }
    }

    // -- Tier-2 SLPS focus route (yabai `window_manager_focus_window_with_raise`
    // shape, minus AXRaise) --
    //
    // Source pins (local checkouts, no web fetch):
    //   yabai `src/window_manager.c` (`window_manager_make_key_window`,
    //   `window_manager_focus_window_with_raise`) + `src/window_manager.h`
    //   (`kCPSUserGenerated 0x200`) + `src/misc/extern.h`
    //   (`_SLPSSetFrontProcessWithOptions`, `SLPSPostEventRecordTo`,
    //   plus yabai's own PSN sources `_SLPSGetFrontProcess` and
    //   `SLSGetConnectionPSN` — yabai never calls `GetProcessForPID`).
    // Dispatch order: `_SLPSSetFrontProcessWithOptions(psn, wid, 0x200)`
    // then two `SLPSPostEventRecordTo(psn, bytes)` posts with the 0xf8-byte
    // key-window record (`[0x04]=0xf8`, `[0x3a]=0x10`, wid at `0x3c`,
    // `0xff` fill at `0x20..0x30`, `[0x08]=0x01` then `0x02`).
    // PSNs here come from the Carbon SDK `GetProcessForPID(pid, psn)`
    // (`HIServices/Processes.h`: `OSStatus`, `pid_t` first, PSN out-pointer
    // second, deprecated since 10.9) — our choice, not yabai's. All three
    // symbols resolve dynamically; a single missing symbol fails closed —
    // never guessed, never SA-gated.
    //
    // Handle lifetimes: `dlopen` handles below are intentionally never
    // `dlclose`d. The transmuted function pointers stay valid only while
    // their library stays mapped, so each successful `dlopen` leaks its
    // handle by design (process-lifetime retention, no close path).

    /// `ProcessSerialNumber` bits (Carbon: two `UInt32`, high then low).
    /// `#[repr(C)]` to match the FFI layout; plain data only, never a
    /// pointer across the boundary.
    #[repr(C)]
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct SlpsPsn {
        pub high: u32,
        pub low: u32,
    }

    /// Compile-time guard that `SlpsPsn` still matches the two-`UInt32`
    /// Carbon `ProcessSerialNumber` layout (8 bytes, no padding surprises).
    const _: () = assert!(std::mem::size_of::<SlpsPsn>() == 8);

    /// yabai `kCPSUserGenerated` (window_manager.h).
    pub const SLPS_CPS_USER_GENERATED: u32 = 0x200;
    /// Key-window event-record length (yabai `g_event_bytes` 0xf8).
    pub const SLPS_EVENT_LEN: usize = 0xf8;

    struct SlpsTable {
        set_front: unsafe extern "C" fn(*const SlpsPsn, u32, u32) -> i32,
        post_event: unsafe extern "C" fn(*const SlpsPsn, *const u8) -> i32,
        for_pid: unsafe extern "C" fn(i32, *mut SlpsPsn) -> i32,
    }

    static SLPS_TABLE: OnceLock<Option<SlpsTable>> = OnceLock::new();

    const SLPS_CANDIDATES: &[&[u8]] = &[
        b"/System/Library/Frameworks/ApplicationServices.framework/ApplicationServices\0",
        b"/System/Library/Frameworks/CoreServices.framework/CoreServices\0",
        b"/System/Library/Frameworks/Carbon.framework/Carbon\0",
        b"/System/Library/PrivateFrameworks/SkyLight.framework/SkyLight\0",
        b"/System/Library/Frameworks/CoreGraphics.framework/CoreGraphics\0",
    ];

    fn slps_resolve(name: &str) -> Option<*mut std::ffi::c_void> {
        // SAFETY: `dlsym` lookups null-checked by the caller; no call made
        // here. Candidate frameworks plus the default handle are probed in
        // order; a missing library/symbol is a miss, never an error.
        unsafe {
            let cname = CString::new(name).expect("static");
            let self_handle = libc::dlopen(std::ptr::null(), 0x1);
            if !self_handle.is_null() {
                let sym = libc::dlsym(self_handle, cname.as_ptr());
                if !sym.is_null() {
                    return Some(sym);
                }
            }
            for path in SLPS_CANDIDATES {
                let handle = libc::dlopen(path.as_ptr().cast(), 0x1);
                if handle.is_null() {
                    continue;
                }
                let sym = libc::dlsym(handle, cname.as_ptr());
                if !sym.is_null() {
                    return Some(sym);
                }
            }
            None
        }
    }

    fn slps_table() -> Option<&'static SlpsTable> {
        SLPS_TABLE
            .get_or_init(|| {
                // SAFETY: every symbol null-checked before transmuting to its
                // pinned yabai/Carbon signature; a single missing symbol fails
                // the whole table closed.
                unsafe {
                    let set_front = slps_resolve("_SLPSSetFrontProcessWithOptions")?;
                    let post_event = slps_resolve("SLPSPostEventRecordTo")?;
                    let for_pid = slps_resolve("GetProcessForPID")?;
                    Some(SlpsTable {
                        set_front: std::mem::transmute::<
                            *mut std::ffi::c_void,
                            unsafe extern "C" fn(*const SlpsPsn, u32, u32) -> i32,
                        >(set_front),
                        post_event: std::mem::transmute::<
                            *mut std::ffi::c_void,
                            unsafe extern "C" fn(*const SlpsPsn, *const u8) -> i32,
                        >(post_event),
                        for_pid: std::mem::transmute::<
                            *mut std::ffi::c_void,
                            unsafe extern "C" fn(i32, *mut SlpsPsn) -> i32,
                        >(for_pid),
                    })
                }
            })
            .as_ref()
    }

    /// Whether the full SLPS focus route resolved (all three symbols).
    pub fn slps_available() -> bool {
        slps_table().is_some()
    }

    /// PSN for a PID via Carbon `GetProcessForPID`. Reserved PIDs refused
    /// before any FFI; nonzero OS status is `Err` with the code.
    pub fn slps_psn_for_pid(pid: i32) -> Result<SlpsPsn, String> {
        if pid <= 1 {
            return Err(format!("refusing reserved pid {pid}"));
        }
        let table = slps_table().ok_or_else(|| "SLPS focus symbols unavailable".to_owned())?;
        let mut psn = SlpsPsn { high: 0, low: 0 };
        // SAFETY: resolved non-null symbol; valid out-pointer; status gates
        // the read.
        let status = unsafe { (table.for_pid)(pid, std::ptr::addr_of_mut!(psn)) };
        if status == 0 {
            Ok(psn)
        } else {
            Err(format!("GetProcessForPID pid {pid}: OS status {status}"))
        }
    }

    /// `_SLPSSetFrontProcessWithOptions(psn, wid, mode)`. `Ok` means
    /// dispatched (CGError 0) — focus arrival is async and MUST be verified
    /// separately (workspace + AX readback). Nonzero CGError is `Err`.
    pub fn slps_set_front(psn: &SlpsPsn, wid: u32, mode: u32) -> Result<(), i32> {
        let table = slps_table().ok_or(-25200)?;
        // SAFETY: resolved non-null symbol; `psn` is a live caller-owned
        // value; wid/mode are plain data; status is the only effect read.
        let status = unsafe { (table.set_front)(psn as *const SlpsPsn, wid, mode) };
        if status == 0 { Ok(()) } else { Err(status) }
    }

    /// `SLPSPostEventRecordTo(psn, bytes)`. The record must be exactly
    /// [`SLPS_EVENT_LEN`] bytes (yabai 0xf8); anything else is refused before
    /// any FFI. `Ok` means dispatched, never effected.
    pub fn slps_post_event(psn: &SlpsPsn, bytes: &[u8; SLPS_EVENT_LEN]) -> Result<(), i32> {
        let table = slps_table().ok_or(-25200)?;
        // SAFETY: resolved non-null symbol; both pointers live for the call;
        // status is the only effect read.
        let status = unsafe { (table.post_event)(psn as *const SlpsPsn, bytes.as_ptr()) };
        if status == 0 { Ok(()) } else { Err(status) }
    }

    // -- Read-only SLPS front-process route (yabai
    // `window_manager_focused_application` shape, read half only) --
    //
    // Source pins (local checkouts, no web fetch):
    //   yabai `src/misc/extern.h:76`
    //   (`extern OSStatus _SLPSGetFrontProcess(ProcessSerialNumber *psn)`)
    //   plus its use in `src/window_manager.c:1343-1347`
    //   (`_SLPSGetFrontProcess(&psn)` then `GetProcessPID(&psn, &pid)`) and
    //   `src/process_manager.c:248` (same pair for the front PID).
    //   `GetProcessPID` itself is Carbon `HIServices/Processes.h`
    //   (`OSStatus`, PSN in-pointer first, `pid_t` out-pointer second,
    //   deprecated since 10.9) — the same Carbon precedent as the existing
    //   `GetProcessForPID` choice above, not yabai's (yabai never calls PID
    //   mapping itself). Both symbols resolve dynamically via the same
    //   candidate libraries; a single missing symbol fails this table closed
    //   while the dispatch table above is unaffected (separate
    //   `OnceLock`, separate availability). Both calls are synchronous
    //   read-only getters with no wait parameter — the same bounded class as
    //   [`frontmost_app`] and [`session_state`]. No focus is moved, no event
    //   is posted, no attribute is written on any path here.

    struct SlpsFrontTable {
        get_front: unsafe extern "C" fn(*mut SlpsPsn) -> i32,
        pid_for_psn: unsafe extern "C" fn(*const SlpsPsn, *mut libc::pid_t) -> i32,
    }

    static SLPS_FRONT_TABLE: OnceLock<Option<SlpsFrontTable>> = OnceLock::new();

    fn slps_front_table() -> Option<&'static SlpsFrontTable> {
        SLPS_FRONT_TABLE
            .get_or_init(|| {
                // SAFETY: every symbol null-checked before transmuting to its
                // pinned signature; a single missing symbol fails this table
                // closed (dispatch availability is untouched).
                unsafe {
                    let get_front = slps_resolve("_SLPSGetFrontProcess")?;
                    let pid_for_psn = slps_resolve("GetProcessPID")?;
                    Some(SlpsFrontTable {
                        get_front: std::mem::transmute::<
                            *mut std::ffi::c_void,
                            unsafe extern "C" fn(*mut SlpsPsn) -> i32,
                        >(get_front),
                        pid_for_psn: std::mem::transmute::<
                            *mut std::ffi::c_void,
                            unsafe extern "C" fn(*const SlpsPsn, *mut libc::pid_t) -> i32,
                        >(pid_for_psn),
                    })
                }
            })
            .as_ref()
    }

    /// Whether the read-only front-process route resolved (both symbols).
    /// Independent of [`slps_available`] (dispatch may resolve without this
    /// and vice versa).
    pub fn slps_front_available() -> bool {
        slps_front_table().is_some()
    }

    /// Front-process PID via `_SLPSGetFrontProcess` + `GetProcessPID`.
    /// Reserved PIDs refused before return; nonzero OS statuses are `Err`
    /// with the code. Read-only; callable from any thread (same class as
    /// [`frontmost_app`]).
    pub fn slps_front_pid() -> Result<i32, String> {
        let table = slps_front_table()
            .ok_or_else(|| "SLPS front-process symbols unavailable".to_owned())?;
        let mut psn = SlpsPsn { high: 0, low: 0 };
        // SAFETY: resolved non-null symbol; valid out-pointer; status gates
        // the read.
        let status = unsafe { (table.get_front)(std::ptr::addr_of_mut!(psn)) };
        if status != 0 {
            return Err(format!("_SLPSGetFrontProcess: OS status {status}"));
        }
        let mut pid: libc::pid_t = 0;
        // SAFETY: resolved non-null symbol; PSN is a live local, PID pointer
        // is a valid out-pointer; status gates the read.
        let status = unsafe { (table.pid_for_psn)(&psn, std::ptr::addr_of_mut!(pid)) };
        if status != 0 {
            return Err(format!("GetProcessPID: OS status {status}"));
        }
        if pid <= 1 {
            return Err(format!("front-process pid {pid} is reserved; refusing"));
        }
        Ok(pid as i32)
    }

    /// Experimental corroborated focus preimage with provenance.
    /// Diagnostic-only: production preimage and agreement reads stay strict
    /// systemwide and never call this. The system-wide
    /// [`ax_focused_preimage_detailed`] route is tried first: when it
    /// succeeds its `(pid, wid)` returns with route
    /// [`super::PreimageRoute::Systemwide`]. The experimental fallback
    /// engages ONLY for the exactly observed system-wide service failure
    /// (see [`super::preimage_fallback_trigger`]): the independent
    /// read-only front-process PID above, required to equal the NSWorkspace
    /// frontmost observed before AND after (stable, never fabricated from
    /// workspace alone), plus the direct per-app legs on that PID in the
    /// canonical order — `AXFrontmost` BEFORE the window legs AND AFTER,
    /// both required `Some(true)` and stable, `AXFocusedWindow` joined to
    /// a nonzero WID (per-element timeout first), AX identity PID equal —
    /// plus a fresh title-free CG owner join. Any before/after
    /// disagreement is instability data that refuses (never a proven host
    /// claim), as is any PID disagreement, workspace instability mid-read,
    /// a missing/zero window, or a lost CG join, with the leg named (never
    /// a guess). No fallback when systemwide SUCCEEDS but disagrees; no
    /// dispatch, activation, taps, synthetic input, Space moves, or
    /// attribute writes on any path — the finite messaging timeouts (2s,
    /// as in the preimage) are the only AX setting touched. Every
    /// `AxElement` is constructed, used, and dropped on the calling thread
    /// (same thread-affinity contract as the preimage). Unproven: this
    /// route lacks acceptance and is never production evidence.
    pub fn ax_focused_preimage_evidence() -> Result<super::PreimageEvidence, String> {
        match ax_focused_preimage_detailed() {
            Ok((pid, wid)) => Ok(super::PreimageEvidence {
                pid,
                wid,
                route: super::PreimageRoute::Systemwide,
                detail: "systemwide AXFocusedApplication success".to_owned(),
            }),
            Err(system_err) if !super::preimage_fallback_trigger(&system_err) => Err(system_err),
            Err(system_err) => {
                let (ws_before, ws_bundle) = frontmost_app().ok_or_else(|| {
                    format!("workspace frontmost unreadable ({system_err}); refusing")
                })?;
                if ws_before <= 1 {
                    return Err(format!(
                        "workspace frontmost pid {ws_before} is reserved; refusing"
                    ));
                }
                let psn_pid = slps_front_pid().map_err(|e| format!("{e} ({system_err})"))?;
                if psn_pid != ws_before {
                    return Err(format!(
                        "SLPS front pid {psn_pid} != workspace frontmost pid {ws_before} ({system_err}); refusing without agreement"
                    ));
                }
                let app = AxElement::application(psn_pid).ok_or_else(|| {
                    format!("no AX element for pid {psn_pid} ({system_err}); refusing")
                })?;
                let app_timeout = ax_set_messaging_timeout(&app, 2.0);
                if app_timeout != 0 {
                    return Err(format!(
                        "frontmost application AX messaging timeout unset: {} ({system_err})",
                        ax_error_name(app_timeout)
                    ));
                }
                let mut ax_pid: libc::pid_t = 0;
                // SAFETY: live element; valid out-pointer; status gates read.
                let pid_err = unsafe {
                    app.inner
                        .pid(NonNull::new(std::ptr::addr_of_mut!(ax_pid)).expect("non-null"))
                };
                if pid_err.0 != 0 {
                    return Err(format!(
                        "frontmost AX identity pid unreadable: {} ({system_err})",
                        ax_error_name(pid_err.0)
                    ));
                }
                if ax_pid as i32 != psn_pid {
                    return Err(format!(
                        "AX identity pid {} != SLPS front pid {psn_pid} ({system_err}); refusing without agreement",
                        ax_pid
                    ));
                }
                // Canonical acquisition: frontmost BEFORE the window legs,
                // shared reader with the diagnose direct leg.
                let (front_before_status, front_before) = ax_frontmost_read(&app);
                if front_before != Some(true) {
                    return Err(format!(
                        "AXFrontmost before-window-legs {front_before_status} ({front_before:?}) for pid {psn_pid} ({system_err}); refusing"
                    ));
                }
                let window_value = app.copy_attribute("AXFocusedWindow").map_err(|code| {
                    format!(
                        "AXFocusedWindow unreadable: {} ({system_err})",
                        ax_error_name(code)
                    )
                })?;
                let window_inner: CFRetained<AXUIElement> = window_value
                    .downcast()
                    .map_err(|_| format!("AXFocusedWindow is not an AXUIElement ({system_err})"))?;
                let window = AxElement {
                    inner: window_inner,
                    _not_send: std::marker::PhantomData,
                };
                // Per-element messaging timeout precedes the join: a
                // refused timeout stops this candidate with its cause,
                // never an unbounded join.
                let wid = ax_window_join_with_timeout(&window)
                    .map_err(|e| format!("AXFocusedWindow join: {e} ({system_err})"))?;
                if wid == 0 {
                    return Err(format!("AX focused wid is 0 ({system_err}); refusing"));
                }
                // Canonical acquisition: frontmost AFTER the window legs;
                // both sides must read true/stable.
                let (front_after_status, front_after) = ax_frontmost_read(&app);
                if front_after != Some(true) {
                    return Err(format!(
                        "AXFrontmost after-window-legs {front_after_status} ({front_after:?}) for pid {psn_pid} ({system_err}); refusing without stability"
                    ));
                }
                let cg_owned = cg_window_list_basic()
                    .map(|list| list.iter().any(|w| w.wid == wid && w.pid == psn_pid as u32))
                    .map_err(|e| format!("CG owner join unreadable: {e} ({system_err})"))?;
                if !cg_owned {
                    return Err(format!(
                        "CG join disagrees: wid {wid} not owned by pid {psn_pid} ({system_err}); refusing"
                    ));
                }
                let (ws_after, _) = frontmost_app()
                    .ok_or_else(|| format!("workspace frontmost unreadable after corroboration ({system_err}); refusing"))?;
                if ws_after != ws_before {
                    return Err(format!(
                        "workspace frontmost moved during corroboration ({ws_before} -> {ws_after}); refusing"
                    ));
                }
                if !super::preimage_fallback_agrees(
                    psn_pid,
                    Some(ws_before),
                    Some(ws_after),
                    front_before,
                    front_after,
                    Some(ax_pid as i32),
                    Some(wid),
                    cg_owned,
                ) {
                    return Err(format!(
                        "fallback agreement recheck failed for pid {psn_pid} ({system_err}); refusing"
                    ));
                }
                Ok(super::PreimageEvidence {
                    pid: psn_pid,
                    wid: Some(wid),
                    route: super::PreimageRoute::SlpsFrontCorroborated,
                    detail: format!(
                        "systemwide ({system_err}) superseded by SLPS front pid {psn_pid} == workspace '{ws_bundle}' stable, AXFrontmost before+after true/stable, AXFocusedWindow wid {wid}, CG owned"
                    ),
                })
            }
        }
    }

    // -- Selected focus oracle (production): SLPS + NSWorkspace foreground,
    // direct per-app focused window --
    //
    // FOREGROUND = the read-only SLPS front-process PID (`_SLPSGetFrontProcess`
    // + `GetProcessPID`) agreeing with the NSWorkspace `frontmostApplication`
    // PID, observed before AND after the window legs (stability revalidation).
    // FOCUSED WINDOW = the direct per-app AX read on exactly that PID:
    // `AXFocusedWindow` joined via `_AXUIElementGetWindow`, falling back to
    // `AXMainWindow` only when the focused leg is unavailable/missing — then a
    // fresh title-free CG owner join on the selected `(pid, wid)`. The
    // system-wide `AXFocusedApplication` read is diagnostic-only (kept raw in
    // the diagnose legs) and `AXFrontmost` never gates: neither is queried
    // here. Every `AxElement` is constructed, used, and dropped on the calling
    // thread; every join carries its own finite messaging timeout first (a
    // refused timeout stops that leg with its cause, never an unbounded
    // join). No dispatch, activation, taps, synthetic input, Space moves, or
    // attribute writes on any path — the finite messaging timeouts (2s, as in
    // the preimage) are the only AX setting touched.

    /// Direct per-application focused-window read for exactly `pid`: the
    /// `AXFocusedWindow` join plus, only when that leg is
    /// unavailable/missing, the `AXMainWindow` fallback join, with the AX
    /// identity PID and the pure [`super::select_direct_window`] selection.
    /// No system-wide AX, no `AXFrontmost`: production selection over plain
    /// data via [`super::selected_focus_agrees`]. IDs and status names only.
    pub fn ax_direct_focused_read(pid: i32) -> super::DirectFocusRead {
        let blank = super::DirectFocusRead {
            pid,
            ax_pid: None,
            focused_status: "unreached".to_owned(),
            focused_wid: None,
            main_status: "unreached".to_owned(),
            main_wid: None,
            selected_wid: None,
            selected_source: "none".to_owned(),
        };
        if pid <= 1 {
            return super::DirectFocusRead {
                focused_status: "refused-reserved-pid".to_owned(),
                main_status: "refused-reserved-pid".to_owned(),
                ..blank
            };
        }
        let Some(app) = AxElement::application(pid) else {
            return super::DirectFocusRead {
                focused_status: "unavailable".to_owned(),
                main_status: "unavailable".to_owned(),
                ..blank
            };
        };
        if ax_set_messaging_timeout(&app, 2.0) != 0 {
            return super::DirectFocusRead {
                focused_status: "unreached (timeout unset)".to_owned(),
                main_status: "unreached (timeout unset)".to_owned(),
                ..blank
            };
        }
        let mut ax_pid_value: libc::pid_t = 0;
        // SAFETY: live element; valid out-pointer; status gates the read.
        let pid_err = unsafe {
            app.inner
                .pid(NonNull::new(std::ptr::addr_of_mut!(ax_pid_value)).expect("non-null"))
        };
        let ax_pid = if pid_err.0 == 0 {
            Some(ax_pid_value as i32)
        } else {
            None
        };
        // Focused leg first; main leg only fills a missing focused leg.
        // Each join carries its own per-element window timeout inside
        // [`ax_single_window_join`].
        let (focused_status, focused_wid) = ax_single_window_join(&app, "AXFocusedWindow");
        let (main_status, main_wid) = ax_single_window_join(&app, "AXMainWindow");
        let (selected_wid, selected_source) = super::select_direct_window(focused_wid, main_wid);
        super::DirectFocusRead {
            pid,
            ax_pid,
            focused_status,
            focused_wid,
            main_status,
            main_wid,
            selected_wid,
            selected_source: selected_source.to_owned(),
        }
    }

    /// Selected-oracle focus evidence with provenance: the SLPS front PID
    /// agreeing with the NSWorkspace frontmost before AND after the direct
    /// window legs, the direct per-app selection on that PID (focused, else
    /// main fallback), the AX identity agreement, and the fresh CG owner
    /// join. Genuine windowless (NoValue on both focused and main legs with
    /// stable frontmost) returns `Ok` with `wid: None`; the main fallback
    /// never proves no-client. Any foreground disagreement or instability, identity mismatch,
    /// missing/zero window, or lost CG join refuses with the leg named
    /// (never a guess). Production evidence; the raw system-wide read stays
    /// available separately for diagnosis only.
    pub fn ax_selected_focus_evidence() -> Result<super::PreimageEvidence, String> {
        ax_selected_focus_evidence_with(frontmost_app)
    }

    pub(crate) fn ax_selected_focus_evidence_with(
        mut frontmost: impl FnMut() -> Option<(i32, String)>,
    ) -> Result<super::PreimageEvidence, String> {
        let (ws_before, ws_bundle) =
            frontmost().ok_or_else(|| "workspace frontmost unreadable".to_owned())?;
        if ws_before <= 1 {
            return Err(format!(
                "workspace frontmost pid {ws_before} is reserved; refusing"
            ));
        }
        let slps_before = slps_front_pid()?;
        if slps_before != ws_before {
            return Err(format!(
                "SLPS front pid {slps_before} != workspace frontmost pid {ws_before}; refusing without agreement"
            ));
        }
        let read = ax_direct_focused_read(ws_before);
        match read.ax_pid {
            Some(ax_pid) if ax_pid == ws_before => {}
            other => {
                return Err(format!(
                    "AX identity pid {other:?} != frontmost pid {ws_before} (focused {} main {}); refusing without agreement",
                    read.focused_status, read.main_status
                ));
            }
        }
        let Some(wid) = read.selected_wid else {
            // Genuine windowless: only NoValue on BOTH legs proves no-client.
            // Main fallback is not none; unsupported/unreadable/stale stays
            // unknown. No extra AX query: reuse the already-read statuses
            // plus the existing frontmost revalidation below (minus the CG
            // join, which needs a wid).
            if read.focused_status == "kAXErrorNoValue"
                && read.main_status == "kAXErrorNoValue"
                && read.selected_source == "none"
            {
                let (ws_after, _) = frontmost().ok_or_else(|| {
                    "workspace frontmost unreadable after window legs; refusing".to_owned()
                })?;
                if ws_after != ws_before {
                    return Err(format!(
                        "workspace frontmost moved during direct read ({ws_before} -> {ws_after}); refusing"
                    ));
                }
                let slps_after = slps_front_pid()?;
                if slps_after != ws_before {
                    return Err(format!(
                        "SLPS front pid moved during direct read ({slps_before} -> {slps_after}); refusing"
                    ));
                }
                return Ok(super::PreimageEvidence {
                    pid: ws_before,
                    wid: None,
                    route: super::PreimageRoute::SlpsFrontDirectFocused,
                    detail: format!(
                        "SLPS front pid {slps_before} == workspace '{ws_bundle}' stable before+after, AXFocusedWindow kAXErrorNoValue + AXMainWindow kAXErrorNoValue, windowless"
                    ),
                });
            }
            return Err(format!(
                "direct focused window none for pid {ws_before} (focused {} main {}); refusing without a restorable wid",
                read.focused_status, read.main_status
            ));
        };
        if wid == 0 {
            return Err(format!(
                "direct focused wid is 0 for pid {ws_before}; refusing"
            ));
        }
        let cg_owned = cg_window_list_basic()
            .map(|list| {
                list.iter()
                    .any(|w| w.wid == wid && w.pid == ws_before as u32)
            })
            .map_err(|e| format!("CG owner join unreadable: {e}"))?;
        if !cg_owned {
            return Err(format!(
                "CG join disagrees: wid {wid} not owned by pid {ws_before}; refusing"
            ));
        }
        // Foreground revalidation AFTER the window legs: a move mid-read
        // refuses instead of joining a stale window to a new frontmost.
        let (ws_after, _) = frontmost().ok_or_else(|| {
            "workspace frontmost unreadable after window legs; refusing".to_owned()
        })?;
        if ws_after != ws_before {
            return Err(format!(
                "workspace frontmost moved during direct read ({ws_before} -> {ws_after}); refusing"
            ));
        }
        let slps_after = slps_front_pid()?;
        if slps_after != ws_before {
            return Err(format!(
                "SLPS front pid moved during direct read ({slps_before} -> {slps_after}); refusing"
            ));
        }
        if !super::selected_focus_agrees(
            ws_before as u32,
            wid,
            Some(slps_after),
            Some(ws_after),
            Some(wid),
            cg_owned,
        ) {
            return Err(format!(
                "selected agreement recheck failed for pid {ws_before} wid {wid}; refusing"
            ));
        }
        let (route, leg) = match read.selected_source.as_str() {
            "main" => (
                super::PreimageRoute::SlpsFrontDirectMain,
                format!(
                    "AXMainWindow wid {wid} (AXFocusedWindow {})",
                    read.focused_status
                ),
            ),
            _ => (
                super::PreimageRoute::SlpsFrontDirectFocused,
                format!("AXFocusedWindow wid {wid}"),
            ),
        };
        Ok(super::PreimageEvidence {
            pid: ws_before,
            wid: Some(wid),
            route,
            detail: format!(
                "SLPS front pid {slps_before} == workspace '{ws_bundle}' stable before+after, {leg}, CG owned"
            ),
        })
    }

    /// Fresh bounded focus confirmation for exactly one proven window: the
    /// `AXFocusedWindow` of `pid` must still join `wid` (nonzero) with
    /// per-element messaging timeouts, and the joined window's
    /// `AXFullScreen`/`AXFullscreen` state is returned. `Ok(None)` means the
    /// exact window is still focused but its fullscreen attribute is
    /// unreadable — the caller must fail closed. A different focused window,
    /// a windowless app, a reserved PID, a zero window, or an unreadable
    /// join is `Err` with the leg named. Read-only; no focus effects.
    pub fn ax_focused_window_state(pid: i32, wid: u32) -> Result<Option<bool>, String> {
        ax_fullscreen_focused_element(pid, wid).map(|window| ax_fullscreen_state(&window).ok())
    }

    /// The exact focused AX title; an unrelated focused window never joins.
    pub(crate) fn ax_exact_focused_window_title(pid: i32, wid: u32) -> Option<String> {
        let window = ax_fullscreen_focused_element(pid, wid).ok()?;
        ax_window_title(&window).ok().flatten()
    }

    fn ax_fullscreen_focused_element(pid: i32, wid: u32) -> Result<AxElement, String> {
        if pid <= 1 {
            return Err(format!("focused window pid {pid} is reserved; refusing"));
        }
        if wid == 0 {
            return Err("focused window wid is 0; refusing".to_owned());
        }
        let app = AxElement::application(pid)
            .ok_or_else(|| format!("focused window app pid {pid} unavailable"))?;
        let timeout = ax_set_messaging_timeout(&app, 2.0);
        if timeout != 0 {
            return Err(format!(
                "focused window app timeout unset: {}",
                ax_error_name(timeout)
            ));
        }
        let value = app
            .copy_attribute("AXFocusedWindow")
            .map_err(|code| format!("AXFocusedWindow unreadable: {}", ax_error_name(code)))?;
        let window_inner: CFRetained<AXUIElement> = value
            .downcast()
            .map_err(|_| "AXFocusedWindow is not an AXUIElement".to_owned())?;
        let window = AxElement {
            inner: window_inner,
            _not_send: std::marker::PhantomData,
        };
        let timeout = ax_set_messaging_timeout(&window, 2.0);
        if timeout != 0 {
            return Err(format!(
                "focused window timeout unset: {}",
                ax_error_name(timeout)
            ));
        }
        let fresh =
            ax_window_id_detailed(&window).map_err(|e| format!("AXFocusedWindow join: {e}"))?;
        if fresh != wid {
            return Err(format!(
                "AXFocusedWindow wid {fresh} != proven wid {wid}; refusing"
            ));
        }
        Ok(window)
    }

    // -- Owned probe window (AppKit boundary; main thread only) --

    /// Thread-affine native runloop wake (self-pipe runloop source),
    /// installable on any thread's current runloop: the main thread, the
    /// select owner, or a future app/input worker. `!Send + !Sync` via the
    /// retained CF objects (no `unsafe impl`): install, park, service, and
    /// drop on the owning thread only. Publisher threads never touch this —
    /// they hold the shareable [`super::MainWakeSignal`] clone from
    /// [`RunloopWake::signal_handle`] and call `signal()`.
    ///
    /// Race-closed protocol (causal identity, never timing): the publisher
    /// sets its sticky work flag FIRST and calls [`super::MainWakeSignal::signal`]
    /// SECOND; the parked thread snapshots
    /// [`super::MainWakeSignal::generation`] FIRST, takes the sticky state
    /// SECOND, and parks only when no work is pending. The park rechecks
    /// the generation before entering the runloop, so a signal-before-park
    /// never sleeps; a signal during the park arrives as a ready
    /// file-descriptor source (self-pipe byte) and returns promptly; a
    /// signal after the park returns is caught by the next sticky take.
    /// The generation only shortens the wait — sticky flags stay the work
    /// truth, and the pipe byte is a best-effort poke, never correctness.
    ///
    /// Host contract (Apple `CFRunLoop`, `CFFileDescriptor` docs): a pipe
    /// byte makes the file-descriptor source ready, and `run_in_mode` with
    /// `return_after_source_handled` returns when a source is handled — so
    /// a parked thread wakes immediately on signal while native sources on
    /// that runloop (display/Space notifications, AX observer sources, app
    /// events) keep servicing during the park. The runloop is passed only
    /// the remaining deadline, never a fixed slice: [`RunloopPark`] reports
    /// a handled source separately from the deadline.
    /// `CFRunLoopGetMain`/`CFRunLoopWakeUp`-style cross-thread sharing is
    /// deliberately avoided: no CF object crosses threads, so no `Send` /
    /// `Sync` impl is needed — only a shared owned pipe handle crosses
    /// (see [`super::MainWakeSignal`]).
    pub struct RunloopWake {
        signal: super::MainWakeSignal,
        read_fd: std::os::unix::io::OwnedFd,
        // Retained (never read): keeps the write end open for the whole
        // installed lifetime, so mid-run writes never hit EPIPE and the
        // reader never sees EOF. Shared with the signal, which keeps its
        // own clone for the same reason across teardown.
        #[allow(dead_code)]
        write_pipe: std::sync::Arc<std::os::unix::io::OwnedFd>,
        fd_ref: CFRetained<CFFileDescriptor>,
        source: CFRetained<CFRunLoopSource>,
    }

    /// One-shot self-pipe callback: intentionally empty. The byte stays
    /// queued until the owning thread's next `service_wake` (park entry
    /// or park return) drains and re-arms; keeping the callback minimal
    /// (no reads, no log, no panic) matches the observer callback policy
    /// (callback bodies never panic).
    unsafe extern "C-unwind" fn main_wake_callback(
        _fd: *mut CFFileDescriptor,
        _flags: CFOptionFlags,
        _info: *mut std::ffi::c_void,
    ) {
    }

    /// `F_SETNOSIGPIPE` from xnu `sys/fcntl.h` (value 73; absent from the
    /// pinned libc): marks a pipe fd so writes with no reader fail closed
    /// as `EPIPE` instead of raising `SIGPIPE`.
    const F_SETNOSIGPIPE: libc::c_int = 73;

    /// Set nonblocking (plus `NOSIGPIPE`, so a post-teardown write fails
    /// closed as `EPIPE` instead of killing the process) on an owned fd.
    /// Fails closed, closing nothing; the caller owns cleanup on error.
    fn set_nonblocking(fd: libc::c_int) -> Result<(), String> {
        // SAFETY: `fcntl` flag twiddle on a just-created owned pipe end;
        // checked returns, no memory access.
        unsafe {
            let flags = libc::fcntl(fd, libc::F_GETFL);
            if flags < 0 {
                return Err("runloop wake pipe flags unreadable".to_owned());
            }
            if libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) < 0 {
                return Err("runloop wake pipe nonblocking refused".to_owned());
            }
            if libc::fcntl(fd, F_SETNOSIGPIPE, 1) < 0 {
                return Err("runloop wake pipe nosigpipe refused".to_owned());
            }
        }
        Ok(())
    }

    impl RunloopWake {
        /// Install the self-pipe plus its runloop source on the calling
        /// thread's current runloop. Fails closed before touching runloop
        /// state when the pipe/CF setup refuses; any thread with a runloop
        /// may install (main, select owner, app/input worker).
        pub fn install() -> Result<Self, String> {
            Self::install_with_signal(super::MainWakeSignal::detached())
        }

        /// Install a wake for a signal already shared with publishers.
        /// A signal has one live owner; work published before installation
        /// remains sticky for the owner's first turn.
        pub(crate) fn install_with_signal(signal: super::MainWakeSignal) -> Result<Self, String> {
            let mut fds = [0 as libc::c_int; 2];
            // SAFETY: `pipe` writes two fresh fds into the stack array on
            // success; checked return before any other use.
            if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
                return Err("runloop wake pipe refused".to_owned());
            }
            // SAFETY: `pipe` succeeded, so both entries are fresh owned
            // fds; `OwnedFd` takes closes on every path below.
            let read_fd = unsafe { OwnedFd::from_raw_fd(fds[0]) };
            let write_fd = unsafe { OwnedFd::from_raw_fd(fds[1]) };
            if set_nonblocking(read_fd.as_raw_fd()).is_err()
                || set_nonblocking(write_fd.as_raw_fd()).is_err()
            {
                return Err("runloop wake pipe nonblocking refused".to_owned());
            }
            // SAFETY: maintained wrappers; `read_fd` is a valid owned pipe
            // end borrowed for the call only (`closeOnInvalidate=false`, so
            // CF never owns it); no context pointer; the callback never
            // panics.
            let fd_ref = unsafe {
                CFFileDescriptor::new(
                    None,
                    read_fd.as_raw_fd(),
                    false,
                    Some(main_wake_callback),
                    std::ptr::null(),
                )
            }
            .ok_or_else(|| "runloop wake descriptor refused".to_owned())?;
            fd_ref.enable_call_backs(kCFFileDescriptorReadCallBack);
            let Some(source) = CFFileDescriptor::new_run_loop_source(None, Some(&fd_ref), 0) else {
                return Err("runloop wake source refused".to_owned());
            };
            let rl = CFRunLoop::current().ok_or_else(|| "runloop wake unavailable".to_owned())?;
            // SAFETY: extern-static framework mode constant.
            let mode = unsafe { kCFRunLoopDefaultMode };
            rl.add_source(Some(&source), mode);
            let write_pipe = Arc::new(write_fd);
            signal.attach_pipe(Arc::clone(&write_pipe));
            Ok(Self {
                signal,
                read_fd,
                write_pipe,
                fd_ref,
                source,
            })
        }

        /// Shareable publisher signal for any thread (engine claim stores,
        /// effect-owner terminal finishes, observer callbacks).
        #[must_use]
        pub fn signal_handle(&self) -> super::MainWakeSignal {
            self.signal.clone()
        }

        /// Current wake generation (see [`super::MainWakeSignal`]).
        #[must_use]
        pub fn generation(&self) -> u64 {
            self.signal.generation()
        }

        /// Park the owning thread in its runloop until a publisher signals
        /// past `seen`, a runloop source is handled, or `deadline` actually
        /// elapses. Signal-before-park returns [`super::RunloopPark::Signaled`]
        /// without entering the runloop (deterministic fast path); a signal
        /// during the park returns promptly via the self-pipe source.
        /// Native sources keep servicing while parked; the caller re-takes
        /// its sticky state after every return, and `SourceHandled` is not
        /// a deadline. Never a condvar wait (that would stop servicing
        /// native notifications).
        pub fn park_until(&self, seen: u64, deadline: std::time::Instant) -> super::RunloopPark {
            self.park(seen, Some(deadline))
        }

        /// Like [`Self::park_until`], but with no host timer when there is
        /// no deadline. Native sources and explicit pokes still return.
        pub(crate) fn park(
            &self,
            seen: u64,
            deadline: Option<std::time::Instant>,
        ) -> super::RunloopPark {
            // Re-arm + drain BEFORE the generation recheck: an external
            // pump on this thread since the last park (loop-top
            // `pump_runloop_once(0)`, an AppKit event drain) may already
            // have handled the one-shot wake source outside any park —
            // empty callback, callbacks auto-disabled, poke byte still
            // queued. Entering the runloop in that state would sleep
            // deaf until the deadline. Servicing first closes the race
            // for every publisher: one signalling during the drain
            // advances the generation the recheck below observes (fast
            // path), and one signalling after it writes onto an armed
            // descriptor the runloop below handles promptly.
            self.service_wake();
            if self.signal.generation() != seen {
                return super::RunloopPark::Signaled;
            }
            let now = std::time::Instant::now();
            let seconds = match deadline {
                Some(deadline) if now >= deadline => return super::RunloopPark::TimedOut,
                Some(deadline) => (deadline - now).as_secs_f64(),
                // Core Foundation uses its infinite-timeout branch for
                // intervals above TIMER_INTERVAL_LIMIT, without a timer.
                None => f64::INFINITY,
            };
            objc2::rc::autoreleasepool(|_| {
                // SAFETY: extern-static default-mode read (same pattern as
                // `pump_runloop_once`); the static is a framework constant.
                // The park receives only the remaining deadline, so a
                // handled source returns early without shortening the bound.
                let mode = unsafe { kCFRunLoopDefaultMode };
                CFRunLoop::run_in_mode(mode, seconds, true);
            });
            self.service_wake();
            if self.signal.generation() != seen {
                super::RunloopPark::Signaled
            } else if deadline.is_some_and(|deadline| std::time::Instant::now() >= deadline) {
                super::RunloopPark::TimedOut
            } else {
                super::RunloopPark::SourceHandled
            }
        }

        /// Re-arm the one-shot descriptor callback, then drain every
        /// pending poke byte (coalesced bursts collapse here). Runs on
        /// the owning thread at every park entry (before the generation
        /// recheck, so an external pump that already consumed the
        /// one-shot source outside a park cannot leave the park deaf)
        /// and after every park return. Correctness never depends on
        /// the byte — the generation is the truth — so a drain/re-arm
        /// race only ever costs a redundant immediate park return and
        /// can never lose work: a signal landing during the drain
        /// either advances the generation the caller's recheck observes
        /// or writes its byte onto the just-armed descriptor.
        fn service_wake(&self) {
            self.fd_ref.enable_call_backs(kCFFileDescriptorReadCallBack);
            let mut buf = [0u8; 256];
            loop {
                // SAFETY: nonblocking read of the owned pipe end into a
                // stack buffer; `0`/negative ends the drain (EAGAIN when
                // empty, never EOF while a writer clone lives).
                let n = unsafe {
                    libc::read(self.read_fd.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len())
                };
                if n <= 0 {
                    break;
                }
            }
        }
    }

    impl Drop for RunloopWake {
        fn drop(&mut self) {
            // Teardown order: publishers join before the tile main function
            // returns (owner threads reaped, runtime shut down), so no new
            // signals race this close. Either side may still drop first by
            // construction: the signal's shared write clone keeps every
            // in-flight write valid, detaching here only stops future
            // pokes, and a write after the read end closes fails closed as
            // EPIPE (NOSIGPIPE, ignored).
            if let Some(rl) = CFRunLoop::current() {
                // SAFETY: extern-static default-mode read (same pattern as
                // `pump_runloop_once`); removal is best-effort teardown.
                let mode = unsafe { kCFRunLoopDefaultMode };
                rl.remove_source(Some(&self.source), mode);
            }
            self.fd_ref.invalidate();
            self.signal.detach_pipe();
        }
    }

    /// Main-thread-owned [`RunloopWake`]: installation keeps the existing
    /// main-thread-only contract, while the shared
    /// [`super::MainWakeSignal`] clone is what off-main publishers hold.
    /// The park keeps [`super::MainPark`]'s coarse contract (a handled
    /// native source without a signal still reports `TimedOut`; the main
    /// loop re-takes its sticky flags and re-parks within its own
    /// deadline). Worker installs use [`RunloopWake`] directly.
    pub struct MainRunloopWake {
        wake: RunloopWake,
    }

    impl MainRunloopWake {
        /// Install the self-pipe plus its runloop source on the calling
        /// (main) thread. Fails closed before touching notification or
        /// runloop state on any other thread, or when the pipe/CF setup
        /// refuses.
        pub fn install() -> Result<Self, String> {
            if objc2::MainThreadMarker::new().is_none() {
                return Err("main wake requires the main thread".to_owned());
            }
            Ok(Self {
                wake: RunloopWake::install()?,
            })
        }

        /// Test-only install on the calling thread's runloop (pure CF plus
        /// the pipe — no AppKit, no notification center — so headless test
        /// threads can prove the signal-to-park round trip without a main
        /// thread or a desktop).
        #[cfg(test)]
        pub(crate) fn install_for_test() -> Result<Self, String> {
            Ok(Self {
                wake: RunloopWake::install()?,
            })
        }

        /// Shareable publisher signal for off-main threads (engine claim
        /// stores, effect-owner terminal finishes, observer callbacks).
        #[must_use]
        pub fn signal_handle(&self) -> super::MainWakeSignal {
            self.wake.signal_handle()
        }

        /// Current wake generation (see [`super::MainWakeSignal`]).
        #[must_use]
        pub fn generation(&self) -> u64 {
            self.wake.generation()
        }

        /// Park the main thread until a publisher signals past `seen` or
        /// `deadline` elapses. Signal-before-park never enters the runloop;
        /// a signal during the park returns promptly via the self-pipe
        /// source; native sources keep servicing while parked and a handled
        /// source without a signal reports [`super::MainPark::TimedOut`]
        /// (the main loop re-takes its flags and re-parks).
        pub fn park_until(&self, seen: u64, deadline: std::time::Instant) -> super::MainPark {
            match self.wake.park_until(seen, deadline) {
                super::RunloopPark::Signaled => super::MainPark::Signaled,
                super::RunloopPark::SourceHandled | super::RunloopPark::TimedOut => {
                    super::MainPark::TimedOut
                }
            }
        }
    }

    /// Pump the current thread's runloop once, bounded, via the maintained
    /// `objc2-core-foundation` wrapper. The single `unsafe` is the
    /// extern-static default-mode read.
    pub fn pump_runloop_once(millis: u64) {
        let mode = unsafe { kCFRunLoopDefaultMode };
        CFRunLoop::run_in_mode(mode, millis.min(1000) as f64 / 1000.0, false);
    }

    /// Drain pending AppKit events without blocking: dequeue whatever is
    /// available (distant past = return immediately, never wait) and dispatch
    /// each through the application. Without this, machinery that arrives as
    /// application events — notably activation requests — is never serviced:
    /// the request reports sent while focus never transfers and AX focus
    /// legs fail. Bounded: at most 64 dequeues per call (`None` ends the
    /// drain early), zero sleep. Maintained `objc2-app-kit` wrappers only.
    pub fn drain_app_events(app: &objc2_app_kit::NSApplication) {
        drain_app_events_inner(app, false);
    }

    /// Same drain as [`drain_app_events`] plus downstream key-delivery
    /// counting into the process-local [`KeyCounts`] (helper fixture only:
    /// the owned probe window's own loop uses this so posted test chords
    /// are observable as AppKit delivery proof; every other caller keeps
    /// the non-counting drain and its counters stay zero and unread).
    pub fn drain_app_events_counted(app: &objc2_app_kit::NSApplication) {
        drain_app_events_inner(app, true);
    }

    fn drain_app_events_inner(app: &objc2_app_kit::NSApplication, count: bool) {
        use objc2_app_kit::NSEventMask;
        use objc2_foundation::{NSDate, NSDefaultRunLoopMode};
        // SAFETY: extern-static default-mode read (same pattern as
        // `pump_runloop_once`); the static is a framework constant.
        let mode = unsafe { NSDefaultRunLoopMode };
        let expiration = NSDate::distantPast();
        for _ in 0..64 {
            let event = app.nextEventMatchingMask_untilDate_inMode_dequeue(
                NSEventMask::Any,
                Some(&expiration),
                mode,
                true,
            );
            match event {
                Some(event) => {
                    if count {
                        count_key_event(&event);
                        count_mouse_event(&event);
                    }
                    app.sendEvent(&event)
                }
                None => break,
            }
        }
    }

    /// Downstream delivery counters for the owned helper's own key events
    /// (`input-session` fixture only): KeyDown/KeyUp carrying the probe
    /// keycode (`0x04`, the approved `h` chord position) bucketed by the
    /// device-independent modifier nibble (`(flags & 0x1E0000) >> 17`, 16
    /// buckets with bit0=Shift bit1=Ctrl bit2=Alt bit3=Cmd — the session
    /// reads exact/extra/plain classes off with its own want/mask), plus totals for all other keys (counts only, never
    /// codes). Process-local and cumulative; content-free by construction
    /// (no text, no titles, no non-probe codes).
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
    pub struct KeyCounts {
        pub h_down: [u64; 16],
        pub h_up: [u64; 16],
        pub other_down: u64,
        pub other_up: u64,
    }

    impl KeyCounts {
        const fn zero() -> Self {
            Self {
                h_down: [0; 16],
                h_up: [0; 16],
                other_down: 0,
                other_up: 0,
            }
        }
    }

    static KEY_COUNTS: std::sync::Mutex<KeyCounts> = std::sync::Mutex::new(KeyCounts::zero());

    fn count_key_event(event: &objc2_app_kit::NSEvent) {
        use objc2_app_kit::NSEventType;
        const PROBE_KEY: u16 = 0x04;
        const MOD_MASK: u64 = 0x001E_0000;
        let raw = event.r#type().0 as u64;
        let down = raw == NSEventType::KeyDown.0 as u64;
        let up = raw == NSEventType::KeyUp.0 as u64;
        if !down && !up {
            return;
        }
        let key_code = event.keyCode();
        let flags = event.modifierFlags().bits() as u64;
        let Ok(mut counts) = KEY_COUNTS.lock() else {
            return;
        };
        if key_code == PROBE_KEY {
            let bucket = ((flags & MOD_MASK) >> 17) as usize;
            if down {
                counts.h_down[bucket] += 1;
            } else {
                counts.h_up[bucket] += 1;
            }
        } else if down {
            counts.other_down += 1;
        } else {
            counts.other_up += 1;
        }
    }

    /// Cumulative downstream key-delivery snapshot for this process (the
    /// owned helper's own AppKit arrivals; the controller never enables
    /// counting so its snapshot stays zero). The holder diffs successive
    /// snapshots around each tagged post.
    #[must_use]
    pub fn key_counts_snapshot() -> KeyCounts {
        KEY_COUNTS
            .lock()
            .map(|counts| *counts)
            .unwrap_or(KeyCounts::zero())
    }

    /// Downstream mouse-delivery counters for the owned helper's own button
    /// events (click-receipt fixture only): left-button down/up arrivals as
    /// delivered to this process's AppKit event stream. Process-local and
    /// cumulative; content-free by construction (no positions, no titles).
    /// The holder diffs successive snapshots around one guarded click to
    /// prove the click passed through the click-through carrier above.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
    pub struct MouseCounts {
        pub left_down: u64,
        pub left_up: u64,
    }

    impl MouseCounts {
        const fn zero() -> Self {
            Self {
                left_down: 0,
                left_up: 0,
            }
        }
    }

    static MOUSE_COUNTS: std::sync::Mutex<MouseCounts> = std::sync::Mutex::new(MouseCounts::zero());

    fn count_mouse_event(event: &objc2_app_kit::NSEvent) {
        use objc2_app_kit::NSEventType;
        let raw = event.r#type().0 as u64;
        let down = raw == NSEventType::LeftMouseDown.0 as u64;
        let up = raw == NSEventType::LeftMouseUp.0 as u64;
        if !down && !up {
            return;
        }
        let Ok(mut counts) = MOUSE_COUNTS.lock() else {
            return;
        };
        if down {
            counts.left_down += 1;
        } else {
            counts.left_up += 1;
        }
    }

    /// Cumulative downstream mouse-delivery snapshot for this process (the
    /// owned helper's own AppKit arrivals; the controller never enables
    /// counting so its snapshot stays zero). The holder diffs successive
    /// snapshots around each guarded click.
    #[must_use]
    pub fn mouse_counts_snapshot() -> MouseCounts {
        MOUSE_COUNTS
            .lock()
            .map(|counts| *counts)
            .unwrap_or(MouseCounts::zero())
    }

    /// One owned Space-join self-action poll. Returns a stdout marker when a
    /// nonce-matching trigger was consumed (or `None` when no trigger is
    /// present). Acts SOLELY on the passed owned `window` — never a caller
    /// WID, never another process. Gates before any effect: the private
    /// session dir must verify (UID/`0700`/non-symlink, same as the
    /// controller side) and the window-server session must read unlocked
    /// (`CGSessionCopyCurrentDictionary` legs via [`session_state`]) —
    /// unknown/locked refuses with no effect and no consume. Steps: consume
    /// the request file once (never replayed), capture the
    /// `collectionBehavior` preimage, set `preimage | MoveToActiveSpace`,
    /// `makeKeyAndOrderFront` + self-activate, pump bounded for the
    /// window-server move, restore the exact preimage, verify, write the
    /// atomic result file echoing `{session nonce, request_id}`. A forged
    /// nonce body is ignored (left in place; the authenticated controller
    /// times out rather than this helper acting on it).
    fn poll_space_join_once(
        window: &objc2_app_kit::NSWindow,
        app: &objc2_app_kit::NSApplication,
        own_nonce: &str,
    ) -> Option<String> {
        use objc2_app_kit::NSWindowCollectionBehavior;
        // Same private-dir proof the controller holds before publishing: a
        // deviant dir fails this poll closed (no act, no consume).
        if crate::probe_target::ensure_private_session_dir().is_err() {
            return None;
        }
        // Session-lock gate immediately before acting: unknown or locked
        // refuses with no effect (never a blind activation under lock).
        if !session_state().unlocked() {
            return None;
        }
        let request = crate::probe_target::space_join_request_path(own_nonce);
        // Bounded regular-file read: no symlinks, plain file only, 4 KiB
        // cap (a mid-write partial body fails auth below and is left for a
        // later poll — never consumed, never deleted).
        let meta = std::fs::symlink_metadata(&request).ok()?;
        if meta.file_type().is_symlink() || !meta.is_file() {
            return None;
        }
        if meta.len() > 4096 {
            return None;
        }
        let body = std::fs::read_to_string(&request).ok()?;
        let request_id = match crate::probe_target::space_join_request_auth(&body, own_nonce) {
            Ok(id) => id,
            Err(_) => return None,
        };
        // Consume once before acting: a crash mid-action leaves no trigger
        // to replay and no result; the controller reports unknown rather
        // than this helper double-acting.
        let _ = std::fs::remove_file(&request);
        // SAFETY: live owned window + live app on the helper main thread,
        // maintained `objc2-app-kit` wrappers only; no foreign pointers.
        let preimage = window.collectionBehavior();
        let pre_bits = preimage.bits() as u64;
        let joined = preimage | NSWindowCollectionBehavior::MoveToActiveSpace;
        window.setCollectionBehavior(joined);
        window.makeKeyAndOrderFront(None);
        app.activate();
        objc2::rc::autoreleasepool(|_| {
            drain_app_events(app);
            pump_runloop_once(500);
        });
        window.setCollectionBehavior(preimage);
        objc2::rc::autoreleasepool(|_| {
            drain_app_events(app);
            pump_runloop_once(200);
        });
        let restored_bits = window.collectionBehavior().bits() as u64;
        let restored_ok = crate::probe_target::space_join_restored_ok(pre_bits, restored_bits);
        let result = crate::probe_target::SpaceJoinResult {
            nonce: own_nonce.to_owned(),
            request_id,
            preimage_bits: pre_bits,
            restored_bits,
            restored_verified: restored_ok,
        };
        let body = serde_json::to_string(&result).unwrap_or_default();
        if !body.is_empty() {
            // Unique temp per action (name carries nonce + request_id, both
            // exactly run-owned): `create_new` never truncates a survivor,
            // mode `0600` at creation, then atomic rename onto the result
            // path — no predictable remove-then-write race.
            let result_path = crate::probe_target::space_join_result_path(own_nonce);
            let tmp = result_path.with_extension("tmp");
            let _ = std::fs::remove_file(&tmp);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                if let Ok(mut file) = std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .open(&tmp)
                {
                    use std::io::Write;
                    if file.write_all(body.as_bytes()).is_ok() && file.sync_all().is_ok() {
                        let _ = std::fs::rename(&tmp, &result_path);
                    } else {
                        let _ = std::fs::remove_file(&tmp);
                    }
                }
            }
            #[cfg(not(unix))]
            {
                if std::fs::write(&tmp, &body).is_ok() {
                    let _ = std::fs::rename(&tmp, &result_path);
                }
            }
        }
        Some(body)
    }

    /// Owned probe window runner. Creates the window on the calling (main)
    /// thread with the given title (the caller's per-run nonce title),
    /// pumps the runloop until it is serviced, invokes `ready`, and
    /// only then applies the optional stall (so a hung target is a *live*
    /// unresponsive window, not a missing one). Never touches other windows.
    /// A nonzero `close_window_ms` closes only this window at that deadline
    /// past `ready` (owned teardown stimulus for the destroyed leg) while the
    /// process keeps running to its deadline.
    ///
    /// No explicit activation at spawn: the window is shown with `orderFront:`
    /// (never `makeKeyAndOrderFront:`) and the app never self-activates.
    /// Regular-policy launch may nevertheless acquire focus, so its holder
    /// captures the original preimage before spawning and restores it before
    /// the measured focus transfer. The default `Accessory` policy (no Dock
    /// icon) keeps background holders out of the Dock; the opt-in `regular_policy`
    /// fixture runs as `Regular`, intending the window server to report the
    /// helper as frontmost after an explicit SLPS focus dispatch
    /// (`focus-session` only — no activation API, self-activation, taps, or
    /// keys anywhere). Bundled helpers (running inside the signed helper
    /// `.app`) always take `Regular` regardless of the flag (decided by the
    /// helper binary from its own bundle ID): a bundled helper is a real
    /// user-visible app, not a background holder. Experimental, live
    /// unproven: whether full agreement actually holds is measured by the
    /// session, never assumed here.
    // Twelve flat fixture params (four opt-ins more than the lint threshold);
    // bundling them into a struct would churn the stub + helper binary for
    // no behavioral gain, so the lint is allowed here with this note.
    #[allow(clippy::too_many_arguments)]
    pub fn run_owned_probe_window(
        seconds: u64,
        hung_ms: u64,
        title: &str,
        fixed_size: bool,
        defer_window_ms: u64,
        close_window_ms: u64,
        regular_policy: bool,
        transient_panel_ms: u64,
        transient_sheet_ms: u64,
        space_join_poll: bool,
        origin: Option<(f64, f64)>,
        ready: &dyn Fn(),
    ) -> Result<(), String> {
        use objc2::MainThreadMarker;
        use objc2_app_kit::{
            NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSWindow,
            NSWindowStyleMask,
        };
        use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};

        let mtm = MainThreadMarker::new()
            .ok_or_else(|| "owned probe window must run on the main thread".to_owned())?;
        // SAFETY: fresh `alloc()` on the main thread; no pointers escape.
        let app = NSApplication::sharedApplication(mtm);
        if regular_policy {
            app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
        } else {
            app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
        }
        // Complete the launch sequence without entering `run`: a bare
        // `sharedApplication` plus manual runloop pumping shows the window at
        // the window-server level (CG sees it) but never registers the app
        // with the accessibility system (AX sees zero windows), which fails
        // every owned AX leg. `finishLaunching` publishes the AX hierarchy
        // while the manual bounded pump below keeps lifetime control. It does
        // not activate, so focus is never stolen.
        app.finishLaunching();
        // Deferred creation for the creation-notification leg: pump bounded
        // (events drained, runloop sliced) with no window yet, so a
        // pre-window observer deterministically covers the creation below.
        // Still no focus theft (nothing to show until the window exists).
        let defer_left = defer_window_ms.min(20_000);
        let defer_deadline = Instant::now() + Duration::from_millis(defer_left);
        while Instant::now() < defer_deadline {
            // Each pump iteration drains an autorelease pool: a manual pump
            // without one never finalizes deferred AppKit teardown (e.g. a
            // programmatic window close announces destruction but its surface
            // lingers), and leaks autoreleased objects for the whole run.
            // Real NSApplication loops drain per event; this is that hygiene
            // for the manual loop.
            objc2::rc::autoreleasepool(|_| {
                drain_app_events(&app);
                pump_runloop_once(50);
            });
        }
        let frame = {
            // Owned spawn-origin fixture: the helper positions only its own
            // window at creation (same self-action class as the Space-join
            // poll). A requested but non-finite origin refuses outright;
            // `None` keeps the legacy origin. Never clamped or guessed.
            let (ox, oy) = match origin {
                None => (200.0, 200.0),
                Some((x, y)) if x.is_finite() && y.is_finite() => (x, y),
                Some(_) => {
                    return Err("owned probe origin refused: non-finite AppKit origin".to_owned());
                }
            };
            NSRect::new(NSPoint::new(ox, oy), NSSize::new(480.0, 320.0))
        };
        // Fault control for the live partial-write leg: without `Resizable`
        // the window accepts AX position writes but refuses AX size writes,
        // so a frame transaction against it must restore the exact preimage.
        let style = NSWindowStyleMask::Titled
            | NSWindowStyleMask::Closable
            | NSWindowStyleMask::Miniaturizable
            | if fixed_size {
                NSWindowStyleMask::empty()
            } else {
                NSWindowStyleMask::Resizable
            };
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                mtm.alloc::<NSWindow>(),
                frame,
                style,
                NSBackingStoreType(2),
                false,
            )
        };
        window.setTitle(&NSString::from_str(title));
        window.orderFront(None);
        objc2::rc::autoreleasepool(|_| {
            pump_runloop_once(200);
        });
        ready();
        if hung_ms > 0 {
            std::thread::sleep(Duration::from_millis(hung_ms.min(20_000)));
        }
        // Owned transient fixtures (opt-in, disposable, helper-only): a
        // native `NSPanel` utility window (measured 2026-11-24:
        // `AXWindow`/`AXFloatingWindow`, no role spoof) and/or a true attached
        // sheet on the main owned window
        // (`beginSheet` with no completion work). Both open immediately after
        // `ready` and close only themselves at their deadline while the main
        // owned window stays alive to its seconds deadline. Markers carry
        // counts/visibility only, never titles.
        use objc2_app_kit::NSPanel;
        let panel: Option<objc2::rc::Retained<NSPanel>> = if transient_panel_ms > 0 {
            let panel_frame = NSRect::new(NSPoint::new(300.0, 300.0), NSSize::new(320.0, 180.0));
            let panel_style = NSWindowStyleMask::Titled
                | NSWindowStyleMask::Closable
                | NSWindowStyleMask::UtilityWindow;
            let created = NSPanel::initWithContentRect_styleMask_backing_defer(
                mtm.alloc::<NSPanel>(),
                panel_frame,
                panel_style,
                NSBackingStoreType(2),
                false,
            );
            created.setTitle(&NSString::from_str(&format!("{title} panel")));
            created.setFloatingPanel(true);
            created.orderFront(None);
            objc2::rc::autoreleasepool(|_| {
                pump_runloop_once(200);
            });
            let own_windows = cg_window_list_all()
                .map(|list| {
                    let me = std::process::id();
                    list.iter().filter(|w| w.pid == me).count()
                })
                .unwrap_or(usize::MAX);
            println!(
                "{}",
                serde_json::json!({"transient": "panel", "opened": true, "windows": own_windows, "visible": created.isVisible()})
            );
            let _ = std::io::Write::flush(&mut std::io::stdout());
            Some(created)
        } else {
            None
        };
        let sheet: Option<objc2::rc::Retained<NSWindow>> = if transient_sheet_ms > 0 {
            let sheet_frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(300.0, 140.0));
            let sheet_style = NSWindowStyleMask::Titled | NSWindowStyleMask::Closable;
            let created: objc2::rc::Retained<NSWindow> = unsafe {
                NSWindow::initWithContentRect_styleMask_backing_defer(
                    mtm.alloc::<NSWindow>(),
                    sheet_frame,
                    sheet_style,
                    NSBackingStoreType(2),
                    false,
                )
            };
            created.setTitle(&NSString::from_str(&format!("{title} sheet")));
            // SAFETY: live parent + live sheet in maintained wrappers; `None`
            // completion performs no work. Presents a true attached sheet
            // (native `AXSheet` role on the sheet element) without activation.
            window.beginSheet_completionHandler(&created, None);
            objc2::rc::autoreleasepool(|_| {
                pump_runloop_once(300);
            });
            let own_windows = cg_window_list_all()
                .map(|list| {
                    let me = std::process::id();
                    list.iter().filter(|w| w.pid == me).count()
                })
                .unwrap_or(usize::MAX);
            println!(
                "{}",
                serde_json::json!({"transient": "sheet", "opened": true, "windows": own_windows, "sheets": window.sheets().len()})
            );
            let _ = std::io::Write::flush(&mut std::io::stdout());
            Some(created)
        } else {
            None
        };
        // Owned teardown stimulus: close only this window at the deadline,
        // then keep running windowless until the seconds deadline or the
        // holder stop. Programmatic close of the owned window (no user
        // action, no other window touched). With a stall active the close
        // waits for the stall (documented); the session holder uses no stall
        // here, so the deadline is exact.
        let close_at = if close_window_ms > 0 {
            Some(Instant::now() + Duration::from_millis(close_window_ms.min(20_000)))
        } else {
            None
        };
        let mut closed = false;
        let panel_close_at = if transient_panel_ms > 0 {
            Some(Instant::now() + Duration::from_millis(transient_panel_ms.min(20_000)))
        } else {
            None
        };
        let sheet_close_at = if transient_sheet_ms > 0 {
            Some(Instant::now() + Duration::from_millis(transient_sheet_ms.min(20_000)))
        } else {
            None
        };
        let mut panel_closed = false;
        let mut sheet_closed = false;
        let deadline = Instant::now() + Duration::from_secs(seconds.clamp(1, 600));
        // Downstream delivery snapshots for the `input-session` fixture:
        // cumulative AppKit key arrivals printed on the stdout event pipe
        // every 500 ms (the holder diffs them around each tagged post).
        // Counting rides the counted drain below, so delivery proof shares
        // the exact dispatch path (never a side channel).
        let mut last_snapshot = Instant::now();
        // Public Space-join self-action poll (opt-in `--space-join` only):
        // the helper acts SOLELY on its own window below — never a caller
        // WID, never another process. Trigger is the per-run request file
        // (exact nonce match); the controller authenticates via the spawn
        // record before writing it, so this poll sees only owned triggers.
        // Semantics note (verified against maintained `objc2-app-kit` 0.3 +
        // AppKit `NSWindow.h`: `MoveToActiveSpace = 1<<1` with no
        // follows-every-switch guarantee in the header): treat as
        // move-on-activate (order-front + self-activate), never assume a
        // passive follow; the membership effect is proven harness-side via
        // SLS readback, never here.
        let space_join_nonce: Option<String> = if space_join_poll {
            title
                .strip_prefix(crate::probe_target::PROBE_WINDOW_TITLE_PREFIX)
                .map(|s| s.to_owned())
                .filter(|n| crate::ownership::validate_nonce(n).is_ok())
        } else {
            None
        };
        let mut last_join_poll = Instant::now()
            .checked_sub(Duration::from_secs(1))
            .unwrap_or_else(Instant::now);
        while Instant::now() < deadline {
            if let Some(own_nonce) = space_join_nonce.as_ref()
                && last_join_poll.elapsed() >= Duration::from_millis(100)
            {
                last_join_poll = Instant::now();
                if let Some(marker) = poll_space_join_once(&window, &app, own_nonce) {
                    println!("{marker}");
                    let _ = std::io::Write::flush(&mut std::io::stdout());
                }
            }
            if !closed
                && let Some(close_deadline) = close_at
                && Instant::now() >= close_deadline
            {
                window.close();
                closed = true;
                // First-party close report: execution proof, the window's own
                // visibility readback, plus the helper's own window-server
                // readback (own-PID window count after the close). The holder
                // awaits this marker AND an independent CG absence readback;
                // either alone proves nothing.
                let own_windows = cg_window_list_all()
                    .map(|list| {
                        let me = std::process::id();
                        list.iter().filter(|w| w.pid == me).count()
                    })
                    .unwrap_or(usize::MAX);
                println!(
                    "{}",
                    serde_json::json!({"closed": true, "windows": own_windows, "visible": window.isVisible(), "key_counts": key_counts_snapshot(), "mouse_counts": mouse_counts_snapshot()})
                );
                let _ = std::io::Write::flush(&mut std::io::stdout());
            }
            if !panel_closed
                && let (Some(panel_window), Some(panel_deadline)) = (panel.as_ref(), panel_close_at)
                && Instant::now() >= panel_deadline
            {
                // Timer closes only the owned transient panel; the main
                // owned window stays alive.
                panel_window.close();
                panel_closed = true;
                let own_windows = cg_window_list_all()
                    .map(|list| {
                        let me = std::process::id();
                        list.iter().filter(|w| w.pid == me).count()
                    })
                    .unwrap_or(usize::MAX);
                println!(
                    "{}",
                    serde_json::json!({"transient": "panel", "closed": true, "windows": own_windows, "visible": panel_window.isVisible()})
                );
                let _ = std::io::Write::flush(&mut std::io::stdout());
            }
            if !sheet_closed
                && let (Some(sheet_window), Some(sheet_deadline)) = (sheet.as_ref(), sheet_close_at)
                && Instant::now() >= sheet_deadline
            {
                // Timer dismisses only the owned attached sheet; the parent
                // owned window stays alive.
                window.endSheet(sheet_window);
                sheet_window.orderOut(None);
                sheet_closed = true;
                let own_windows = cg_window_list_all()
                    .map(|list| {
                        let me = std::process::id();
                        list.iter().filter(|w| w.pid == me).count()
                    })
                    .unwrap_or(usize::MAX);
                println!(
                    "{}",
                    serde_json::json!({"transient": "sheet", "closed": true, "windows": own_windows, "sheets": window.sheets().len()})
                );
                let _ = std::io::Write::flush(&mut std::io::stdout());
            }
            if last_snapshot.elapsed() >= Duration::from_millis(500) {
                last_snapshot = Instant::now();
                println!(
                    "{}",
                    serde_json::json!({"key_counts": key_counts_snapshot(), "mouse_counts": mouse_counts_snapshot()})
                );
                let _ = std::io::Write::flush(&mut std::io::stdout());
            }
            // Service application events (activation and friends) as well as
            // the bare runloop: focus machinery arrives as NSEvents, and a
            // pump that never dequeues them leaves activation parked.
            objc2::rc::autoreleasepool(|_| {
                drain_app_events_counted(&app);
                pump_runloop_once(50);
            });
        }
        Ok(())
    }

    // -- Active-border carrier fixture (public AppKit only, main thread) --
    //
    // Minimal reusable carrier: a borderless, nonactivating, click-through
    // `NSPanel` whose content view strokes the ring on the main thread
    // (`drawRect:`, no `CALayer` tree), ordered relative to its target with
    // public `orderWindow:relativeTo:`. Collection behavior is explicitly
    // `Managed` (never `CanJoinAllSpaces` / `FullScreenAuxiliary`), so the
    // carrier cannot draw over unrelated fullscreen/games: fullscreen and
    // Space departure hide it via the shared `active_border` fence plus an
    // explicit `orderOut:`. No SkyLight rendering anywhere here.

    #[repr(C)]
    struct BorderRingIvars {
        // f64 bit patterns: `update` restyles without recreating the view.
        width_bits: std::sync::atomic::AtomicU64,
        radius_bits: std::sync::atomic::AtomicU64,
        r_bits: std::sync::atomic::AtomicU64,
        g_bits: std::sync::atomic::AtomicU64,
        b_bits: std::sync::atomic::AtomicU64,
        draws: std::sync::atomic::AtomicU64,
    }

    impl BorderRingIvars {
        fn new(width: f64, radius: f64, r: f64, g: f64, b: f64) -> Self {
            use std::sync::atomic::AtomicU64;
            Self {
                width_bits: AtomicU64::new(width.to_bits()),
                radius_bits: AtomicU64::new(radius.to_bits()),
                r_bits: AtomicU64::new(r.to_bits()),
                g_bits: AtomicU64::new(g.to_bits()),
                b_bits: AtomicU64::new(b.to_bits()),
                draws: AtomicU64::new(0),
            }
        }

        fn store(&self, width: f64, radius: f64, r: f64, g: f64, b: f64) {
            use std::sync::atomic::Ordering;
            self.width_bits.store(width.to_bits(), Ordering::Relaxed);
            self.radius_bits.store(radius.to_bits(), Ordering::Relaxed);
            self.r_bits.store(r.to_bits(), Ordering::Relaxed);
            self.g_bits.store(g.to_bits(), Ordering::Relaxed);
            self.b_bits.store(b.to_bits(), Ordering::Relaxed);
        }

        fn load(&self) -> (f64, f64, f64, f64, f64) {
            use std::sync::atomic::Ordering;
            (
                f64::from_bits(self.width_bits.load(Ordering::Relaxed)),
                f64::from_bits(self.radius_bits.load(Ordering::Relaxed)),
                f64::from_bits(self.r_bits.load(Ordering::Relaxed)),
                f64::from_bits(self.g_bits.load(Ordering::Relaxed)),
                f64::from_bits(self.b_bits.load(Ordering::Relaxed)),
            )
        }
    }

    // SAFETY: plain-data ivars carried to `set_ivars` (same shape as
    // `DisplayChangeIvars` above); never dereferenced as an ObjC object.
    unsafe impl objc2::Encode for BorderRingIvars {
        const ENCODING: objc2::Encoding = objc2::Encoding::Object;
    }

    objc2::define_class! {
        // SAFETY: `NSView` subclass with no subclassing requirements beyond
        // the two drawing overrides below; no `Drop`; `drawRect:` strokes one
        // rounded rect only (no layout, no logging, no panics).
        #[unsafe(super(objc2_app_kit::NSView))]
        #[thread_kind = objc2::MainThreadOnly]
        #[ivars = Box<BorderRingIvars>]
        struct BorderRingView;

        // SAFETY: signatures match `isOpaque` and `drawRect:` exactly.
        impl BorderRingView {
            #[unsafe(method(isOpaque))]
            fn is_opaque(&self) -> bool {
                false
            }

            #[unsafe(method(drawRect:))]
            fn draw_rect(&self, _dirty: objc2_foundation::NSRect) {
                use std::sync::atomic::Ordering;
                self.ivars().draws.fetch_add(1, Ordering::Relaxed);
                let (width, radius, r, g, b) = self.ivars().load();
                if width <= 0.0 {
                    return;
                }
                let bounds = self.bounds();
                let inset = width / 2.0;
                let w = (bounds.size.width - 2.0 * inset).max(0.0);
                let h = (bounds.size.height - 2.0 * inset).max(0.0);
                let rect = objc2_foundation::NSRect::new(
                    objc2_foundation::NSPoint::new(
                        bounds.origin.x + inset,
                        bounds.origin.y + inset,
                    ),
                    objc2_foundation::NSSize::new(w, h),
                );
                let color =
                    objc2_app_kit::NSColor::colorWithCalibratedRed_green_blue_alpha(
                        r, g, b, 1.0,
                    );
                color.set();
                let path =
                    objc2_app_kit::NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
                        rect, radius, radius,
                    );
                path.setLineWidth(width);
                path.stroke();
            }
        }
    }

    // -- Reusable active-border carrier (public AppKit only, main thread) --
    //
    // A borderless, nonactivating, click-through `NSPanel` whose content view
    // strokes the ring on the main thread (`drawRect:`, no `CALayer` tree),
    // ordered relative to its target with public `orderWindow:relativeTo:`.
    // Collection behavior is explicitly `Managed` (never `CanJoinAllSpaces` /
    // `FullScreenAuxiliary`), so the carrier cannot draw over unrelated
    // fullscreen/games: fullscreen and Space departure hide it via the shared
    // `active_border` fence plus an explicit `orderOut:`. No SkyLight
    // rendering anywhere here. The bounded fixture holder
    // (`crate::border_session`) owns one handle per run; future
    // group-underlay/drop-overlay work reuses this handle, never a copy.

    /// Live system accent from the native source
    /// (`NSColor.controlAccentColor`, resolved to sRGB): RGB plus the
    /// quantized alpha byte the shared core theme gate consumes. `None` off
    /// the main thread, when the color-space conversion fails, or for
    /// non-finite components: the caller falls back to the configured colour
    /// (see `effective_color`). The ring always strokes an opaque calibrated
    /// colour; the accent alpha feeds the theme gate only, never the ring.
    pub fn border_system_accent() -> Option<crate::active_border::SystemAccent> {
        let _mtm = objc2::MainThreadMarker::new()?;
        let accent = objc2_app_kit::NSColor::controlAccentColor();
        let srgb = objc2_app_kit::NSColorSpace::sRGBColorSpace();
        let rgb = accent.colorUsingColorSpace(&srgb)?;
        let (r, g, b, a) = (
            rgb.redComponent(),
            rgb.greenComponent(),
            rgb.blueComponent(),
            rgb.alphaComponent(),
        );
        if ![r, g, b, a].iter().all(|v| v.is_finite()) {
            return None;
        }
        let byte = |v: f64| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        Some(crate::active_border::SystemAccent {
            color: (byte(r), byte(g), byte(b)),
            alpha: byte(a),
        })
    }

    /// Measured carrier flags: API readbacks, never desired-state claims.
    /// `ignores_mouse` alone is NOT physical click-through proof (the real
    /// click check stays parked until a helper click-receipt channel exists);
    /// it is reported so the fixture never claims more than the API shows.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct BorderCarrierFlags {
        /// `ignoresMouseEvents` readback (must be true).
        pub ignores_mouse: bool,
        /// `canBecomeKeyWindow` readback (must be false).
        pub can_key: bool,
        /// `canBecomeMainWindow` readback (must be false).
        pub can_main: bool,
        /// Collection behavior holds `Managed` and neither
        /// `CanJoinAllSpaces` nor `FullScreenAuxiliary`.
        pub collection_managed_only: bool,
        /// Window level (expected `Normal` = 0).
        pub level: i64,
    }

    /// Reusable active-border carrier handle: create/update/hide/destroy over
    /// one owned `NSPanel`.
    ///
    /// Main-thread confinement is structural, not conventional: every method
    /// that touches AppKit takes a [`objc2::MainThreadMarker`] (unforgeable
    /// off the main thread), and the held `Retained<NSPanel>` is `!Send +
    /// !Sync` (`NSWindow` is `MainThreadOnly`), so the handle cannot leave
    /// the creating thread. There is deliberately no `Drop` impl: teardown
    /// is the explicit [`BorderCarrier::destroy`], which consumes the handle
    /// so no AppKit call can follow the close.
    pub struct BorderCarrier {
        panel: objc2::rc::Retained<objc2_app_kit::NSPanel>,
        ring: objc2::rc::Retained<BorderRingView>,
        mtm: objc2::MainThreadMarker,
    }

    impl BorderCarrier {
        /// Create the carrier for `outer` (AppKit points, global coordinates)
        /// with `style` and the live `accent`. The panel starts hidden; the
        /// caller shows it with [`BorderCarrier::show_above`]. Fails closed
        /// on non-finite or degenerate geometry.
        pub fn create(
            mtm: objc2::MainThreadMarker,
            style: &crate::active_border::ActiveBorderStyle,
            outer: tiler_core::visual::VisualRect,
            accent: Option<crate::active_border::SystemAccent>,
            title: &str,
        ) -> Result<Self, String> {
            use objc2_app_kit::{
                NSBackingStoreType, NSPanel, NSWindowCollectionBehavior, NSWindowStyleMask,
            };
            use objc2_foundation::NSString;
            if ![outer.x, outer.y, outer.w, outer.h]
                .iter()
                .all(|v| v.is_finite())
                || outer.w <= 0.0
                || outer.h <= 0.0
            {
                return Err("carrier outer rect refused: non-finite or degenerate".to_owned());
            }
            let color = crate::active_border::effective_color(style, accent);
            // The maintained `initWithContentRect` wrapper is safe; only raw
            // `alloc`/class-definition sites need `unsafe`. Fresh `alloc()`
            // on the main thread; no pointer escapes, only this handle
            // retains the panel.
            let panel: objc2::rc::Retained<NSPanel> =
                NSPanel::initWithContentRect_styleMask_backing_defer(
                    mtm.alloc::<NSPanel>(),
                    border_nsrect((outer.x, outer.y, outer.w, outer.h)),
                    NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel,
                    NSBackingStoreType(2),
                    false,
                );
            panel.setTitle(&NSString::from_str(title));
            panel.setIgnoresMouseEvents(true);
            panel.setOpaque(false);
            panel.setHasShadow(false);
            panel.setBackgroundColor(Some(&objc2_app_kit::NSColor::clearColor()));
            panel.setCollectionBehavior(NSWindowCollectionBehavior::Managed);
            // SAFETY: `alloc` + direct ivars + superclass `initWithFrame:`
            // (the `define_class!` doc shape); the view lives as the
            // carrier's content view until `destroy`. Main-thread-only
            // allocation via the marker (this class is `MainThreadOnly`, so
            // bare `alloc()` is unavailable by design).
            let ring: objc2::rc::Retained<BorderRingView> = unsafe {
                let allocated =
                    mtm.alloc::<BorderRingView>()
                        .set_ivars(Box::new(BorderRingIvars::new(
                            style.width,
                            style.radius,
                            f64::from(color.0) / 255.0,
                            f64::from(color.1) / 255.0,
                            f64::from(color.2) / 255.0,
                        )));
                objc2::msg_send![super(allocated), initWithFrame: border_nsrect((0.0, 0.0, outer.w, outer.h))]
            };
            panel.setContentView(Some(ring.as_ref()));
            Ok(Self { panel, ring, mtm })
        }

        /// Show above `target_wid` (public ordering; never activation). The
        /// window number may belong to a foreign process: cross-process
        /// relative ordering is NOT assumed — the caller must read back the
        /// global CG order (see [`cg_carrier_above_target`]).
        pub fn show_above(&self, _mtm: objc2::MainThreadMarker, target_wid: isize) {
            self.panel.orderFront(None);
            self.panel
                .orderWindow_relativeTo(objc2_app_kit::NSWindowOrderingMode::Above, target_wid);
        }

        /// Frontmost within the panel level (public `orderFront:`, never
        /// activation, never relative to a foreign window). A fresh panel
        /// normally arrives frontmost, but a later `show_above` pinning it
        /// just above a low foreign window — or a newer foreign window —
        /// can leave it buried; this recovers the front without naming any
        /// foreign window. The caller still reads back the global CG order:
        /// frontmost is verified, never assumed.
        pub fn show_front(&self, _mtm: objc2::MainThreadMarker) {
            self.panel.orderFront(None);
        }

        /// Move and/or restyle the carrier: frame set plus ring restyle and
        /// redisplay. Fails closed on degenerate geometry (the previous frame
        /// is kept, never a guessed clamp).
        pub fn update(
            &self,
            _mtm: objc2::MainThreadMarker,
            style: &crate::active_border::ActiveBorderStyle,
            outer: tiler_core::visual::VisualRect,
            accent: Option<crate::active_border::SystemAccent>,
        ) -> Result<(), String> {
            if ![outer.x, outer.y, outer.w, outer.h]
                .iter()
                .all(|v| v.is_finite())
                || outer.w <= 0.0
                || outer.h <= 0.0
            {
                return Err("carrier update refused: non-finite or degenerate outer".to_owned());
            }
            let color = crate::active_border::effective_color(style, accent);
            self.panel
                .setFrame_display(border_nsrect((outer.x, outer.y, outer.w, outer.h)), true);
            self.ring.ivars().store(
                style.width,
                style.radius,
                f64::from(color.0) / 255.0,
                f64::from(color.1) / 255.0,
                f64::from(color.2) / 255.0,
            );
            self.ring.setNeedsDisplay(true);
            Ok(())
        }

        /// Fence hide: `orderOut:` (the caller reads back `is_visible`).
        pub fn hide(&self, _mtm: objc2::MainThreadMarker) {
            self.panel.orderOut(None);
        }

        /// Main-thread marker proof for pump-gated legs (the handle already
        /// confines to the creating thread; this re-proves it cheaply).
        pub fn main_thread(&self) -> objc2::MainThreadMarker {
            self.mtm
        }

        /// Current carrier frame in AppKit points (global coordinates).
        pub fn frame_points(&self) -> (f64, f64, f64, f64) {
            frame_tuple(self.panel.frame())
        }

        /// Backing-pixel rect of the current frame at the target screen's
        /// `backingScaleFactor`: target-coordinate points and backing scale
        /// stay explicit at every readback, never mixed. `None` refuses.
        pub fn backing_rect(&self, scale: f64) -> Option<crate::active_border::BackingRect> {
            let (x, y, w, h) = self.frame_points();
            crate::active_border::points_to_backing(
                tiler_core::visual::VisualRect { x, y, w, h },
                scale,
            )
        }

        /// `isVisible` readback.
        pub fn is_visible(&self) -> bool {
            self.panel.isVisible()
        }

        /// Carrier window number for CG joins.
        pub fn window_number(&self) -> i64 {
            self.panel.windowNumber() as i64
        }

        /// Ring `drawRect:` dispatches so far (stroke-path execution proof;
        /// not pixel proof).
        pub fn draws(&self) -> u64 {
            use std::sync::atomic::Ordering;
            self.ring.ivars().draws.load(Ordering::Relaxed)
        }

        /// Static flag readbacks (honest API evidence, not claims).
        pub fn flags(&self) -> BorderCarrierFlags {
            use objc2_app_kit::NSWindowCollectionBehavior;
            let behavior = self.panel.collectionBehavior();
            BorderCarrierFlags {
                ignores_mouse: self.panel.ignoresMouseEvents(),
                can_key: self.panel.canBecomeKeyWindow(),
                can_main: self.panel.canBecomeMainWindow(),
                collection_managed_only: behavior.contains(NSWindowCollectionBehavior::Managed)
                    && !behavior.contains(NSWindowCollectionBehavior::CanJoinAllSpaces)
                    && !behavior.contains(NSWindowCollectionBehavior::FullScreenAuxiliary),
                level: self.panel.level() as i64,
            }
        }

        /// Verified teardown: hide plus close. Consumes the handle so no
        /// AppKit call can follow the close.
        pub fn destroy(self, _mtm: objc2::MainThreadMarker) {
            self.panel.orderOut(None);
            self.panel.close();
        }
    }

    // -- Menu-bar workspace indicator (public AppKit only, main thread) --
    //
    // One variable-length status item whose BUTTON shows every existing
    // native Space in native order as ONE composited NSImage: plain
    // numbers, current distinctly highlighted, occupancy treatments
    // distinct even with icons off, pager miniature bands and optional
    // representative app icons (see the appearance policy in
    // `crate::workspace_indicator`). Groups are separated by a drawn
    // rule, never a clickable column. The image and the hit test consume
    // the SAME `SlotColumn` vector (`slot_columns`/`slot_at_x`), so a
    // painted number and its target can never drift. Each clickable slot
    // carries the immutable render-time binding (`IndicatorClick`: slot
    // kind, position, expected SID, UI generation, topology revision) in
    // the button's action target; the action hit-tests the click x and
    // forwards the verbatim binding over a bounded channel to the tile
    // controller, which resolves it against the CURRENT render generation
    // and a FRESH native row before submitting through the guarded engine
    // lane (see `crate::workspace_indicator::resolve_indicator_click`).
    // The action performs no AX, no snapshot, no logging — binding
    // forward only, dropped when the controller is not draining (bounded
    // backpressure, never a block inside the callback).
    //
    // Left click selects; a right click, Control-left click, or a
    // non-mouse/no-event activation (VoiceOver AXPress) opens the SAME
    // mirror menu by attaching it and performing one synthesized click.
    // The menu is NOT attached permanently (a permanent menu swallows
    // left clicks — the verified failure mode); it is detached ONLY in
    // `menuDidClose`, matching the verified WhichSpace v1.5.0
    // `showStatusMenu`/`menuDidClose` shape for macOS 27's out-of-process
    // status items. The menu items stay native NSMenuItems (pressable AX
    // mirror entries) with their own immutable per-row targets, so an
    // AXPress dispatches the identical binding. macOS 27 status-item
    // events can lose the button window's coordinates and modifier
    // flags, so the click path compensates with `NSEvent.mouseLocation`
    // converted from screen coordinates and the static
    // `NSEvent.modifierFlags` union (WhichSpace v1.5.0); older systems
    // keep the event's own `locationInWindow`/`modifierFlags`. The
    // image, slots and menu are rebuilt change-only by the controller
    // (one atomic `rebuild`), so a shrunken row can never leave a stale
    // clickable slot or item behind; teardown removes the item
    // explicitly. The status button carries a truthful accessibility
    // label naming every rendered group/slot (the image paints no
    // accessible text). No Dock icon (the tile controller already runs
    // accessory), no activation, no overlay, no polling of its own, no
    // numeric SF Symbols anywhere (representative icons are real app
    // icons or nothing).

    use crate::workspace_indicator::{
        AccessibleSlot, IndicatorClick, IndicatorMenuRow, IndicatorQuitLatch, IndicatorToggleClick,
        MINIATURE_BAND_H, QUIT_MENU_TAG, SpaceOccupancy, TOGGLE_TILING_MENU_TAG,
        indicator_accessibility_description, is_workspace_row_tag, segment_column_width,
        slot_columns, slot_columns_width,
    };
    use objc2_app_kit::{NSAccessibility, NSMenuDelegate, NSStringDrawing};
    use objc2_foundation::NSObjectProtocol;

    /// One indicator row (plain data in; the handle owns the drawn image,
    /// the slot map and the mirror menu items). `position` rides as the
    /// menu tag and slot identity (1-based render slot, unique across the
    /// whole item); `title` is the rendered menu/image text (the row's OWN
    /// group ordinal with an explicit `'?'` suffix if and only if
    /// occupancy is Unknown — see
    /// [`crate::workspace_indicator::segment_title`]);
    /// `icon` carries a pre-resolved 16pt app image when the icons flag is
    /// on (`None` renders the number alone — icons ride LEFT of the
    /// number, never replacing it); `click` is the immutable render-time
    /// binding the slot forwards verbatim; `occupancy` drives the painted
    /// appearance treatment (occupied = full-alpha bold, empty = dimmed
    /// regular, unknown = full-alpha regular plus the `'?'` title suffix
    /// with an explicit "unknown" tooltip — never conflated with empty)
    /// while `current` adds the bordered highlight orthogonally.
    /// `miniatures` carries the pager's drawable window rectangles for
    /// this Space in segment-band points (resolved colours included):
    /// rows without pager content carry none and render exactly as
    /// before. `separator` rows are pure group dividers between outputs:
    /// they carry position 0, an empty title, no miniatures, and never
    /// dispatch (the image draws a 1pt rule; they are untagged and
    /// excluded from slot targets. Menu group separators come from the
    /// portable menu rows, not from these strip rows).
    pub struct SegmentRow {
        pub position: usize,
        /// 1-based ordinal the row SHOWS within its own output group (the
        /// title and tooltip range read this, never the global slot).
        pub ordinal: usize,
        pub title: String,
        pub current: bool,
        pub enabled: bool,
        pub occupancy: SpaceOccupancy,
        pub icon: Option<objc2::rc::Retained<objc2_app_kit::NSImage>>,
        pub miniatures: Vec<crate::pager::MiniatureDraw>,
        pub separator: bool,
        /// True for one rendered unhomed fullscreen slot: fixed-width
        /// glyph, contextual tooltip/accessibility label, exact-surface
        /// click route, never an ordinal. Drawn title still arrives in
        /// `title`; this flag only drives geometry and naming.
        pub fullscreen: bool,
        pub click: IndicatorClick,
    }

    /// Live rendered-slot readback for fixtures and the live-proof
    /// harness: every field comes from the render that painted the image
    /// (title, slot, current, enabled, bold/icon/alpha treatment) plus the
    /// SAME shared geometry the hit test uses, converted to screen
    /// coordinates off the live status button. The occupancy word is the
    /// rendered verdict, so a drifted appearance contract fails loudly
    /// instead of passing on a stale model. `frame` is the painted slot's
    /// rect (item-local) converted to screen coordinates through the live
    /// status button.
    #[derive(Debug, Clone, PartialEq)]
    pub struct SegmentReadback {
        pub position: usize,
        pub title: String,
        pub current: bool,
        pub enabled: bool,
        pub occupancy: String,
        pub bold: bool,
        pub has_icon: bool,
        pub alpha: f64,
        pub frame: (f64, f64, f64, f64),
    }

    struct WorkspaceSegmentIvars {
        click: IndicatorClick,
        sender: std::sync::mpsc::SyncSender<IndicatorClick>,
    }

    // SAFETY: plain-data ivars carried to `set_ivars` (same shape as
    // `DisplayChangeIvars` above: an immutable click binding plus a channel
    // sender, never dereferenced as an ObjC object).
    unsafe impl objc2::Encode for WorkspaceSegmentIvars {
        const ENCODING: objc2::Encoding = objc2::Encoding::Object;
    }

    objc2::define_class! {
        // SAFETY: `NSObject` imposes no subclassing requirements and this
        // class implements no `Drop`; the action forwards the immutable
        // render-time binding over a bounded channel only (no AX, no
        // snapshot, no layout, no logging, no panics — a full channel
        // drops, never blocks). The sender is ignored: the binding was
        // fixed when the segment rendered, so a rebuild between render
        // and click cannot reinterpret the tap.
        #[unsafe(super(objc2_foundation::NSObject))]
        #[ivars = Box<WorkspaceSegmentIvars>]
        struct WorkspaceSegmentTarget;

        // SAFETY: the signature matches the
        // `workspaceIndicatorSegmentClicked:` selector installed below
        // (one `NSButton` argument, ignored in favour of the ivars).
        impl WorkspaceSegmentTarget {
            #[unsafe(method(workspaceIndicatorSegmentClicked:))]
            fn workspace_indicator_segment_clicked(&self, _sender: &objc2_app_kit::NSButton) {
                let _ = self
                    .ivars()
                    .sender
                    .try_send(self.ivars().click);
            }
        }
    }

    struct WorkspaceToggleIvars {
        click: IndicatorToggleClick,
        sender: std::sync::mpsc::SyncSender<IndicatorToggleClick>,
    }

    // SAFETY: plain-data ivars carried to `set_ivars` (same shape as
    // `WorkspaceSegmentIvars` above: an immutable render-time generation
    // binding plus a channel sender, never dereferenced as an ObjC
    // object).
    unsafe impl objc2::Encode for WorkspaceToggleIvars {
        const ENCODING: objc2::Encoding = objc2::Encoding::Object;
    }

    objc2::define_class! {
        // SAFETY: `NSObject` imposes no subclassing requirements and this
        // class implements no `Drop`; the action forwards the immutable
        // render-time binding over a bounded channel only (no AX, no
        // snapshot, no layout, no logging, no panics — a full channel
        // drops, never blocks). The sender is ignored: there is no
        // ordinal to reinterpret, and a rebuild between render and click
        // can only make the generation drift, never redirect the toggle.
        #[unsafe(super(objc2_foundation::NSObject))]
        #[ivars = Box<WorkspaceToggleIvars>]
        struct WorkspaceToggleTarget;

        // SAFETY: the signature matches the
        // `workspaceIndicatorToggleTilingClicked:` selector installed
        // below (one `NSMenuItem` argument, ignored in favour of the
        // ivars).
        impl WorkspaceToggleTarget {
            #[unsafe(method(workspaceIndicatorToggleTilingClicked:))]
            fn workspace_indicator_toggle_tiling_clicked(
                &self,
                _sender: &objc2_app_kit::NSMenuItem,
            ) {
                let _ = self.ivars().sender.try_send(self.ivars().click);
            }
        }
    }

    struct WorkspaceQuitIvars {
        latch: std::sync::Arc<IndicatorQuitLatch>,
    }

    // SAFETY: plain-data ivars carried to `set_ivars` (same shape as
    // `WorkspaceToggleIvars` above: a shared latch handle, never
    // dereferenced as an ObjC object).
    unsafe impl objc2::Encode for WorkspaceQuitIvars {
        const ENCODING: objc2::Encoding = objc2::Encoding::Object;
    }

    objc2::define_class! {
        // SAFETY: `NSObject` imposes no subclassing requirements and this
        // class implements no `Drop`; the action only requests the shared
        // sticky latch (no AX, no snapshot, no layout, no logging, no
        // panics). There is no binding to reinterpret: one target per
        // handle lifetime, so a rebuild can never redirect the pick.
        #[unsafe(super(objc2_foundation::NSObject))]
        #[ivars = Box<WorkspaceQuitIvars>]
        struct WorkspaceQuitTarget;

        // SAFETY: the signature matches the
        // `workspaceIndicatorQuitClicked:` selector installed below (one
        // `NSMenuItem` argument, ignored in favour of the ivars).
        impl WorkspaceQuitTarget {
            #[unsafe(method(workspaceIndicatorQuitClicked:))]
            fn workspace_indicator_quit_clicked(&self, _sender: &objc2_app_kit::NSMenuItem) {
                self.ivars().latch.request();
            }
        }
    }

    /// One rendered clickable slot: the immutable render-time binding plus
    /// the painted treatment facts read back by fixtures (never re-derived
    /// from pixels).
    #[derive(Debug, Clone, PartialEq)]
    struct RenderedSlot {
        click: IndicatorClick,
        group: usize,
        title: String,
        current: bool,
        enabled: bool,
        occupancy: SpaceOccupancy,
        bold: bool,
        has_icon: bool,
        alpha: f64,
    }

    /// One render's shared geometry plus aligned slot facts. `columns`
    /// includes divider columns, so `slots[index]` is `None` exactly where
    /// `columns[index].position` is `None`; drawing, hit testing and
    /// readbacks all index the SAME vector.
    #[derive(Debug, Clone, Default, PartialEq)]
    struct IndicatorRenderState {
        columns: Vec<crate::workspace_indicator::SlotColumn>,
        slots: Vec<Option<RenderedSlot>>,
    }

    struct IndicatorActionIvars {
        // Main-thread only (the class is built and used there); the borrow
        // never spans `performClick`, which may re-enter the action.
        render: std::cell::RefCell<IndicatorRenderState>,
        sender: std::sync::mpsc::SyncSender<IndicatorClick>,
        item: objc2::rc::Retained<objc2_app_kit::NSStatusItem>,
        menu: objc2::rc::Retained<objc2_app_kit::NSMenu>,
        /// Exact-run stop file watched while this menu tracks (`None`
        /// outside a launcher run): set once by
        /// [`WorkspaceIndicator::watch_stop_file`] before presentation.
        stop_file: std::cell::OnceCell<std::path::PathBuf>,
    }

    // SAFETY: plain-data ivars carried to `set_ivars` (the render state,
    // channel sender and retained handles are never encoded).
    unsafe impl objc2::Encode for IndicatorActionIvars {
        const ENCODING: objc2::Encoding = objc2::Encoding::Object;
    }

    /// macOS 27 hosts status items out of process, so their events can
    /// lose the button window's coordinates and modifier flags. Verified
    /// against WhichSpace v1.5.0 `WhichSpace/AppDelegate.swift`
    /// (`statusItemEventsArriveOutOfProcess`, `statusItemModifierFlags`,
    /// `statusItemLocation(in:)`).
    fn status_item_events_arrive_out_of_process() -> bool {
        objc2_foundation::NSProcessInfo::processInfo()
            .operatingSystemVersion()
            .majorVersion
            >= 27
    }

    fn status_item_modifier_flags(
        event: &objc2_app_kit::NSEvent,
    ) -> objc2_app_kit::NSEventModifierFlags {
        let flags = event.modifierFlags();
        if status_item_events_arrive_out_of_process() {
            flags.union(objc2_app_kit::NSEvent::modifierFlags_class())
        } else {
            flags
        }
    }

    /// Item-local click x. On macOS 27 the event's own window coordinate
    /// is the button centre, so derive it from the live screen mouse
    /// position instead; older systems keep the event's coordinate.
    fn status_item_click_x(
        event: &objc2_app_kit::NSEvent,
        button: &objc2_app_kit::NSStatusBarButton,
        window: &objc2_app_kit::NSWindow,
        pointer: objc2_foundation::NSPoint,
    ) -> Option<(f64, f64)> {
        let in_window = if status_item_events_arrive_out_of_process() {
            window.convertPointFromScreen(pointer)
        } else {
            event.locationInWindow()
        };
        // AppKit can inset the image within the button even when the
        // requested status-item length equals the rendered image width.
        let image_rect = button.cell()?.imageRectForBounds(button.bounds());
        let button_x = button.convertPoint_fromView(in_window, None).x;
        Some((button_x, button_x - image_rect.origin.x))
    }

    objc2::define_class! {
        // SAFETY: `NSObject` imposes no subclassing requirements and this
        // class implements no `Drop`. The action schedules menu tracking
        // or forwards an immutable slot binding over a bounded channel;
        // a full channel drops the click rather than blocking AppKit.
        #[unsafe(super(objc2_foundation::NSObject))]
        #[ivars = Box<IndicatorActionIvars>]
        struct WorkspaceIndicatorAction;

        // SAFETY: the signature matches `workspaceIndicatorClicked:`
        // (one `NSStatusBarButton` argument; its geometry is the rendered
        // image's frame, and the slot map came from the same render).
        impl WorkspaceIndicatorAction {
            #[unsafe(method(workspaceIndicatorClicked:))]
            fn workspace_indicator_clicked(
                &self,
                button: &objc2_app_kit::NSStatusBarButton,
            ) {
                let Some(mtm) = objc2::MainThreadMarker::new() else {
                    return;
                };
                let event = objc2_app_kit::NSApplication::sharedApplication(mtm)
                    .currentEvent();
                // Any activation that is not a left mouse event (VoiceOver
                // AXPress arrives with no event or a non-mouse one) opens
                // the mirror menu; there is no pointer target to infer.
                let kind = event.as_deref().map(objc2_app_kit::NSEvent::r#type);
                let left_mouse_up = kind == Some(objc2_app_kit::NSEventType::LeftMouseUp);
                let modifiers = event.as_deref().map(status_item_modifier_flags);
                let menu_intent = !left_mouse_up
                    || modifiers.is_some_and(|flags| {
                        flags.contains(objc2_app_kit::NSEventModifierFlags::Control)
                    });
                let pointer = objc2_app_kit::NSEvent::mouseLocation();
                let window = button.window();
                let x = event
                    .as_deref()
                    .zip(window.as_deref())
                    .and_then(|(event, window)| status_item_click_x(event, button, window, pointer));
                let report = |outcome: &str, slot: Option<&RenderedSlot>| {
                    use std::io::Write;
                    let window_frame = window
                        .as_ref()
                        .map(|window| (window.windowNumber(), frame_tuple(window.frame())));
                    let screen = window
                        .as_ref()
                        .and_then(|window| window.screen())
                        .map(|screen| frame_tuple(screen.frame()));
                    let slot = slot.map(|slot| (slot.group, slot.click.position, slot.title.as_str()));
                    let event_token = if left_mouse_up {
                        "left-mouse-up"
                    } else if kind.is_some() {
                        "other"
                    } else {
                        "none"
                    };
                    let _ = writeln!(
                        std::io::stderr().lock(),
                        "tiler-macos dev indicator pointer event={event_token} modifiers={:#x} global=({:.1},{:.1}) button_and_image_x={x:?} window={window_frame:?} screen={screen:?} group_slot_label={slot:?} outcome={outcome}",
                        modifiers.map_or(0, |flags| flags.bits()), pointer.x, pointer.y,
                    );
                };
                if menu_intent {
                    report("menu-request", None);
                    use objc2_foundation::{NSArray, NSDefaultRunLoopMode, NSRunLoop};
                    let run_loop = NSRunLoop::currentRunLoop();
                    let selector = objc2::sel!(workspaceIndicatorPresentMenu:);
                    // SAFETY: This schedules our own selector with the
                    // NSStatusBarButton it expects on the same main run
                    // loop. AppKit retains both until delivery or cancel.
                    // Let AXPress reply before entering menu tracking;
                    // presenting inline blocks the accessibility request.
                    unsafe {
                        run_loop.cancelPerformSelector_target_argument(
                            selector,
                            self.as_ref(),
                            Some(button.as_ref()),
                        );
                        run_loop.performSelector_target_argument_order_modes(
                            selector,
                            self.as_ref(),
                            Some(button.as_ref()),
                            0,
                            &NSArray::from_slice(&[NSDefaultRunLoopMode]),
                        );
                    }
                    return;
                }
                let Some((_, image_x)) = x else {
                    report("no-button-geometry", None);
                    return;
                };
                let ivars = self.ivars();
                let render = ivars.render.borrow();
                let slot = crate::workspace_indicator::slot_index_at_x(&render.columns, image_x)
                    .and_then(|index| render.slots.get(index))
                    .and_then(Option::as_ref);
                let Some(slot) = slot else {
                    report("no-slot", None);
                    return;
                };
                // A disabled or unknown painted slot does not select.
                // The native menu preserves the existing guarded route
                // for slots with known targets but unknown occupancy.
                if !slot.enabled || slot.occupancy == SpaceOccupancy::Unknown {
                    report(if slot.enabled { "unknown" } else { "disabled" }, Some(slot));
                    return;
                }
                let submitted = ivars.sender.try_send(slot.click).is_ok();
                report(if submitted { "submitted" } else { "channel-refused" }, Some(slot));
            }

            #[unsafe(method(workspaceIndicatorPresentMenu:))]
            fn workspace_indicator_present_menu(&self, button: &objc2_app_kit::NSStatusBarButton) {
                let Some(mtm) = objc2::MainThreadMarker::new() else {
                    return;
                };
                let ivars = self.ivars();
                if ivars.item.menu(mtm).is_some() {
                    return;
                }
                // Attach only for presentation. A permanent menu swallows
                // left clicks; menuDidClose detaches after tracking ends,
                // including macOS 27's out-of-process presentation.
                ivars.item.setMenu(Some(&ivars.menu));
                // AppKit tracks this menu in a nested event-tracking run
                // loop, so the tile main loop cannot observe the exact-run
                // stop file there. The guard's common-mode timer does, and
                // cancels this exact menu so control returns to the bounded
                // stopped shutdown (terminal outcome publish). Fail closed
                // when a stop file exists but the poll refused: an untracked
                // blocking menu could starve graceful stop again.
                let stop_guard = IndicatorMenuStopGuard::install(
                    &ivars.menu,
                    ivars.stop_file.get().map(std::path::PathBuf::as_path),
                );
                if ivars.stop_file.get().is_some() && !stop_guard.is_armed() {
                    ivars.item.setMenu(None);
                    eprintln!(
                        "tiler-macos dev indicator menu refused reason=stop-poll-unavailable complete=false",
                    );
                    return;
                }
                // SAFETY: delivered only on the main run loop with the
                // status button retained across the tracking call.
                unsafe { button.performClick(None) };
            }
        }
    }

    struct MenuCloseIvars {
        item: objc2::rc::Retained<objc2_app_kit::NSStatusItem>,
    }

    // SAFETY: plain-data ivars carried to `set_ivars` (the retained status
    // item is kept alive by the handle too and never encoded).
    unsafe impl objc2::Encode for MenuCloseIvars {
        const ENCODING: objc2::Encoding = objc2::Encoding::Object;
    }

    objc2::define_class! {
        // SAFETY: `NSObject` subclass with no `Drop`; `menuDidClose:` only
        // detaches the mirror menu (an AppKit call, no AX, layout, logging
        // or panics) so left clicks return to the action.
        #[unsafe(super(objc2_foundation::NSObject))]
        #[thread_kind = objc2::MainThreadOnly]
        #[ivars = Box<MenuCloseIvars>]
        struct WorkspaceIndicatorMenuDelegate;

        // SAFETY: plain `NSObject` subclass; no extra requirements.
        unsafe impl NSObjectProtocol for WorkspaceIndicatorMenuDelegate {}

        // SAFETY: the method signature matches `NSMenuDelegate`.
        unsafe impl NSMenuDelegate for WorkspaceIndicatorMenuDelegate {
            #[unsafe(method(menuDidClose:))]
            fn menu_did_close(&self, _menu: &objc2_app_kit::NSMenu) {
                self.ivars().item.setMenu(None);
            }
        }
    }

    /// Stop-file poll cadence while the mirror menu tracks (milliseconds,
    /// main thread only): one `stat` per interval so an exact-run stop is
    /// noticed inside AppKit's nested event-tracking run loop, where the
    /// tile main loop is suspended.
    const INDICATOR_MENU_STOP_POLL_MS: u64 = 100;

    /// Main-thread callout context of one menu-tracking stop timer: the
    /// exact presented menu plus the run's stop file. Owned by
    /// [`IndicatorMenuStopGuard`]'s box; the timer is invalidated before
    /// the box is freed, so no callout can outlive it.
    struct IndicatorMenuStopContext {
        menu: objc2::rc::Retained<objc2_app_kit::NSMenu>,
        stop_file: std::path::PathBuf,
        /// Dev line already emitted (cancel retries stay silent).
        reported: std::cell::Cell<bool>,
    }

    /// One in-tracking stop poll: stat the exact run's stop file; when it
    /// appears, cancel this exact menu's tracking so `performClick`
    /// returns to the tile main loop, whose next iteration takes the
    /// ordinary bounded stopped shutdown (terminal outcome publish).
    /// Minimal by construction (one `exists`, one AppKit call, at most one
    /// dev line; no AX, no panic).
    unsafe extern "C-unwind" fn indicator_menu_stop_callback(
        _timer: *mut objc2_core_foundation::CFRunLoopTimer,
        info: *mut std::ffi::c_void,
    ) {
        if info.is_null() {
            return;
        }
        // SAFETY: `info` is the live `Box<IndicatorMenuStopContext>`
        // installed by `IndicatorMenuStopGuard::install`, reclaimed only
        // after this timer is invalidated on the main thread.
        let context = unsafe { &*(info as *const IndicatorMenuStopContext) };
        if !context.stop_file.exists() {
            return;
        }
        if !context.reported.replace(true) {
            use std::io::Write as _;
            let _ = writeln!(
                std::io::stderr().lock(),
                "tiler-macos dev indicator menu cancelled reason=stop-requested complete=true",
            );
        }
        // Retried every interval until tracking returns to the main loop:
        // a closed/untracked menu is a no-op, and `menuDidClose` detaches
        // it exactly as on any other close.
        context.menu.cancelTrackingWithoutAnimation();
    }

    /// Main-thread guard for exactly one menu presentation: a repeating
    /// timer in the run loop's COMMON modes (the default and
    /// event-tracking modes AppKit uses for menu tracking) so the
    /// exact-run stop file is observed while the tile main loop is
    /// suspended inside `performClick`. Dropped as soon as tracking
    /// returns, invalidating the timer before freeing its context.
    struct IndicatorMenuStopGuard {
        timer: Option<objc2_core_foundation::CFRetained<objc2_core_foundation::CFRunLoopTimer>>,
        context: *mut IndicatorMenuStopContext,
    }

    impl IndicatorMenuStopGuard {
        /// Arm for `menu`'s presentation; unarmed when the run has no exact
        /// stop file (non-product runs keep the plain path) or when the
        /// timer/run loop setup refuses (the presentation site then fails
        /// closed rather than track a menu that could starve a stop).
        fn install(menu: &objc2_app_kit::NSMenu, stop_file: Option<&std::path::Path>) -> Self {
            let unarmed = Self {
                timer: None,
                context: std::ptr::null_mut(),
            };
            let Some(stop_file) = stop_file else {
                return unarmed;
            };
            use objc2_core_foundation::{
                CFAbsoluteTimeGetCurrent, CFRunLoop, CFRunLoopTimer, CFRunLoopTimerContext,
                kCFRunLoopCommonModes,
            };
            let context = Box::into_raw(Box::new(IndicatorMenuStopContext {
                menu: objc2::rc::Retained::from(menu),
                stop_file: stop_file.to_path_buf(),
                reported: std::cell::Cell::new(false),
            }));
            // SAFETY: plain CF context record; `retain`/`release` are
            // `None`, so CF only copies the record and never touches
            // `info` outside the callout.
            let mut cf_context = CFRunLoopTimerContext {
                version: 0,
                info: context.cast(),
                retain: None,
                release: None,
                copyDescription: None,
            };
            // SAFETY: the callout only dereferences the live context box
            // (freed by the guard after invalidation); the fire date is
            // now, so a stop published before presentation is observed on
            // the first pass instead of one interval later.
            let timer = unsafe {
                CFRunLoopTimer::new(
                    None,
                    CFAbsoluteTimeGetCurrent(),
                    INDICATOR_MENU_STOP_POLL_MS as f64 / 1000.0,
                    0,
                    0,
                    Some(indicator_menu_stop_callback),
                    &mut cf_context,
                )
            };
            let (Some(timer), Some(rl)) = (timer, CFRunLoop::current()) else {
                // SAFETY: no timer was installed, so no callout can read
                // the box.
                unsafe { drop(Box::from_raw(context)) };
                return unarmed;
            };
            // SAFETY: extern-static common-mode read (same pattern as the
            // runloop wake source); the static is a framework constant.
            let mode = unsafe { kCFRunLoopCommonModes };
            rl.add_timer(Some(&timer), mode);
            Self {
                timer: Some(timer),
                context,
            }
        }

        /// Whether the in-tracking stop poll actually armed (only then may a
        /// run with a stop file present a menu).
        fn is_armed(&self) -> bool {
            self.timer.is_some()
        }
    }

    impl Drop for IndicatorMenuStopGuard {
        fn drop(&mut self) {
            if let Some(timer) = self.timer.as_ref() {
                timer.invalidate();
                if let Some(rl) = objc2_core_foundation::CFRunLoop::current() {
                    // SAFETY: extern-static common-mode read (same pattern
                    // as install); removal is best-effort teardown.
                    let mode = unsafe { objc2_core_foundation::kCFRunLoopCommonModes };
                    rl.remove_timer(Some(timer), mode);
                }
            }
            if !self.context.is_null() {
                // SAFETY: every path above invalidated the timer first (or
                // never installed one), so no callout can read the box.
                unsafe { drop(Box::from_raw(self.context)) };
            }
        }
    }

    /// Owned menu-bar indicator handle: one status item, its single drawn
    /// image, its on-demand mirror menu, the button's action target (slot
    /// map) and the menu items' per-row click targets. Main-thread
    /// confinement is structural (same shape as [`BorderCarrier`]):
    /// creation and every method take or hold a
    /// [`objc2::MainThreadMarker`]. The image/slot/menu sets are rebuilt
    /// atomically by [`WorkspaceIndicator::rebuild`] and held here (AppKit
    /// control targets and menu delegates are not retained by AppKit), so
    /// no click can outlive its render. No `Drop` impl: teardown is the
    /// explicit [`WorkspaceIndicator::destroy`], which consumes the
    /// handle.
    pub struct WorkspaceIndicator {
        item: objc2::rc::Retained<objc2_app_kit::NSStatusItem>,
        menu: objc2::rc::Retained<objc2_app_kit::NSMenu>,
        native_capability_notice: Option<(String, objc2::rc::Retained<objc2_app_kit::NSMenuItem>)>,
        toggle_sender: std::sync::mpsc::SyncSender<IndicatorToggleClick>,
        /// Menu row targets, retained because `NSMenuItem` targets are
        /// weak references; the items live in `menu`, so the objects must
        /// outlive every menu interaction.
        #[allow(dead_code)]
        targets: std::cell::RefCell<Vec<objc2::rc::Retained<WorkspaceSegmentTarget>>>,
        toggle_target: std::cell::RefCell<Option<objc2::rc::Retained<WorkspaceToggleTarget>>>,
        /// The one Quit target for the handle lifetime: it requests the
        /// shared sticky latch, so rebuilds never mint a fresh target.
        quit_target: objc2::rc::Retained<WorkspaceQuitTarget>,
        action_target: objc2::rc::Retained<WorkspaceIndicatorAction>,
        /// `NSMenu` delegate, retained because `NSMenu` holds it weakly;
        /// it only detaches the on-demand menu after tracking.
        #[allow(dead_code)]
        menu_delegate: objc2::rc::Retained<WorkspaceIndicatorMenuDelegate>,
        mtm: objc2::MainThreadMarker,
    }

    /// Status-image height (AppKit points): the menu-bar item working
    /// height (AltTab v11.10.2 `Menubar.swift` notes `NSStatusBar.thickness`
    /// stays 22pt even where the visible menu bar is taller). Compact
    /// enough for the menu bar, wide enough for two-digit ordinals plus a
    /// 16pt icon. Column widths share
    /// [`crate::workspace_indicator::segment_column_width`] with the pager
    /// band layout; the 8pt miniature band shares
    /// [`crate::workspace_indicator::MINIATURE_BAND_H`].
    const SEGMENT_HEIGHT: f64 = 22.0;
    /// Group-divider column width (AppKit points): a narrow non-clickable
    /// rule between output groups, wide enough to read as a boundary
    /// without consuming a segment slot.
    const SEPARATOR_WIDTH: f64 = 7.0;
    /// Icon side and insets inside a slot column (AppKit points).
    const ICON_SIDE: f64 = 16.0;
    const ICON_INSET: f64 = 3.0;
    const ICON_GAP: f64 = 2.0;
    /// Truthful status-button accessibility help (the label names the
    /// rendered groups; this names the two activation routes).
    const INDICATOR_AX_HELP: &str =
        "Left-click selects a workspace; right-click or Control-click opens the workspace menu.";

    impl WorkspaceIndicator {
        /// Create the status item and wire the action target (bounded
        /// click channel; the controller drains it every cadence). The
        /// button starts with `title`, an empty image and NO attached
        /// menu; the caller fills both with
        /// [`WorkspaceIndicator::rebuild`]. The mirror menu is attached
        /// only for the duration of an alternate click and detached in
        /// `menuDidClose`, so left clicks stay on the action path.
        pub fn create(
            mtm: objc2::MainThreadMarker,
            title: &str,
            clicks: std::sync::mpsc::SyncSender<IndicatorClick>,
            toggles: std::sync::mpsc::SyncSender<IndicatorToggleClick>,
            quits: std::sync::Arc<IndicatorQuitLatch>,
        ) -> Result<Self, String> {
            use objc2::runtime::ProtocolObject;
            use objc2_foundation::NSString;
            let bar = objc2_app_kit::NSStatusBar::systemStatusBar();
            let item = bar.statusItemWithLength(objc2_app_kit::NSVariableStatusItemLength);
            let menu: objc2::rc::Retained<objc2_app_kit::NSMenu> =
                objc2_app_kit::NSMenu::initWithTitle(
                    mtm.alloc::<objc2_app_kit::NSMenu>(),
                    &NSString::from_str("OmniTiler Workspaces"),
                );
            // The rows carry their own explicit enabled verdict (past-nine
            // ordinals and unbound spares must stay refused), so AppKit's
            // auto-enabling must never override `setEnabled(false)`.
            menu.setAutoenablesItems(false);
            let native_capability_notice =
                crate::workspace_indicator::native_capability_notice(macos_major()).map(|text| {
                    // SAFETY: a disabled notice has no action selector or target.
                    let item = unsafe {
                        objc2_app_kit::NSMenuItem::initWithTitle_action_keyEquivalent(
                            mtm.alloc(),
                            &NSString::from_str(&text),
                            None,
                            &NSString::from_str(""),
                        )
                    };
                    item.setEnabled(false);
                    (text, item)
                });
            // One action target survives every render: the rebuild swaps
            // its slot map under the same retained object, so the button's
            // target can never dangle between renders.
            let allocated = WorkspaceIndicatorAction::alloc();
            // SAFETY: ivars set directly, then the superclass `init` (the
            // `define_class!` doc shape, same as the display observer); the
            // render state, bounded sender and retained item/menu are plain
            // data, never encoded.
            let action_target: objc2::rc::Retained<WorkspaceIndicatorAction> = unsafe {
                objc2::msg_send![
                    super(allocated.set_ivars(Box::new(IndicatorActionIvars {
                        render: std::cell::RefCell::new(IndicatorRenderState::default()),
                        sender: clicks,
                        item: item.clone(),
                        menu: menu.clone(),
                        stop_file: std::cell::OnceCell::new(),
                    }))),
                    init
                ]
            };
            let allocated = mtm.alloc::<WorkspaceIndicatorMenuDelegate>();
            // SAFETY: ivars set directly, then the superclass `init`; the
            // retained item is plain data, never encoded.
            let menu_delegate: objc2::rc::Retained<WorkspaceIndicatorMenuDelegate> = unsafe {
                objc2::msg_send![
                    super(allocated.set_ivars(Box::new(MenuCloseIvars { item: item.clone() }))),
                    init
                ]
            };
            // NSMenu holds its delegate weakly, so the handle retains it.
            let delegate_ref: &ProtocolObject<dyn NSMenuDelegate> =
                ProtocolObject::from_ref(&*menu_delegate);
            menu.setDelegate(Some(delegate_ref));
            if let Some(button) = item.button(mtm) {
                // Title and tooltip ride the status bar button (the direct
                // `NSStatusItem` title/tooltip setters are deprecated).
                button.setTitle(&NSString::from_str(title));
                button.setToolTip(Some(&NSString::from_str("OmniTiler workspaces")));
                // SAFETY: the action target is retained by the handle for
                // the whole item lifetime (NSControl does not retain it);
                // the selector matches the `define_class!` method above.
                unsafe {
                    use objc2::sel;
                    let target_ptr: *const WorkspaceIndicatorAction = &*action_target;
                    let target: &objc2::runtime::AnyObject =
                        &*target_ptr.cast::<objc2::runtime::AnyObject>();
                    button.setTarget(Some(target));
                    button.setAction(Some(sel!(workspaceIndicatorClicked:)));
                }
                button.sendActionOn(
                    objc2_app_kit::NSEventMask::LeftMouseUp
                        | objc2_app_kit::NSEventMask::RightMouseUp,
                );
                button.setAccessibilityHelp(Some(&NSString::from_str(INDICATOR_AX_HELP)));
            }
            // One Quit target for the whole handle lifetime, built like
            // the action target above: it only ever requests the shared
            // sticky latch, so rebuilds reuse it instead of minting new
            // targets (and no pick can be lost to a full queue).
            let allocated = WorkspaceQuitTarget::alloc();
            // SAFETY: ivars set directly, then the superclass `init`
            // (same shape as the per-rebuild toggle target); the shared
            // latch handle is plain data, never dereferenced as an ObjC
            // object.
            let quit_target: objc2::rc::Retained<WorkspaceQuitTarget> = unsafe {
                objc2::msg_send![
                    super(allocated.set_ivars(Box::new(WorkspaceQuitIvars { latch: quits }))),
                    init
                ]
            };
            Ok(Self {
                item,
                menu,
                native_capability_notice,
                toggle_sender: toggles,
                targets: std::cell::RefCell::new(Vec::new()),
                toggle_target: std::cell::RefCell::new(None),
                quit_target,
                action_target,
                menu_delegate,
                mtm,
            })
        }

        /// Bind the exact run's stop file to menu presentation: while the
        /// mirror menu tracks, a common-mode main-thread timer stats this
        /// file and cancels that menu on the stop, so the bounded stopped
        /// shutdown still publishes the terminal outcome. First call wins
        /// (one path per run); later calls are no-ops.
        pub fn watch_stop_file(&self, stop_file: std::path::PathBuf) {
            let _ = self.action_target.ivars().stop_file.set(stop_file);
        }

        /// Retitle the status item through its button (the direct item
        /// setter is deprecated). Production renders clear this: the drawn
        /// image carries every ordinal, and stale button text must never
        /// overlap it.
        pub fn set_title(&self, _mtm: objc2::MainThreadMarker, title: &str) {
            use objc2_foundation::NSString;
            if let Some(button) = self.item.button(self.mtm) {
                button.setTitle(&NSString::from_str(title));
            }
        }

        /// Disarm every clickable route while preserving the painted item.
        /// A mixed-revision hold keeps the existing status item (never a
        /// transient removal) but no stale render may dispatch: the image
        /// slot map is emptied so a hit test finds no target, and every
        /// mirror-menu item is disabled. The per-row/toggle target objects
        /// stay retained until the next rebuild removes the items that name
        /// them (NSMenuItem targets are unretained, so dropping them here
        /// would leave a closed or open menu dangling). The next accepted
        /// matching paint recreates both, re-arming every slot.
        pub fn disarm_inputs(&self) {
            self.action_target.ivars().render.borrow_mut().slots.clear();
            for item in self.menu.itemArray().iter() {
                // Separators carry no route and stay untouched; Quit
                // stays enabled: a stale workspace authority is no
                // reason to revise core Quit state, and the pick only
                // requests the sticky latch.
                if !item.isSeparatorItem() && item.tag() != QUIT_MENU_TAG {
                    item.setEnabled(false);
                }
            }
        }

        /// Rebuild the drawn status image AND the mirror menu from `rows`
        /// (native order in, native order out) in one call, so a shrunken
        /// row can never leave a stale clickable slot or item behind, and
        /// the menu can never disagree with the image. Current slots read
        /// bordered plus bold, occupied borderless bold full-alpha, empty
        /// borderless regular dimmed, unknown borderless regular
        /// full-alpha plus the `'?'` title suffix with an explicit
        /// "unknown" tooltip (never dimmed like empty, never bold like
        /// occupied unless also current); group ordinals past the armed
        /// `1..=9` range stay visible but disabled with a tooltip naming
        /// the missing route. Icons ride left of the number only when
        /// pre-resolved (`None` renders the plain number alone).
        /// `menu_rows` are the portable shared-menu rows for this same
        /// render (status, current toggle, defaults, output groups,
        /// Settings, Quit, in core display order): workspace rows pair
        /// with `rows` by captured position, never by display order,
        /// fixed rows render from the portable verdicts.
        pub fn rebuild(
            &self,
            _mtm: objc2::MainThreadMarker,
            rows: &[SegmentRow],
            menu_rows: &[IndicatorMenuRow],
        ) {
            use objc2::rc::Retained;
            // Fresh per-row targets: every mirror menu item shares its
            // row's target (target-action allows multiple senders), and
            // the handle retains the set so no AX press can outlive its
            // render. The previous set is replaced only after the new menu
            // and image install, so a click mid-rebuild still forwards a
            // complete binding. The image itself needs no per-row targets:
            // one action target hit-tests the shared slot map.
            let mut targets: Vec<Retained<WorkspaceSegmentTarget>> = Vec::with_capacity(rows.len());
            for row in rows.iter().filter(|row| !row.separator) {
                let allocated: objc2::rc::Allocated<WorkspaceSegmentTarget> =
                    WorkspaceSegmentTarget::alloc();
                // SAFETY: ivars set directly, then the superclass `init`
                // (the `define_class!` doc shape, same as the display
                // observer); the immutable binding plus the bounded sender
                // are plain data, never dereferenced as ObjC objects.
                let target: Retained<WorkspaceSegmentTarget> = unsafe {
                    objc2::msg_send![
                        super(allocated.set_ivars(Box::new(WorkspaceSegmentIvars {
                            click: row.click,
                            sender: self.action_target.ivars().sender.clone(),
                        }))),
                        init
                    ]
                };
                targets.push(target);
            }
            // One fresh toggle target per rebuild, bound to the UI
            // generation carried by the portable Current row binding
            // (never re-derived from the segment rows). The drain
            // compares it against the current generation, so a rebuild
            // between render and click discards instead of toggling
            // under a render the user did not see. With no Current
            // binding the previous target stays retained and no toggle
            // route is installed.
            let toggle_generation = menu_rows.iter().find_map(|row| match row.binding {
                crate::workspace_indicator::IndicatorMenuBinding::Current { ui_generation } => {
                    Some(ui_generation)
                }
                _ => None,
            });
            let toggle_target: Option<Retained<WorkspaceToggleTarget>> =
                toggle_generation.map(|ui_generation| {
                    let allocated = WorkspaceToggleTarget::alloc();
                    // SAFETY: ivars set directly, then the superclass
                    // `init` (same shape as the per-row targets above);
                    // the render-time binding plus the bounded sender
                    // are plain data, never dereferenced as ObjC objects.
                    unsafe {
                        objc2::msg_send![
                            super(allocated.set_ivars(Box::new(WorkspaceToggleIvars {
                                click: IndicatorToggleClick { ui_generation },
                                sender: self.toggle_sender.clone(),
                            }))),
                            init
                        ]
                    }
                });
            // The Quit target is the one retained at create (it only
            // requests the shared sticky latch); rebuilds reuse it.
            self.rebuild_menu_live(
                rows,
                &targets,
                toggle_target.as_ref(),
                &self.quit_target,
                menu_rows,
            );
            self.rebuild_image(rows);
            *self.targets.borrow_mut() = targets;
            if let Some(toggle_target) = toggle_target {
                *self.toggle_target.borrow_mut() = Some(toggle_target);
            }
        }

        /// Rebuild the mirror menu in place from the portable
        /// `menu_rows` (shared order in, same order out): items are
        /// removed and re-added on the SAME menu object, so
        /// [`WorkspaceIndicator::row_titles`] reads the live rows and a
        /// shrunken row can never leave a stale clickable item behind.
        /// Fixed rows carry non-positive tags (the current toggle keeps
        /// its sentinel tag 0) and workspace rows keep their 1-based
        /// position tags, so row readbacks are unchanged. The current
        /// row routes to the toggle target (checked = tiled, disabled
        /// when unknown), workspace rows pair with their segment rows
        /// by captured position (core may sort output groups, so
        /// display order must never re-pair a pick), and Quit routes
        /// to its own target; status, defaults, headings, Settings and
        /// any conflict row render inert with no AppKit route
        /// (production inputs keep the routed-less rows disabled).
        /// A native separator item (untagged, never first) precedes
        /// each row whose portable `separator_before` verdict is set.
        /// The native capability notice stays a separate disabled
        /// item after the defaults, before any following separator.
        fn rebuild_menu_live(
            &self,
            rows: &[SegmentRow],
            targets: &[objc2::rc::Retained<WorkspaceSegmentTarget>],
            toggle_target: Option<&objc2::rc::Retained<WorkspaceToggleTarget>>,
            quit_target: &objc2::rc::Retained<WorkspaceQuitTarget>,
            menu_rows: &[IndicatorMenuRow<'_>],
        ) {
            use crate::workspace_indicator::IndicatorMenuBinding as Binding;
            use objc2::runtime::AnyObject;
            use objc2_foundation::NSString;
            self.menu.removeAllItems();
            // SAFETY: every created item, its toggle/quit/per-row target,
            // and the installed selectors are live for the whole menu
            // lifetime (the targets are retained by this handle);
            // workspace rows carry their 1-based positions as tags and
            // fixed rows carry non-positive tags (the Quit tag is the
            // `disarm_inputs` exemption).
            unsafe {
                use objc2::sel;
                let empty = NSString::from_str("");
                // Workspace rows pair by captured position, not by
                // iteration order: core may display output groups in
                // a different order than the segment strip, and each
                // row must keep its own segment/target (positions are
                // unique per render, so the lookup is unambiguous).
                for (index, row) in menu_rows.iter().enumerate() {
                    if index != 0 && row.separator_before {
                        let separator = objc2_app_kit::NSMenuItem::separatorItem(self.mtm);
                        self.menu.addItem(&separator);
                    }
                    // One creation path: the portable typed binding
                    // resolves tag, action and target (workspace rows
                    // also carry their segment for icon/tooltip); inert
                    // rows get no selector and no target ever.
                    let mut segment = None;
                    let mut notice_after = false;
                    // A binding that fails validation below renders
                    // disabled and unchecked, never selectable.
                    let mut enabled = row.enabled;
                    let mut checked = row.checked;
                    let (tag, action, target): (
                        isize,
                        Option<objc2::runtime::Sel>,
                        Option<&AnyObject>,
                    ) = match row.binding {
                        Binding::Inert => (0, None, None),
                        Binding::Default {
                            notice_after: notice,
                        } => {
                            notice_after = notice;
                            (0, None, None)
                        }
                        // Route only when the retained toggle target
                        // carries this row's exact generation binding;
                        // a drifted or missing target binds nothing.
                        Binding::Current { ui_generation } => match toggle_target {
                            Some(target) if target.ivars().click.ui_generation == ui_generation => {
                                (
                                    TOGGLE_TILING_MENU_TAG,
                                    Some(sel!(workspaceIndicatorToggleTilingClicked:)),
                                    Some(target.as_ref()),
                                )
                            }
                            _ => {
                                enabled = false;
                                checked = false;
                                (0, None, None)
                            }
                        },
                        Binding::Quit => (
                            QUIT_MENU_TAG,
                            Some(sel!(workspaceIndicatorQuitClicked:)),
                            Some(quit_target.as_ref()),
                        ),
                        // Bind only an exact segment+target match: the
                        // binding position is the tag, and the target's
                        // bound click must name the same position. (No
                        // title check: segment titles use the glyph form
                        // for fullscreen slots while menu labels use the
                        // contextual text.) Any mismatch renders the row
                        // inert, disabled and unchecked (tag 0, no action).
                        Binding::Workspace { position } => {
                            // Targets were built from the same filtered
                            // segment rows, so zip once and match the
                            // pair on both captured positions.
                            let pair = rows
                                .iter()
                                .filter(|seg| !seg.separator)
                                .zip(targets.iter())
                                .find(|(seg, target)| {
                                    seg.position == position
                                        && target.ivars().click.position == position
                                });
                            match pair {
                                Some((seg, target)) => {
                                    segment = Some(seg);
                                    (
                                        position as _,
                                        Some(sel!(workspaceIndicatorSegmentClicked:)),
                                        Some(target.as_ref()),
                                    )
                                }
                                _ => {
                                    enabled = false;
                                    checked = false;
                                    (0, None, None)
                                }
                            }
                        }
                    };
                    let allocated = self.mtm.alloc::<objc2_app_kit::NSMenuItem>();
                    let item: objc2::rc::Retained<objc2_app_kit::NSMenuItem> =
                        objc2_app_kit::NSMenuItem::initWithTitle_action_keyEquivalent(
                            allocated,
                            &NSString::from_str(row.label.as_ref()),
                            action,
                            &empty,
                        );
                    if let Some(target) = target {
                        item.setTarget(Some(target));
                    }
                    if let Some(action) = action {
                        item.setAction(Some(action));
                    }
                    item.setTag(tag);
                    item.setState(if checked {
                        objc2_app_kit::NSControlStateValueOn
                    } else {
                        objc2_app_kit::NSControlStateValueOff
                    });
                    item.setEnabled(enabled);
                    // The new-workspaces parent opens its submenu when
                    // it carries children (known state); the unknown
                    // childless parent stays a plain disabled item.
                    // Children are display-only marked choices: no
                    // target or action ever (macOS has no default-write
                    // route), so they stay disabled with the core check
                    // shown - enabling them would look clickable yet do
                    // nothing; `setAutoenablesItems(false)` on the
                    // submenu keeps AppKit from re-enabling them.
                    if !row.children.is_empty() {
                        let submenu: objc2::rc::Retained<objc2_app_kit::NSMenu> =
                            objc2_app_kit::NSMenu::initWithTitle(
                                self.mtm.alloc::<objc2_app_kit::NSMenu>(),
                                &NSString::from_str(row.label.as_ref()),
                            );
                        submenu.setAutoenablesItems(false);
                        for child in &row.children {
                            let child_item: objc2::rc::Retained<objc2_app_kit::NSMenuItem> =
                                objc2_app_kit::NSMenuItem::initWithTitle_action_keyEquivalent(
                                    self.mtm.alloc::<objc2_app_kit::NSMenuItem>(),
                                    &NSString::from_str(child.label),
                                    None,
                                    &empty,
                                );
                            child_item.setState(if child.checked {
                                objc2_app_kit::NSControlStateValueOn
                            } else {
                                objc2_app_kit::NSControlStateValueOff
                            });
                            child_item.setEnabled(false);
                            submenu.addItem(&child_item);
                        }
                        item.setSubmenu(Some(&submenu));
                    }
                    if let Some(image) = segment.and_then(|seg| seg.icon.as_ref()) {
                        item.setImage(Some(image.as_ref()));
                    }
                    let tip = match row.binding {
                        Binding::Workspace { .. } => segment.map(|seg| {
                            if seg.fullscreen {
                                crate::workspace_indicator::fullscreen_segment_tooltip(
                                    seg.current,
                                    seg.enabled,
                                )
                            } else {
                                crate::workspace_indicator::segment_tooltip(
                                    seg.ordinal,
                                    seg.occupancy,
                                    seg.current,
                                    seg.enabled,
                                )
                            }
                        }),
                        Binding::Current { .. } => Some(if row.enabled {
                            "Toggle tiling for the current workspace".to_owned()
                        } else {
                            "Tiling mode unknown; toggle unavailable".to_owned()
                        }),
                        _ => None,
                    };
                    if let Some(tip) = tip {
                        item.setToolTip(Some(&NSString::from_str(&tip)));
                    }
                    self.menu.addItem(&item);
                    // The capability notice follows the default
                    // submenu parent: a separate disabled item, never
                    // a conflict row.
                    if notice_after && let Some((_, notice)) = &self.native_capability_notice {
                        self.menu.addItem(notice);
                    }
                }
            }
        }

        /// Rebuild the menu-bar status image: one NSImage painting every
        /// group row in native order (numbers, current border, occupancy
        /// alpha/bold, `?` suffix, representative icons left of the
        /// number, pager miniature bands under the numbers, divider rules
        /// between groups). The SAME `SlotColumn` vector drives the draw
        /// and the retained hit-test map, so a painted number and its
        /// target cannot drift. Replaces the previous image wholesale and
        /// sizes the item to the content, so a shrunken row can never
        /// leave a stale clickable slot behind.
        #[allow(deprecated)] // `lockFocus` is the dependency-free eager path.
        fn rebuild_image(&self, rows: &[SegmentRow]) {
            use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};
            let mut widths = Vec::with_capacity(rows.len());
            for row in rows {
                // Shared rule with the pager band layout: the drawable
                // miniatures always match the drawn column. A group
                // separator gets a fixed narrow non-clickable column.
                let width = if row.separator {
                    SEPARATOR_WIDTH
                } else if row.fullscreen {
                    // Fixed-width contextual glyph: no icon, no ordinal-wide
                    // title, identical for every fullscreen slot.
                    segment_column_width(false, true)
                } else {
                    segment_column_width(
                        row.icon.is_some(),
                        row.ordinal >= 10 || row.title.ends_with('?'),
                    )
                };
                widths.push(((!row.separator).then_some(row.position), width));
            }
            let columns = slot_columns(&widths);
            let width = slot_columns_width(&columns).max(1.0);
            let band = rows.iter().any(|row| !row.miniatures.is_empty());
            let band_h = if band { MINIATURE_BAND_H } else { 0.0 };
            let number_h = SEGMENT_HEIGHT - band_h;
            let font_size = if band { 11.0 } else { 13.0 };
            let regular_font = objc2_app_kit::NSFont::systemFontOfSize(font_size);
            let bold_font = objc2_app_kit::NSFont::boldSystemFontOfSize(font_size);
            let mut render = IndicatorRenderState {
                columns,
                slots: Vec::with_capacity(rows.len()),
            };
            let mut accessible = Vec::with_capacity(rows.len());
            let mut group = 0usize;
            for row in rows {
                if row.separator {
                    group += 1;
                    render.slots.push(None);
                    continue;
                }
                if group == 0 {
                    group = 1;
                }
                let bold = row.current || row.occupancy == SpaceOccupancy::Occupied;
                let alpha = match (row.enabled, row.occupancy) {
                    (false, _) => 0.35,
                    (true, SpaceOccupancy::Occupied) => 1.0,
                    (true, SpaceOccupancy::Empty) => 0.45,
                    (true, SpaceOccupancy::Unknown) => 1.0,
                };
                render.slots.push(Some(RenderedSlot {
                    click: row.click,
                    group,
                    title: row.title.clone(),
                    current: row.current,
                    enabled: row.enabled,
                    occupancy: row.occupancy,
                    bold,
                    has_icon: row.icon.is_some(),
                    alpha,
                }));
                accessible.push(AccessibleSlot {
                    group,
                    ordinal: row.ordinal,
                    occupancy: row.occupancy,
                    current: row.current,
                    enabled: row.enabled,
                    fullscreen: row.fullscreen,
                });
            }
            let image = objc2_app_kit::NSImage::initWithSize(
                <objc2_app_kit::NSImage as objc2::AllocAnyThread>::alloc(),
                NSSize::new(width, SEGMENT_HEIGHT),
            );
            // Draw into the image once per render (the same eager shape as
            // WhichSpace v1.5.0's renderer; a menu-bar appearance change
            // is repainted by the next render rather than by a hidden
            // observation path here).
            image.lockFocus();
            for ((row, column), slot) in rows
                .iter()
                .zip(render.columns.iter())
                .zip(render.slots.iter())
            {
                let Some(slot) = slot.as_ref() else {
                    // Group divider: one 1pt rule, never a target.
                    let x = (column.start + column.width / 2.0).floor() + 0.5;
                    objc2_app_kit::NSColor::separatorColor().set();
                    let line = objc2_app_kit::NSBezierPath::bezierPath();
                    line.setLineWidth(1.0);
                    line.moveToPoint(NSPoint::new(x, 5.0));
                    line.lineToPoint(NSPoint::new(x, SEGMENT_HEIGHT - 5.0));
                    line.stroke();
                    continue;
                };
                // Pager miniature band: resolved colours ride the draws;
                // layout units count y from the band top, AppKit from the
                // bottom.
                for draw in &row.miniatures {
                    if ![draw.x, draw.y, draw.w, draw.h]
                        .iter()
                        .all(|v| v.is_finite())
                        || draw.w <= 0.0
                        || draw.h <= 0.0
                    {
                        continue;
                    }
                    let rect = NSRect::new(
                        NSPoint::new(column.start + draw.x, band_h - (draw.y + draw.h)),
                        NSSize::new(draw.w, draw.h),
                    );
                    let byte = |c: u8| f64::from(c) / 255.0;
                    objc2_app_kit::NSColor::colorWithCalibratedRed_green_blue_alpha(
                        byte(draw.fill.0),
                        byte(draw.fill.1),
                        byte(draw.fill.2),
                        1.0,
                    )
                    .set();
                    objc2_app_kit::NSBezierPath::fillRect(rect);
                    if draw.focused {
                        objc2_app_kit::NSColor::colorWithCalibratedRed_green_blue_alpha(
                            byte(draw.border.0),
                            byte(draw.border.1),
                            byte(draw.border.2),
                            1.0,
                        )
                        .set();
                        let inset = NSRect::new(
                            NSPoint::new(rect.origin.x + 0.5, rect.origin.y + 0.5),
                            NSSize::new(
                                (rect.size.width - 1.0).max(0.0),
                                (rect.size.height - 1.0).max(0.0),
                            ),
                        );
                        let path = objc2_app_kit::NSBezierPath::bezierPathWithRect(inset);
                        path.setLineWidth(1.0);
                        path.stroke();
                    }
                }
                // Current marker: a thin rounded border in the number band
                // (orthogonal to occupancy, same rule the old bordered
                // bezel gave).
                if slot.current {
                    let rect = NSRect::new(
                        NSPoint::new(column.start + 1.5, band_h + 1.5),
                        NSSize::new((column.width - 3.0).max(0.0), (number_h - 3.0).max(0.0)),
                    );
                    if rect.size.width > 1.0 && rect.size.height > 1.0 {
                        objc2_app_kit::NSColor::labelColor()
                            .colorWithAlphaComponent(0.85)
                            .set();
                        let path =
                            objc2_app_kit::NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
                                rect, 4.0, 4.0,
                            );
                        path.setLineWidth(1.0);
                        path.stroke();
                    }
                }
                let mut text_left = column.start + 2.0;
                let text_right = column.end() - 2.0;
                if let Some(icon) = row.icon.as_ref() {
                    let icon_rect = NSRect::new(
                        NSPoint::new(
                            column.start + ICON_INSET,
                            band_h + (number_h - ICON_SIDE) / 2.0,
                        ),
                        NSSize::new(ICON_SIDE, ICON_SIDE),
                    );
                    icon.drawInRect_fromRect_operation_fraction(
                        icon_rect,
                        NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(0.0, 0.0)),
                        objc2_app_kit::NSCompositingOperation::SourceOver,
                        slot.alpha,
                    );
                    text_left = column.start + ICON_INSET + ICON_SIDE + ICON_GAP;
                }
                let title = NSString::from_str(&slot.title);
                let color =
                    objc2_app_kit::NSColor::labelColor().colorWithAlphaComponent(slot.alpha);
                let font = if slot.bold { &bold_font } else { &regular_font };
                let attributes = Self::indicator_text_attributes(font, &color);
                // SAFETY: the attribute dictionary carries exactly the
                // font/foreground keys the drawing methods expect, and the
                // context is the image focus locked above.
                unsafe {
                    let measured = title.sizeWithAttributes(Some(&attributes));
                    let x = text_left + ((text_right - text_left) - measured.width).max(0.0) / 2.0;
                    let y = band_h + (number_h - measured.height) / 2.0;
                    title.drawAtPoint_withAttributes(NSPoint::new(x, y), Some(&attributes));
                }
            }
            image.unlockFocus();
            image.setTemplate(false);
            self.item.setLength(width);
            if let Some(button) = self.item.button(self.mtm) {
                // The image carries every ordinal: clear the button title
                // so stale text never overlaps it.
                button.setTitle(&NSString::from_str(""));
                button.setImage(Some(&image));
                button.setImagePosition(objc2_app_kit::NSCellImagePosition::ImageOnly);
                button.setImageScaling(objc2_app_kit::NSImageScaling::ScaleNone);
                let mut description = indicator_accessibility_description(&accessible);
                if let Some((notice, _)) = &self.native_capability_notice {
                    if !description.is_empty() {
                        description.push(' ');
                    }
                    description.push_str(notice);
                }
                button.setAccessibilityLabel(
                    (!description.is_empty())
                        .then(|| NSString::from_str(&description))
                        .as_deref(),
                );
                button.setAccessibilityHelp(Some(&NSString::from_str(INDICATOR_AX_HELP)));
            }
            *self.action_target.ivars().render.borrow_mut() = render;
        }

        /// AppKit text attributes for one painted ordinal: the selected
        /// font plus a label colour at the slot's treatment alpha.
        fn indicator_text_attributes(
            font: &objc2_app_kit::NSFont,
            color: &objc2_app_kit::NSColor,
        ) -> objc2::rc::Retained<
            objc2_foundation::NSDictionary<
                objc2_foundation::NSAttributedStringKey,
                objc2::runtime::AnyObject,
            >,
        > {
            use objc2::runtime::AnyObject;
            use objc2_foundation::NSDictionary;
            // SAFETY: both values are live AppKit objects; the dictionary
            // stores them opaquely under the well-known attribute keys.
            let font: &AnyObject = unsafe { &*std::ptr::from_ref(font).cast::<AnyObject>() };
            let color: &AnyObject = unsafe { &*std::ptr::from_ref(color).cast::<AnyObject>() };
            NSDictionary::from_slices(
                &[unsafe { objc2_app_kit::NSFontAttributeName }, unsafe {
                    objc2_app_kit::NSForegroundColorAttributeName
                }],
                &[font, color],
            )
        }
        /// Status item title readback through its button (appearance
        /// evidence for the live fixture; production renders clear this —
        /// the drawn image carries every ordinal).
        pub fn title_text(&self) -> String {
            self.item
                .button(self.mtm)
                .map(|b| b.title().to_string())
                .unwrap_or_default()
        }

        /// Menu workspace-row titles in order (appearance evidence; plain
        /// ordinals). The menu rebuilds in place on the SAME object, so
        /// this reads the live rows — never a stale creation-time menu.
        /// Fixed rows (current toggle, status, defaults, headings,
        /// Settings, Quit, the capability notice) and untagged
        /// separator items carry non-positive tags, not workspace
        /// positions, so they are filtered out here and only workspace
        /// rows report - exactly as before the shared menu rows landed.
        pub fn row_titles(&self) -> Vec<String> {
            self.menu
                .itemArray()
                .iter()
                .filter(|item| is_workspace_row_tag(item.tag()))
                .map(|item| item.title().to_string())
                .collect()
        }

        /// Rendered-slot readback for fixtures and the live-proof harness:
        /// one entry per clickable slot from the SAME render that painted
        /// the image (title, current, enabled, occupancy verdict and
        /// bold/icon/alpha treatment) plus the shared slot geometry
        /// converted to screen coordinates through the live status button
        /// (the painted slot's actual click rect). Never a cached model:
        /// the render state is replaced atomically with the image.
        pub fn segment_snapshot(&self) -> Vec<SegmentReadback> {
            let render = self.action_target.ivars().render.borrow();
            let button = self.item.button(self.mtm);
            let window = button.as_ref().and_then(|button| button.window());
            let slot_frame = |column: crate::workspace_indicator::SlotColumn| match (
                button.as_ref(),
                window.as_ref(),
            ) {
                (Some(button), Some(window)) => {
                    let rect = objc2_foundation::NSRect::new(
                        objc2_foundation::NSPoint::new(column.start, 0.0),
                        objc2_foundation::NSSize::new(column.width, button.bounds().size.height),
                    );
                    let in_window = button.convertRect_toView(rect, None);
                    frame_tuple(window.convertRectToScreen(in_window))
                }
                _ => (0.0, 0.0, 0.0, 0.0),
            };
            render
                .slots
                .iter()
                .zip(render.columns.iter())
                .filter_map(|(slot, column)| {
                    slot.as_ref().map(|slot| SegmentReadback {
                        position: column.position.unwrap_or(0),
                        title: slot.title.clone(),
                        current: slot.current,
                        enabled: slot.enabled,
                        occupancy: match slot.occupancy {
                            SpaceOccupancy::Occupied => "occupied",
                            SpaceOccupancy::Empty => "empty",
                            SpaceOccupancy::Unknown => "unknown",
                        }
                        .to_owned(),
                        bold: slot.bold,
                        has_icon: slot.has_icon,
                        alpha: slot.alpha,
                        frame: slot_frame(*column),
                    })
                })
                .collect()
        }

        /// Live click-target bindings in render order: `(position,
        /// expected SID, UI generation, topology revision, slot kind)`
        /// read off the retained render map the action hit-tests. The
        /// live-proof harness compares these against the fresh native row
        /// immediately before any synthetic click - a mismatch proves
        /// staleness instead of dispatching. The kind rides so the harness
        /// proves which slot (numbered select vs trailing create) it read
        /// back.
        pub fn segment_targets(
            &self,
        ) -> Vec<(
            usize,
            u64,
            u64,
            u64,
            crate::workspace_indicator::IndicatorClickKind,
        )> {
            let render = self.action_target.ivars().render.borrow();
            render
                .slots
                .iter()
                .filter_map(|slot| slot.as_ref())
                .map(|slot| {
                    let click = slot.click;
                    (
                        click.position,
                        click.expected_sid,
                        click.ui_generation,
                        click.topology_revision,
                        click.kind,
                    )
                })
                .collect()
        }

        /// Native status-item button frame in screen coordinates (the
        /// actual item geometry for the live-proof harness), or `None`
        /// when the button is unavailable.
        pub fn status_frame(&self) -> Option<(f64, f64, f64, f64)> {
            let button = self.item.button(self.mtm)?;
            let window = button.window()?;
            Some(frame_tuple(window.convertRectToScreen(button.frame())))
        }

        /// `isVisible` readback on the item.
        pub fn is_visible(&self) -> bool {
            self.item.isVisible()
        }

        /// Verified teardown: detach any open mirror menu, then remove the
        /// item from the status bar. Consumes the handle so no AppKit call
        /// can follow the removal.
        pub fn destroy(self, _mtm: objc2::MainThreadMarker) {
            // SAFETY: destroy is main-thread-only. Remove deferred requests
            // for this action before removing its status item.
            unsafe {
                objc2_foundation::NSRunLoop::currentRunLoop()
                    .cancelPerformSelectorsWithTarget(self.action_target.as_ref());
            }
            self.item.setMenu(None);
            objc2_app_kit::NSStatusBar::systemStatusBar().removeStatusItem(&self.item);
        }
    }

    /// Resolve one representative app icon for `bundle` (main thread,
    /// LaunchServices + AppKit reads only: bundle ID to app URL to file
    /// icon, scaled to 16pt). `None` for empty/unknown bundles and for any
    /// unreadable step — the caller renders the plain number instead (never
    /// a refusal, never a log line: bundle IDs stay out of logs).
    pub fn ns_image_for_bundle(
        bundle: &str,
    ) -> Option<objc2::rc::Retained<objc2_app_kit::NSImage>> {
        use objc2_foundation::{NSSize, NSString};
        let _mtm = objc2::MainThreadMarker::new()?;
        if bundle.is_empty() {
            return None;
        }
        let workspace = objc2_app_kit::NSWorkspace::sharedWorkspace();
        let url = workspace.URLForApplicationWithBundleIdentifier(&NSString::from_str(bundle))?;
        let path = url.path()?;
        let image = workspace.iconForFile(&path);
        image.setSize(NSSize::new(16.0, 16.0));
        Some(image)
    }

    // -- Reusable group-underlay carrier (public AppKit only, main thread) --
    //
    // A borderless, nonactivating, click-through `NSPanel` whose content view
    // fills its bounds with the shared underlay colour
    // (`#662a82da`, no radius) on the main thread (`drawRect:`, no `CALayer`
    // tree), ordered BELOW its lowest member with public
    // `orderWindow:relativeTo:`. Collection behavior is explicitly `Managed`
    // (never `CanJoinAllSpaces` / `FullScreenAuxiliary`), level `Normal`,
    // so the carrier cannot rise over unrelated fullscreen/games or windows
    // above the group: fullscreen and Space departure hide it via an
    // explicit `orderOut:`. No SkyLight rendering anywhere here. The bounded
    // fixture holder (`crate::group_underlay_session`) owns one handle per
    // run; production integration reuses this handle, never a copy.

    #[repr(C)]
    struct UnderlayFillIvars {
        // f64 bit patterns: `update` restyles without recreating the view.
        r_bits: std::sync::atomic::AtomicU64,
        g_bits: std::sync::atomic::AtomicU64,
        b_bits: std::sync::atomic::AtomicU64,
        a_bits: std::sync::atomic::AtomicU64,
        draws: std::sync::atomic::AtomicU64,
    }

    impl UnderlayFillIvars {
        fn new(r: f64, g: f64, b: f64, a: f64) -> Self {
            use std::sync::atomic::AtomicU64;
            Self {
                r_bits: AtomicU64::new(r.to_bits()),
                g_bits: AtomicU64::new(g.to_bits()),
                b_bits: AtomicU64::new(b.to_bits()),
                a_bits: AtomicU64::new(a.to_bits()),
                draws: AtomicU64::new(0),
            }
        }

        fn store(&self, r: f64, g: f64, b: f64, a: f64) {
            use std::sync::atomic::Ordering;
            self.r_bits.store(r.to_bits(), Ordering::Relaxed);
            self.g_bits.store(g.to_bits(), Ordering::Relaxed);
            self.b_bits.store(b.to_bits(), Ordering::Relaxed);
            self.a_bits.store(a.to_bits(), Ordering::Relaxed);
        }

        fn load(&self) -> (f64, f64, f64, f64) {
            use std::sync::atomic::Ordering;
            (
                f64::from_bits(self.r_bits.load(Ordering::Relaxed)),
                f64::from_bits(self.g_bits.load(Ordering::Relaxed)),
                f64::from_bits(self.b_bits.load(Ordering::Relaxed)),
                f64::from_bits(self.a_bits.load(Ordering::Relaxed)),
            )
        }
    }

    // SAFETY: plain-data ivars carried to `set_ivars` (same shape as
    // `BorderRingIvars` above); never dereferenced as an ObjC object.
    unsafe impl objc2::Encode for UnderlayFillIvars {
        const ENCODING: objc2::Encoding = objc2::Encoding::Object;
    }

    objc2::define_class! {
        // SAFETY: `NSView` subclass with no subclassing requirements beyond
        // the two drawing overrides below; no `Drop`; `drawRect:` fills the
        // bounds once (no layout, no logging, no panics).
        #[unsafe(super(objc2_app_kit::NSView))]
        #[thread_kind = objc2::MainThreadOnly]
        #[ivars = Box<UnderlayFillIvars>]
        struct UnderlayFillView;

        // SAFETY: signatures match `isOpaque` and `drawRect:` exactly.
        impl UnderlayFillView {
            #[unsafe(method(isOpaque))]
            fn is_opaque(&self) -> bool {
                false
            }

            #[unsafe(method(drawRect:))]
            fn draw_rect(&self, _dirty: objc2_foundation::NSRect) {
                use std::sync::atomic::Ordering;
                self.ivars().draws.fetch_add(1, Ordering::Relaxed);
                let (r, g, b, a) = self.ivars().load();
                let bounds = self.bounds();
                let color =
                    objc2_app_kit::NSColor::colorWithCalibratedRed_green_blue_alpha(
                        r, g, b, a,
                    );
                color.set();
                objc2_app_kit::NSBezierPath::fillRect(bounds);
            }
        }
    }

    /// Reusable group-underlay carrier handle: create/update/hide/destroy
    /// over one owned `NSPanel`. Main-thread confinement is structural (same
    /// shape as [`BorderCarrier`]): every AppKit method takes a
    /// [`objc2::MainThreadMarker`], and the held `Retained<NSPanel>` is
    /// `!Send + !Sync`. No `Drop` impl: teardown is the explicit
    /// [`GroupUnderlayCarrier::destroy`], which consumes the handle.
    pub struct GroupUnderlayCarrier {
        panel: objc2::rc::Retained<objc2_app_kit::NSPanel>,
        fill: objc2::rc::Retained<UnderlayFillView>,
        mtm: objc2::MainThreadMarker,
    }

    impl GroupUnderlayCarrier {
        /// Create the carrier for `outer` (AppKit points, global coordinates)
        /// filled with `fill` (RGBA channels in order: red, green, blue,
        /// alpha — see [`crate::group_underlay::parse_fill`]). The panel
        /// caller shows it with [`GroupUnderlayCarrier::show_below`]. Fails
        /// closed on non-finite or degenerate geometry.
        pub fn create(
            mtm: objc2::MainThreadMarker,
            outer: tiler_core::visual::VisualRect,
            fill: (u8, u8, u8, u8),
            title: &str,
        ) -> Result<Self, String> {
            use objc2_app_kit::{
                NSBackingStoreType, NSPanel, NSWindowCollectionBehavior, NSWindowStyleMask,
            };
            use objc2_foundation::NSString;
            if ![outer.x, outer.y, outer.w, outer.h]
                .iter()
                .all(|v| v.is_finite())
                || outer.w <= 0.0
                || outer.h <= 0.0
            {
                return Err(
                    "underlay carrier outer rect refused: non-finite or degenerate".to_owned(),
                );
            }
            let panel: objc2::rc::Retained<NSPanel> =
                NSPanel::initWithContentRect_styleMask_backing_defer(
                    mtm.alloc::<NSPanel>(),
                    border_nsrect((outer.x, outer.y, outer.w, outer.h)),
                    NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel,
                    NSBackingStoreType(2),
                    false,
                );
            panel.setTitle(&NSString::from_str(title));
            panel.setIgnoresMouseEvents(true);
            panel.setOpaque(false);
            panel.setHasShadow(false);
            panel.setBackgroundColor(Some(&objc2_app_kit::NSColor::clearColor()));
            panel.setCollectionBehavior(NSWindowCollectionBehavior::Managed);
            // SAFETY: `alloc` + direct ivars + superclass `initWithFrame:`
            // (the `define_class!` doc shape); the view lives as the
            // carrier's content view until `destroy`. Main-thread-only
            // allocation via the marker.
            let fill_view: objc2::rc::Retained<UnderlayFillView> = unsafe {
                let allocated =
                    mtm.alloc::<UnderlayFillView>()
                        .set_ivars(Box::new(UnderlayFillIvars::new(
                            f64::from(fill.0) / 255.0,
                            f64::from(fill.1) / 255.0,
                            f64::from(fill.2) / 255.0,
                            f64::from(fill.3) / 255.0,
                        )));
                objc2::msg_send![super(allocated), initWithFrame: border_nsrect((0.0, 0.0, outer.w, outer.h))]
            };
            panel.setContentView(Some(fill_view.as_ref()));
            Ok(Self {
                panel,
                fill: fill_view,
                mtm,
            })
        }

        /// Request placement below `target_wid` (public ordering; never activation). The
        /// caller passes the LOWEST (most-back) group member with the INTENT that the
        /// carrier end up beneath every member — this call alone proves nothing about
        /// where the carrier landed. The only ordering verdict is the global CG join in
        /// [`cg_carrier_below_targets`], which has REJECTED both public routes so far
        /// (carrier still above at least one member). Like [`BorderCarrier::show_above`],
        /// the panel comes `orderFront:` first and is then placed relative to the target;
        /// that transient front flash is bounded fixture behavior, never accepted ordering
        /// evidence and never a production claim. Diagnostic-only: not wired into tiling,
        /// configuration, or product visibility triggers.
        pub fn show_below(&self, _mtm: objc2::MainThreadMarker, target_wid: isize) {
            self.panel.orderFront(None);
            self.panel
                .orderWindow_relativeTo(objc2_app_kit::NSWindowOrderingMode::Below, target_wid);
        }

        /// Request placement above `target_wid` (public ordering; never
        /// activation): the drag-preview route for the filled insertion
        /// slot above the target window (KWin overlay-item analogue). Like
        /// `show_below`, this call alone proves nothing about where the
        /// carrier landed: the only ordering verdict is the global CG join
        /// ([`cg_carrier_above_target`]), read back by the caller after
        /// the show. No new unsafe: plain AppKit ordering calls.
        pub fn show_above(&self, _mtm: objc2::MainThreadMarker, target_wid: isize) {
            self.panel.orderFront(None);
            self.panel
                .orderWindow_relativeTo(objc2_app_kit::NSWindowOrderingMode::Above, target_wid);
        }

        /// Frontmost within the panel level (public `orderFront:`, never
        /// activation, never relative to a foreign window): the drag
        /// fallback when no target window number is joined yet. The caller
        /// still reads back the global CG order: frontmost is verified,
        /// never assumed. No new unsafe: plain AppKit ordering call.
        pub fn show_front(&self, _mtm: objc2::MainThreadMarker) {
            self.panel.orderFront(None);
        }

        /// Move and/or restyle the carrier: frame set plus fill restyle and
        /// redisplay. Fails closed on degenerate geometry (the previous frame
        /// is kept, never a guessed clamp).
        pub fn update(
            &self,
            _mtm: objc2::MainThreadMarker,
            outer: tiler_core::visual::VisualRect,
            fill: (u8, u8, u8, u8),
        ) -> Result<(), String> {
            if ![outer.x, outer.y, outer.w, outer.h]
                .iter()
                .all(|v| v.is_finite())
                || outer.w <= 0.0
                || outer.h <= 0.0
            {
                return Err(
                    "underlay carrier update refused: non-finite or degenerate outer".to_owned(),
                );
            }
            self.panel
                .setFrame_display(border_nsrect((outer.x, outer.y, outer.w, outer.h)), true);
            self.fill.ivars().store(
                f64::from(fill.0) / 255.0,
                f64::from(fill.1) / 255.0,
                f64::from(fill.2) / 255.0,
                f64::from(fill.3) / 255.0,
            );
            self.fill.setNeedsDisplay(true);
            Ok(())
        }

        /// Fence hide: `orderOut:` (the caller reads back `is_visible`).
        pub fn hide(&self, _mtm: objc2::MainThreadMarker) {
            self.panel.orderOut(None);
        }

        /// Main-thread marker proof for pump-gated legs.
        pub fn main_thread(&self) -> objc2::MainThreadMarker {
            self.mtm
        }

        /// Current carrier frame in AppKit points (global coordinates).
        pub fn frame_points(&self) -> (f64, f64, f64, f64) {
            frame_tuple(self.panel.frame())
        }

        /// Backing-pixel rect of the current frame at the target screen's
        /// `backingScaleFactor`. `None` refuses.
        pub fn backing_rect(&self, scale: f64) -> Option<crate::active_border::BackingRect> {
            let (x, y, w, h) = self.frame_points();
            crate::active_border::points_to_backing(
                tiler_core::visual::VisualRect { x, y, w, h },
                scale,
            )
        }

        /// `isVisible` readback.
        pub fn is_visible(&self) -> bool {
            self.panel.isVisible()
        }

        /// Carrier window number for CG joins.
        pub fn window_number(&self) -> i64 {
            self.panel.windowNumber() as i64
        }

        /// Fill `drawRect:` dispatches so far (fill-path execution proof;
        /// not pixel proof).
        pub fn draws(&self) -> u64 {
            use std::sync::atomic::Ordering;
            self.fill.ivars().draws.load(Ordering::Relaxed)
        }

        /// Static flag readbacks (honest API evidence, not claims).
        pub fn flags(&self) -> BorderCarrierFlags {
            use objc2_app_kit::NSWindowCollectionBehavior;
            let behavior = self.panel.collectionBehavior();
            BorderCarrierFlags {
                ignores_mouse: self.panel.ignoresMouseEvents(),
                can_key: self.panel.canBecomeKeyWindow(),
                can_main: self.panel.canBecomeMainWindow(),
                collection_managed_only: behavior.contains(NSWindowCollectionBehavior::Managed)
                    && !behavior.contains(NSWindowCollectionBehavior::CanJoinAllSpaces)
                    && !behavior.contains(NSWindowCollectionBehavior::FullScreenAuxiliary),
                level: self.panel.level() as i64,
            }
        }

        /// Verified teardown: hide plus close. Consumes the handle so no
        /// AppKit call can follow the close.
        pub fn destroy(self, _mtm: objc2::MainThreadMarker) {
            self.panel.orderOut(None);
            self.panel.close();
        }
    }

    fn border_nsrect(frame: (f64, f64, f64, f64)) -> objc2_foundation::NSRect {
        objc2_foundation::NSRect::new(
            objc2_foundation::NSPoint::new(frame.0, frame.1),
            objc2_foundation::NSSize::new(frame.2, frame.3),
        )
    }

    fn frame_tuple(rect: objc2_foundation::NSRect) -> (f64, f64, f64, f64) {
        (
            rect.origin.x,
            rect.origin.y,
            rect.size.width,
            rect.size.height,
        )
    }

    /// Relative-ordering verdict over one CG snapshot ACROSS processes: both
    /// window numbers must be present globally — no owner/PID filtering, the
    /// carrier and its target live in different processes — and the carrier
    /// must precede the target in list order (the list is front-to-back).
    /// Foreign windows anywhere (above, below, or between the pair) move the
    /// indices but never change the pairwise verdict. Returns the verdict
    /// plus both global indices for transparency. A same-app subsequence
    /// verdict is deliberately NOT offered: it cannot evidence
    /// foreign-window ordering.
    pub fn cg_carrier_above_target(
        windows: &[CgWindow],
        carrier_wid: isize,
        target_wid: isize,
    ) -> (bool, isize, isize) {
        let (Ok(carrier), Ok(target)) = (u32::try_from(carrier_wid), u32::try_from(target_wid))
        else {
            return (false, -1, -1);
        };
        let mut carrier_idx: isize = -1;
        let mut target_idx: isize = -1;
        for (i, w) in windows.iter().enumerate() {
            if w.wid == carrier && carrier_idx < 0 {
                carrier_idx = i as isize;
            }
            if w.wid == target && target_idx < 0 {
                target_idx = i as isize;
            }
        }
        let above = carrier_idx >= 0 && target_idx >= 0 && carrier_idx < target_idx;
        (above, carrier_idx, target_idx)
    }

    /// Below-group verdict over one CG snapshot ACROSS processes: the carrier
    /// and every member window number must be present globally — no
    /// owner/PID filtering, the carrier and its members live in different
    /// processes — and the carrier must follow EVERY member in list order
    /// (the list is front-to-back, so a larger index is further back/below).
    /// Foreign windows anywhere (above, below, or between) move the indices
    /// but never change the pairwise verdict. Returns the verdict plus the
    /// carrier index and the member indices in input order for transparency.
    pub fn cg_carrier_below_targets(
        windows: &[CgWindow],
        carrier_wid: isize,
        member_wids: &[u32],
    ) -> (bool, isize, Vec<isize>) {
        let Ok(carrier) = u32::try_from(carrier_wid) else {
            return (false, -1, vec![-1; member_wids.len()]);
        };
        if member_wids.is_empty() {
            return (false, -1, Vec::new());
        }
        let mut carrier_idx: isize = -1;
        let mut member_idx = vec![-1isize; member_wids.len()];
        for (i, w) in windows.iter().enumerate() {
            if w.wid == carrier && carrier_idx < 0 {
                carrier_idx = i as isize;
            }
            for (j, member) in member_wids.iter().enumerate() {
                if w.wid == *member && member_idx[j] < 0 {
                    member_idx[j] = i as isize;
                }
            }
        }
        let below = carrier_idx >= 0
            && member_idx.iter().all(|m| *m >= 0)
            && member_idx.iter().all(|m| carrier_idx > *m);
        (below, carrier_idx, member_idx)
    }

    // -- Bounded event tap (trusted core-graphics wrapper) --

    struct TapShared {
        tx: SyncSender<EngineMessage>,
        tuning: crate::input_match::TapTuning,
        suppress_armed: bool,
        matched: AtomicU32,
        suppressed: AtomicU32,
        deliveries: AtomicU32,
        /// Observed `TapDisabledByTimeout` (re-enable once, then stop on a
        /// second one). Tracked separately from user disables: a user
        /// disable is never re-enabled.
        timeout_disabled: AtomicBool,
        /// Observed `TapDisabledByUserInput` (never re-enabled; the run
        /// stops truthfully instead).
        user_disabled: AtomicBool,
        down_pending: AtomicBool,
        disable_notified: AtomicBool,
    }

    /// Bounded tap for exactly one chord with an independent RAII lifetime.
    /// Default (observe-only): the callback always returns `Keep`; matches
    /// are counted and forwarded as exact-chord engine events, everything
    /// else only counted as deliveries. Armed (`--suppress`): exact-chord
    /// `KeyDown`/`KeyUp` pairs return `Drop` (see
    /// [`crate::input_match::decide_tap_event`]); unrelated keys, inexact
    /// modifiers, lone ups, and `FlagsChanged` always `Keep`. A
    /// timeout-disable re-enables once and notifies the engine exactly once
    /// (informational: a disable is not recovery evidence); a second
    /// timeout-disable stops the run. A user-disable never re-enables: the
    /// run stops truthfully with `user_disabled` set instead (bounded-probe
    /// semantics only — the continuous tile owner recovers both kinds, see
    /// [`crate::input_policy`]).
    /// Drop of the tap invalidates it (RAII).
    pub fn run_event_tap_bounded(
        want_flags: u64,
        flags_mask: u64,
        want_keycode: i64,
        seconds: u64,
        suppress_armed: bool,
        tx: &SyncSender<EngineMessage>,
    ) -> Result<TapRunReport, TapSetupError> {
        use crate::input_match::{TapKeyKind, TapTuning, decide_tap_event_with_provenance};
        use core_foundation::runloop::{CFRunLoop, kCFRunLoopDefaultMode};
        use core_graphics::event::{
            CGEventTap, CGEventTapLocation, CGEventTapOptions, CGEventTapPlacement, CGEventType,
            CallbackResult, EventField,
        };

        let shared = Arc::new(TapShared {
            tx: tx.clone(),
            tuning: TapTuning {
                want_flags,
                flags_mask,
                want_code: want_keycode,
            },
            suppress_armed,
            matched: AtomicU32::new(0),
            suppressed: AtomicU32::new(0),
            deliveries: AtomicU32::new(0),
            timeout_disabled: AtomicBool::new(false),
            user_disabled: AtomicBool::new(false),
            down_pending: AtomicBool::new(false),
            disable_notified: AtomicBool::new(false),
        });
        let callback_shared = shared.clone();
        let tap = CGEventTap::new(
            CGEventTapLocation::Session,
            CGEventTapPlacement::HeadInsertEventTap,
            CGEventTapOptions::Default,
            vec![
                CGEventType::KeyDown,
                CGEventType::KeyUp,
                CGEventType::FlagsChanged,
            ],
            move |_proxy, etype, event| {
                // `CGEventType` has no `PartialEq`; compare discriminants.
                // The two disable kinds stay distinct: a timeout may
                // re-enable once, a user disable never does.
                let kind = etype as u32;
                if kind == CGEventType::TapDisabledByTimeout as u32 {
                    callback_shared.timeout_disabled.store(true, Ordering::SeqCst);
                    return CallbackResult::Keep;
                }
                if kind == CGEventType::TapDisabledByUserInput as u32 {
                    callback_shared.user_disabled.store(true, Ordering::SeqCst);
                    return CallbackResult::Keep;
                }
                let tap_kind = if kind == CGEventType::KeyDown as u32 {
                    TapKeyKind::KeyDown
                } else if kind == CGEventType::KeyUp as u32 {
                    TapKeyKind::KeyUp
                } else if kind == CGEventType::FlagsChanged as u32 {
                    TapKeyKind::Other
                } else {
                    return CallbackResult::Keep;
                };
                let flags = event.get_flags().bits();
                let code = event.get_integer_value_field(EventField::KEYBOARD_EVENT_KEYCODE);
                // Own native switch chords pass untouched (never matched,
                // never suppressed, never forwarded, never counted): the
                // tiler's drag transfer posts tagged Ctrl+Left/Right;
                // untagged user chords follow the normal path. The bypass
                // is invisible in the counters (like the gated path) so
                // suppression evidence reflects user events only.
                let user_data =
                    event.get_integer_value_field(EventField::EVENT_SOURCE_USER_DATA);
                if crate::input_match::is_own_switch_chord(user_data, tap_kind, flags, code) {
                    return CallbackResult::Keep;
                }
                if matches!(tap_kind, TapKeyKind::KeyDown | TapKeyKind::KeyUp) {
                    callback_shared.deliveries.fetch_add(1, Ordering::SeqCst);
                }
                let mut pending = callback_shared.down_pending.load(Ordering::SeqCst);
                let decision = decide_tap_event_with_provenance(
                    tap_kind,
                    flags,
                    code,
                    user_data,
                    callback_shared.tuning,
                    callback_shared.suppress_armed,
                    &mut pending,
                );
                callback_shared.down_pending.store(pending, Ordering::SeqCst);
                if decision.matched {
                    callback_shared.matched.fetch_add(1, Ordering::SeqCst);
                    let _ = callback_shared.tx.try_send(EngineMessage::InputEvent {
                        key_code: code as u32,
                    });
                }
                if decision.suppress {
                    callback_shared.suppressed.fetch_add(1, Ordering::SeqCst);
                    return CallbackResult::Drop;
                }
                CallbackResult::Keep
            },
        )
        .map_err(|()| {
            TapSetupError::Denied(
                "CGEventTapCreate returned null (needs Accessibility consent for the stable bundle identity; grant in System Settings, then retry)"
                    .to_owned(),
            )
        })?;
        let source = tap
            .mach_port()
            .create_runloop_source(0)
            .map_err(|()| TapSetupError::Runloop("runloop source creation failed".to_owned()))?;
        // SAFETY: extern-static mode read; source added/removed symmetrically
        // below; tap Drop invalidates the port (RAII disable).
        unsafe {
            CFRunLoop::get_current().add_source(&source, kCFRunLoopDefaultMode);
        }
        tap.enable();
        let start = Instant::now();
        let deadline = start + Duration::from_secs(seconds.max(1));
        let mut reenabled = false;
        let mut second_disable = false;
        let mut timeout_disables = 0u32;
        while Instant::now() < deadline {
            unsafe {
                CFRunLoop::run_in_mode(kCFRunLoopDefaultMode, Duration::from_millis(250), false);
            }
            // A user disable ends the run truthfully: never re-enabled,
            // never overridden — even after an earlier timeout recovery.
            if shared.user_disabled.load(Ordering::SeqCst) {
                if !shared.disable_notified.swap(true, Ordering::SeqCst) {
                    let _ = shared.tx.try_send(EngineMessage::TapDisabled);
                }
                eprintln!(
                    "tiler-macos input-tap: disabled by user input; refusing without re-enable"
                );
                break;
            }
            if shared.timeout_disabled.load(Ordering::SeqCst) {
                timeout_disables += 1;
                // Notify the engine at most once per run. A disable is
                // lifecycle information only, never recovery evidence.
                if !shared.disable_notified.swap(true, Ordering::SeqCst) {
                    let _ = shared.tx.try_send(EngineMessage::TapDisabled);
                }
                if !reenabled {
                    tap.enable();
                    shared.timeout_disabled.store(false, Ordering::SeqCst);
                    reenabled = true;
                    eprintln!(
                        "tiler-macos input-tap: disabled by timeout; same-tap re-enabled (timeout_disables={timeout_disables})"
                    );
                } else {
                    second_disable = true;
                    break;
                }
            }
        }
        unsafe {
            CFRunLoop::get_current().remove_source(&source, kCFRunLoopDefaultMode);
        }
        Ok(TapRunReport {
            created: true,
            matched: shared.matched.load(Ordering::SeqCst),
            suppressed: shared.suppressed.load(Ordering::SeqCst),
            deliveries: shared.deliveries.load(Ordering::SeqCst),
            reenabled_after_timeout_disable: reenabled,
            stopped_on_second_disable: second_disable,
            timeout_disables,
            user_disabled: shared.user_disabled.load(Ordering::SeqCst),
            suppress_armed: shared.suppress_armed,
            requested_secs: seconds,
            elapsed_secs: start.elapsed().as_secs(),
        })
    }

    // -- Multi-chord continuous tap source (scoped-tile entry point) --
    //
    // The bounded probe tap above (`run_event_tap_bounded`) runs one chord
    // for a fixed duration on the calling thread. The tile input owner needs
    // a continuous owned source instead: one tap over the whole catalogue,
    // created/driven/destroyed on the owner thread and serviced by its
    // runloop park (no timed slice). Matching reuses the exact
    // [`decide_tap_event`] contract (exact chord only, extras fail; repeats
    // forward as repeated KeyDown matches; modifier release clears pending;
    // Caps/Fn bits sit outside the mask so they neither match nor break).
    // Timeout disables are taken by [`TapSource::take_disable`], re-enable
    // on the same tap and verify before counting (an
    // unverified re-enable surfaces as [`TapPump::NeedsRecreate`] so the
    // caller installs a fresh tap); a user disable surfaces as
    // [`TapPump::UserDisabled`] so the caller releases interception while
    // gated and resumes or recreates when eligible (a logged recoverable
    // state; only a hard creation denial refuses). The callback stays
    // minimal (exact compare,
    // non-blocking forward of exact matches only, atomics) and never
    // touches the core, AX, logging, or blocking calls.

    /// One exact chord in a continuous tap source: tap tuning plus the key
    /// code forwarded on exact match. Plain data; the callback owns matching.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct TapChordSpec {
        pub want_flags: u64,
        pub flags_mask: u64,
        pub want_code: i64,
        pub key_code: u32,
    }

    /// One exact-chord tap hit: the matched key code plus the edge. Only
    /// exact matches cross the boundary — never raw deliveries, never titles
    /// or content.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct TapHit {
        pub key_code: u32,
        pub down: bool,
        /// Raw `CGEventFlags` bits at the event, so the input owner can
        /// re-apply the exact-chord match before forwarding.
        pub flags: u64,
        /// Stage-timing receipt stamp taken in the tap callback at delivery
        /// (microseconds since the stage-timing clock origin; 0 = untraced
        /// when timing is disabled). One flag load plus one clock read when
        /// enabled; never a log call.
        pub tap_us: u64,
    }

    /// Health of one bounded tap pump slice.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum TapPump {
        /// Slice pumped; interception still held (no disable observed, or a
        /// timeout disable re-enabled and verified inside the pump, counted
        /// in the report).
        Held,
        /// Slice pumped; a timeout disable was re-enabled on the same tap
        /// and verified (`CGEventTapIsEnabled` true), counted in the report.
        /// The owner logs the recovery.
        TimeoutRecovered,
        /// Slice pumped; a timeout disable was re-enabled on the same tap
        /// but did NOT verify (`CGEventTapIsEnabled` still false). The
        /// owner must install a fresh tap (never a second same-tap
        /// enable); a fresh creation refusal fails closed.
        NeedsRecreate,
        /// The tap was disabled by user input / Secure Input: the owner
        /// releases interception while gated and resumes or recreates when
        /// eligible (a logged recoverable state — the notification name
        /// alone never proves consent revocation, and the surveyed skhd
        /// tap-disabled restart re-enables both kinds). Only a hard
        /// creation denial refuses.
        UserDisabled,
    }

    /// Counters for one continuous tap source (terminal-JSON evidence).
    /// Counters are per-guard: the owner carries them across fresh-guard
    /// recreations so terminal evidence is cumulative, never reset by a
    /// recovery. Kinds stay distinct: timeout recoveries count only in
    /// `reenables_after_timeout`, user-input notifications only in
    /// `user_disables`, and enabled-readback-only recoveries (directly
    /// disabled with no OS notification) only in `unnotified_disables`.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
    pub struct TapSourceReport {
        pub matched: u32,
        pub suppressed: u32,
        pub deliveries: u32,
        /// Exact-chord hits the callback could not enqueue because the
        /// bounded owner channel was full (or, during teardown, closed).
        /// Matched edges lost before owner-side triage; never replayed.
        pub dropped: u32,
        pub reenables_after_timeout: u32,
        /// Observed `TapDisabledByUserInput` notifications (each one is a
        /// logged recoverable state, released while gated and resumed or
        /// recreated when eligible; never terminal by name alone).
        pub user_disables: u32,
        /// Owner-side enabled-readback-only recoveries: coalesced fallback
        /// checks that saw no OS notification yet read directly disabled
        /// (`CGEventTapIsEnabled` false). Never counted as a timeout.
        pub unnotified_disables: u32,
    }

    /// Pre-install chord table plus one KeyDown pending flag per chord.
    /// Construction is pure (no OS touch): the same preparation the live tap
    /// uses is available to offline tests. Pending state is per chord, so the
    /// table has no fixed capacity and one row's arm/clear never touches
    /// another row's suppression state.
    pub(crate) struct TapChordTable {
        chords: Vec<(TapTuning, u32, AtomicBool)>,
    }

    impl TapChordTable {
        pub(crate) fn prepare(chords: &[TapChordSpec]) -> Result<Self, TapSetupError> {
            if chords.is_empty() {
                return Err(TapSetupError::Runloop("empty chord table".to_owned()));
            }
            let chords = chords
                .iter()
                .map(|spec| {
                    (
                        TapTuning {
                            want_flags: spec.want_flags,
                            flags_mask: spec.flags_mask,
                            want_code: spec.want_code,
                        },
                        spec.key_code,
                        AtomicBool::new(false),
                    )
                })
                .collect();
            Ok(Self { chords })
        }

        /// One callback match pass: first exact chord wins. Each chord reads
        /// its own pending flag and the flag is written back only when the
        /// decision changed it (no per-event atomic store otherwise).
        pub(crate) fn step(
            &self,
            tap_kind: TapKeyKind,
            flags: u64,
            code: i64,
            suppress_armed: bool,
        ) -> Option<(u32, bool)> {
            for (tuning, key_code, pending) in &self.chords {
                let before = pending.load(Ordering::SeqCst);
                let mut pending_now = before;
                let decision = decide_tap_event(
                    tap_kind,
                    flags,
                    code,
                    *tuning,
                    suppress_armed,
                    &mut pending_now,
                );
                if pending_now != before {
                    pending.store(pending_now, Ordering::SeqCst);
                }
                if decision.matched {
                    return Some((*key_code, decision.suppress));
                }
            }
            None
        }

        #[cfg(test)]
        pub(crate) fn chord_count(&self) -> usize {
            self.chords.len()
        }

        #[cfg(test)]
        pub(crate) fn pending_at(&self, index: usize) -> bool {
            self.chords[index].2.load(Ordering::SeqCst)
        }
    }

    struct TapMultiShared {
        tx: SyncSender<TapHit>,
        table: TapChordTable,
        suppress_armed: bool,
        matched: AtomicU32,
        suppressed: AtomicU32,
        deliveries: AtomicU32,
        /// Exact-chord hits lost to a full (or teardown-closed) owner
        /// channel; counted in the same report as the match they lost.
        dropped: AtomicU32,
        /// Disable cause observed by the callback: 0 none, 1 timeout
        /// (recovered by `take_disable`), 2 user (refused by the caller).
        disable_kind: AtomicU32,
        reenables: AtomicU32,
        /// Observed user-disable notifications (terminal evidence; each one
        /// is a logged recoverable state for the owner, never terminal by
        /// name alone).
        user_disables: AtomicU32,
        /// Owner-side enabled-readback-only observations, recorded via
        /// [`TapSource::note_unnotified_disabled`]: coalesced fallback
        /// checks with no OS notification that still read directly
        /// disabled. Counted here, never as a timeout.
        unnotified: AtomicU32,
        /// Gate released (lock screen, Secure Input, unknown session): the
        /// callback passes everything untouched while set, so interception
        /// is released without destroying the tap; clearing resumes
        /// narrowly. The tap `enable()` wrapper has no disable leg, so the
        /// gate lives here instead of in the port state.
        /// While held, the callback consumes owned chords without consulting
        /// admission; the owner can refuse a consumed hit without effects.
        gated: AtomicBool,
        /// Fixture-only one-shot callback stall (milliseconds, 0 = off):
        /// the first exact-match KeyDown after creation sleeps this long
        /// INSIDE the tap callback to provoke a REAL OS
        /// `TapDisabledByTimeout` (never a manual callback). Set only by
        /// [`TapSource::create_stall_once`], which only the `input-session`
        /// fault-injection leg uses; production tile sources always run 0.
        stall_once_ms: AtomicU64,
        /// Drag-active Escape watch (tile drag-preview route only): when
        /// set and the route flag reads true, an otherwise-unmatched Escape
        /// KeyDown is forwarded as a [`TapHit`] (key code 53) WITHOUT
        /// suppression, so the client still receives the key and the drag
        /// session observes the cancel edge on the main thread. The
        /// coalesced `pending` flag is set on EVERY such edge (it never
        /// drops: the main thread drains it even when the channel is full),
        /// and `dropped` counts channel sends lost to a full queue. Set
        /// once by [`TapSource::set_drag_escape_watch`]; `None` disables
        /// (every non-tile caller). The callback takes it under `try_lock`
        /// and fails closed (no forward) when contended — never a block.
        /// Forwarding stays route-armed (run-wide while the drag route
        /// lives, so an Escape racing the arming down is never missed);
        /// the main thread consumes the cancel only while a gesture holds
        /// (gesture-scoped consumption).
        escape_watch: std::sync::Mutex<DragEscapeWatch>,
    }

    /// Drag Escape watch wiring: route-armed flag, coalesced pending
    /// flag (never lost), unsuppressed forward channel, and the full-queue
    /// drop counter. `None` disables (every non-tile caller).
    type DragEscapeWatch = Option<(
        Arc<AtomicBool>,
        Arc<AtomicBool>,
        SyncSender<TapHit>,
        Arc<AtomicU32>,
    )>;

    // Direct tap-state via the maintained `objc2-core-graphics` binding
    // (`CGEvent::tap_enable` / `CGEvent::tap_is_enabled` under the existing
    // `CGEvent` feature): the `core-graphics` tap wrapper exposes enable-only,
    // so the DIRECT disable/recovery fixture reads and writes state through
    // the maintained binding below instead of a hand-written `extern "C"`.
    // The live `core-graphics` tap Mach port and the `objc2` `CFMachPort`
    // name the same window-server port object, so the call borrows the live
    // port for the call only (never a foreign pointer across the boundary).
    // Shared runloop legs for the keyboard ([`TapSource`]) and mouse
    // ([`DragTapSource`]) taps: the three `unsafe` blocks below are the
    // only ones either tap needs (extern-static mode reads plus symmetric
    // add/remove of the tap's own runloop source). Sharing them keeps new
    // tap routes at zero additional `unsafe`.
    fn tap_runloop_add(source: &core_foundation::runloop::CFRunLoopSource) {
        use core_foundation::runloop::{CFRunLoop, kCFRunLoopDefaultMode};
        // SAFETY: extern-static mode read; the source is added here and
        // removed symmetrically in `tap_runloop_remove`; the tap Drop
        // invalidates the port (RAII disable).
        unsafe {
            CFRunLoop::get_current().add_source(source, kCFRunLoopDefaultMode);
        }
    }

    fn tap_runloop_remove(source: &core_foundation::runloop::CFRunLoopSource) {
        use core_foundation::runloop::{CFRunLoop, kCFRunLoopDefaultMode};
        // SAFETY: the source was added in `tap_runloop_add` on this thread;
        // removal is symmetric and idempotent; the tap port invalidates on
        // drop (RAII disable).
        unsafe {
            CFRunLoop::get_current().remove_source(source, kCFRunLoopDefaultMode);
        }
    }

    fn tap_port<'a>(
        tap: &'a core_graphics::event::CGEventTap<'static>,
    ) -> &'a objc2_core_foundation::CFMachPort {
        use core_foundation::base::TCFType as _;
        // SAFETY: the pointer is the live tap Mach port owned by `tap`
        // (borrowed for the call); both wrappers name the same CF object.
        unsafe {
            &*(tap.mach_port().as_concrete_TypeRef() as *const objc2_core_foundation::CFMachPort)
        }
    }

    /// Owned continuous tap over a chord table. Thread-bound by
    /// construction (tap plus runloop source; intentionally `!Send`). `Drop`
    /// removes the runloop source; the tap port invalidates with it.
    pub struct TapSource {
        tap: core_graphics::event::CGEventTap<'static>,
        runloop_source: core_foundation::runloop::CFRunLoopSource,
        shared: Arc<TapMultiShared>,
        _not_send: std::marker::PhantomData<std::rc::Rc<()>>,
    }

    impl TapSource {
        /// Create the tap over `chords` (non-empty exact chords; no fixed
        /// count cap). Fails closed when creation is denied (no consent) — a
        /// denial is `Err`, never a silent success. `suppress_armed` arms
        /// exact-chord KeyDown/KeyUp pair suppression for the tile catalogue;
        /// unmatched events always pass (`Keep`).
        pub fn create(
            chords: &[TapChordSpec],
            suppress_armed: bool,
            tx: &SyncSender<TapHit>,
        ) -> Result<Self, TapSetupError> {
            Self::create_inner(chords, suppress_armed, tx, 0)
        }

        /// Scoped tile tap over `chords`: consume-first — an owned exact
        /// chord always consumes (suppresses when armed, forwards the hit
        /// to the owner) while interception is held, regardless of scoped
        /// admission. The input owner attests session, foreground identity
        /// and scope, and typed topology outside the callback; unknown or
        /// stale evidence refuses the consumed hit without effects. Only the
        /// global lock, Secure Input, or unknown-session release passes owned
        /// chords untouched from inside the callback.
        /// Normal tile path; the fixture uses explicit unrestricted test
        /// gates at the owner instead.
        pub fn create_scoped(
            chords: &[TapChordSpec],
            suppress_armed: bool,
            tx: &SyncSender<TapHit>,
        ) -> Result<Self, TapSetupError> {
            Self::create_inner(chords, suppress_armed, tx, 0)
        }

        /// Fixture-only tap with a one-shot callback stall: identical to
        /// [`TapSource::create`] except the first exact-match KeyDown sleeps
        /// `stall_ms` (1..=2000) inside the callback to provoke a REAL OS
        /// `TapDisabledByTimeout`. Only the `input-session`
        /// `--stall-once-ms` leg uses this; production tile code must never
        /// call it (the tile factory defaults the stall to 0 and exposes no
        /// production path to set it).
        pub fn create_stall_once(
            chords: &[TapChordSpec],
            suppress_armed: bool,
            tx: &SyncSender<TapHit>,
            stall_ms: u64,
        ) -> Result<Self, TapSetupError> {
            if stall_ms == 0 || stall_ms > 2000 {
                return Err(TapSetupError::Runloop(format!(
                    "stall_ms must be 1..=2000, got {stall_ms}"
                )));
            }
            Self::create_inner(chords, suppress_armed, tx, stall_ms)
        }

        fn create_inner(
            chords: &[TapChordSpec],
            suppress_armed: bool,
            tx: &SyncSender<TapHit>,
            stall_once_ms: u64,
        ) -> Result<Self, TapSetupError> {
            use core_graphics::event::{
                CGEventTap, CGEventTapLocation, CGEventTapOptions, CGEventTapPlacement,
                CGEventType, CallbackResult, EventField,
            };

            let table = TapChordTable::prepare(chords)?;
            let shared = Arc::new(TapMultiShared {
                tx: tx.clone(),
                table,
                suppress_armed,
                matched: AtomicU32::new(0),
                suppressed: AtomicU32::new(0),
                deliveries: AtomicU32::new(0),
                dropped: AtomicU32::new(0),
                disable_kind: AtomicU32::new(0),
                reenables: AtomicU32::new(0),
                user_disables: AtomicU32::new(0),
                unnotified: AtomicU32::new(0),
                gated: AtomicBool::new(false),
                stall_once_ms: AtomicU64::new(stall_once_ms),
                escape_watch: std::sync::Mutex::new(None),
            });
            let callback_shared = shared.clone();
            let tap = CGEventTap::new(
                CGEventTapLocation::Session,
                CGEventTapPlacement::HeadInsertEventTap,
                CGEventTapOptions::Default,
                vec![
                    CGEventType::KeyDown,
                    CGEventType::KeyUp,
                    CGEventType::FlagsChanged,
                ],
                move |_proxy, etype, event| {
                    // Gated (lock screen, Secure Input, unknown session):
                    // pass everything untouched — interception released,
                    // nothing matched, nothing forwarded, nothing counted.
                    if callback_shared.gated.load(Ordering::SeqCst) {
                        return CallbackResult::Keep;
                    }
                    // Consume-first (Windows parity): scoped eligibility is
                    // NEVER consulted inside the callback. Owned exact chords
                    // always consume (suppress when armed, forward the hit)
                    // while interception is held; the input owner refuses
                    // consumed hits without effects if input admission
                    // denies. Known fullscreen is not a reason to refuse
                    // an armed command. Only the global `gated` release
                    // above passes the exact chord untouched.
                    // Disable notifications are control events, not chords:
                    // record them regardless of scoped eligibility (an
                    // ineligible interval must never swallow a disable the
                    // owner needs for recovery).
                    // `CGEventType` has no `PartialEq`; compare discriminants.
                    let kind = etype as u32;
                    if kind == CGEventType::TapDisabledByTimeout as u32 {
                        callback_shared.disable_kind.store(1, Ordering::SeqCst);
                        return CallbackResult::Keep;
                    }
                    if kind == CGEventType::TapDisabledByUserInput as u32 {
                        callback_shared.disable_kind.store(2, Ordering::SeqCst);
                        return CallbackResult::Keep;
                    }
                    let tap_kind = if kind == CGEventType::KeyDown as u32 {
                        TapKeyKind::KeyDown
                    } else if kind == CGEventType::KeyUp as u32 {
                        TapKeyKind::KeyUp
                    } else if kind == CGEventType::FlagsChanged as u32 {
                        TapKeyKind::Other
                    } else {
                        return CallbackResult::Keep;
                    };
                    let flags = event.get_flags().bits();
                    let code = event.get_integer_value_field(EventField::KEYBOARD_EVENT_KEYCODE);
                    // Own native switch chords pass untouched: the tiler's
                    // drag transfer posts tagged Ctrl+Left/Right; untagged
                    // user chords follow the normal match path below. The
                    // bypass sits BEFORE the deliveries count and the
                    // per-chord pending/match loop, so own chords are
                    // invisible in the counters (like the gated path), never arm suppression, never forward to the
                    // engine, and never trigger the fixture stall.
                    if crate::input_match::is_own_switch_chord(
                        event.get_integer_value_field(EventField::EVENT_SOURCE_USER_DATA),
                        tap_kind,
                        flags,
                        code,
                    ) {
                        return CallbackResult::Keep;
                    }
                    // Drag-active Escape watch (tile drag-preview route only):
                    // an otherwise-unmatched Escape KeyDown forwards as a
                    // TapHit WITHOUT suppression while the route flag reads
                    // true, so the client still receives the key and the
                    // main-thread drag session observes the cancel edge.
                    // The coalesced pending flag sets on every such edge
                    // (never lost: the main thread drains it alongside the
                    // channel); a full channel still counts its drop.
                    // Gated by the flag (no tile drag, no forward) and by
                    // try_lock (contended, no forward) — never a block, no
                    // AX/core/log contact. Falls through to the normal
                    // match loop below (Escape matches no tile chord).
                    if matches!(tap_kind, TapKeyKind::KeyDown)
                        && code == 53
                        && let Ok(watch) = callback_shared.escape_watch.try_lock()
                        && let Some((flag, pending, tx, dropped)) = watch.as_ref()
                        && flag.load(Ordering::SeqCst)
                    {
                        pending.store(true, Ordering::SeqCst);
                        if tx
                            .try_send(TapHit {
                                key_code: 53,
                                down: true,
                                flags,
                                tap_us: crate::stage_timing::intake_stamp(),
                            })
                            .is_err()
                        {
                            dropped.fetch_add(1, Ordering::SeqCst);
                        }
                    }
                    // No scoped gate here (consume-first): the match loop
                    // below consumes owned chords regardless of scoped
                    // eligibility; the owner refuses afterwards without
                    // effects.
                    if matches!(tap_kind, TapKeyKind::KeyDown | TapKeyKind::KeyUp) {
                        callback_shared.deliveries.fetch_add(1, Ordering::SeqCst);
                    }
                    // First exact match wins (tables are duplicate-free, so
                    // at most one arm matches). Minimal per-chord work:
                    // exact compare plus a non-blocking forward, with one
                    // per-chord pending flag updated only when it changes.
                    match callback_shared.table.step(
                        tap_kind,
                        flags,
                        code,
                        callback_shared.suppress_armed,
                    ) {
                        Some((key_code, suppress)) => {
                            callback_shared.matched.fetch_add(1, Ordering::SeqCst);
                            if callback_shared
                                .tx
                                .try_send(TapHit {
                                    key_code,
                                    down: matches!(tap_kind, TapKeyKind::KeyDown),
                                    flags,
                                    // Receipt stamp at delivery (before channel,
                                    // pump, and mapping): one flag load plus one
                                    // clock read when enabled, never a log call.
                                    tap_us: crate::stage_timing::intake_stamp(),
                                })
                                .is_err()
                            {
                                // Bounded owner channel full (or closed at
                                // teardown): this matched edge never reaches
                                // owner triage, so count it beside the match.
                                callback_shared.dropped.fetch_add(1, Ordering::SeqCst);
                            }
                            // Fixture-only one-shot stall: the first
                            // exact-match KeyDown sleeps inside the callback
                            // (consumed atomically, so exactly once) to
                            // provoke a REAL OS `TapDisabledByTimeout`.
                            // Zero in every production run: no sleep.
                            if matches!(tap_kind, TapKeyKind::KeyDown) {
                                let stall =
                                    callback_shared.stall_once_ms.swap(0, Ordering::SeqCst);
                                if stall > 0 {
                                    std::thread::sleep(std::time::Duration::from_millis(
                                        stall.min(2000),
                                    ));
                                }
                            }
                            if suppress {
                                callback_shared.suppressed.fetch_add(1, Ordering::SeqCst);
                                return CallbackResult::Drop;
                            }
                            CallbackResult::Keep
                        }
                        None => CallbackResult::Keep,
                    }
                },
            )
            .map_err(|()| {
                TapSetupError::Denied(
                    "CGEventTapCreate returned null (needs Accessibility consent for the stable bundle identity; grant in System Settings, then retry)"
                        .to_owned(),
                )
            })?;
            let runloop_source = tap.mach_port().create_runloop_source(0).map_err(|()| {
                TapSetupError::Runloop("runloop source creation failed".to_owned())
            })?;
            tap_runloop_add(&runloop_source);
            tap.enable();
            Ok(Self {
                tap,
                runloop_source,
                shared,
                _not_send: std::marker::PhantomData,
            })
        }

        /// Take the disable notification delivered by the owner's runloop.
        /// A timeout attempts one verified same-tap re-enable
        /// (`CGEventTapIsEnabled`): verified recoveries return
        /// [`TapPump::TimeoutRecovered`] (counted); an unverified re-enable
        /// returns [`TapPump::NeedsRecreate`] so the owner installs a fresh
        /// tap instead of enabling the same tap twice. A user disable
        /// returns [`TapPump::UserDisabled`] (counted); the owner releases
        /// interception while gated and resumes or recreates when eligible.
        /// `Held` means no notification was delivered; the owner's silent
        /// disable health check runs on its coalesced fallback turn.
        pub(crate) fn take_disable(&mut self) -> TapPump {
            match self.shared.disable_kind.swap(0, Ordering::SeqCst) {
                0 => TapPump::Held,
                1 => {
                    self.tap.enable();
                    if self.is_tap_direct_enabled() {
                        self.shared.reenables.fetch_add(1, Ordering::SeqCst);
                        TapPump::TimeoutRecovered
                    } else {
                        TapPump::NeedsRecreate
                    }
                }
                _ => {
                    self.shared.user_disables.fetch_add(1, Ordering::SeqCst);
                    TapPump::UserDisabled
                }
            }
        }

        /// Hold or release interception without destroying the tap: the
        /// Secure Input / lock gate releases while gated and resumes
        /// narrowly when the ordinary unlocked state returns. Implemented
        /// as a callback gate (pass everything untouched) because the
        /// maintained tap wrapper exposes no disable leg.
        pub fn set_enabled(&self, enabled: bool) {
            self.shared.gated.store(!enabled, Ordering::SeqCst);
        }

        /// Arm the drag-active Escape watch: while `active` reads true, an
        /// otherwise-unmatched Escape KeyDown forwards as an unsuppressed
        /// [`TapHit`] on `escape_tx` (the tile main loop drains it into
        /// the drag session; the client still receives the key) and sets
        /// the coalesced `escape_pending` flag (drained alongside the
        /// channel, so the cancel survives a full queue; `escape_dropped`
        /// counts channel sends lost that way). The tile drag route calls
        /// this once with its live flag; every other caller leaves the
        /// watch unset (`None` = never forward). Never blocks: the
        /// callback consults the flag plus a `try_lock` only.
        pub fn set_drag_escape_watch(
            &self,
            active: Arc<AtomicBool>,
            escape_pending: Arc<AtomicBool>,
            escape_tx: SyncSender<TapHit>,
            escape_dropped: Arc<AtomicU32>,
        ) {
            if let Ok(mut watch) = self.shared.escape_watch.lock() {
                *watch = Some((active, escape_pending, escape_tx, escape_dropped));
            }
        }

        /// Fixture-only DIRECT tap disable/enable at the OS level
        /// (maintained `CGEvent::tap_enable`): the tap stops
        /// receiving events while directly disabled, so exact chords pass
        /// through to the frontmost app. Only the `input-session`
        /// DIRECT legs use this (driven by the input
        /// owner thread from the factory's hold flag); production tile code
        /// must never call it.
        pub fn set_tap_direct_enabled(&self, enabled: bool) {
            // SAFETY: live-port borrow inside `tap_port` (see helper above);
            // the maintained binding performs the OS call.
            objc2_core_graphics::CGEvent::tap_enable(tap_port(&self.tap), enabled);
        }

        /// Actual OS tap-state readback (maintained
        /// `CGEvent::tap_is_enabled`): `false`
        /// after a DIRECT disable, `true` after recovery. The DIRECT legs
        /// gate on this reading (never on a callback atomic alone), and the
        /// production owner health-checks it on its coalesced fallback turn
        /// when no OS notification arrived.
        #[must_use]
        pub fn is_tap_direct_enabled(&self) -> bool {
            // SAFETY: same live-port borrow as above; read-only, no writes.
            objc2_core_graphics::CGEvent::tap_is_enabled(tap_port(&self.tap))
        }

        /// Re-enable the SAME tap and verify with an enabled readback
        /// (maintained bindings only, no hand-written FFI): true only when
        /// the tap reads enabled afterwards. The owner calls this for
        /// notification and readback-only recoveries; a false return means
        /// the owner must install a fresh tap instead (never a second
        /// same-tap enable).
        pub fn reenable_same_tap_verified(&self) -> bool {
            self.tap.enable();
            self.is_tap_direct_enabled()
        }

        /// Record one owner-side enabled-readback-only observation
        /// (coalesced fallback check with no OS notification that still read
        /// directly disabled). Counted separately from timeouts; the owner
        /// carries the count across fresh-guard recreations.
        pub fn note_unnotified_disabled(&self) {
            self.shared.unnotified.fetch_add(1, Ordering::SeqCst);
        }

        #[must_use]
        pub fn report(&self) -> TapSourceReport {
            TapSourceReport {
                matched: self.shared.matched.load(Ordering::SeqCst),
                suppressed: self.shared.suppressed.load(Ordering::SeqCst),
                deliveries: self.shared.deliveries.load(Ordering::SeqCst),
                dropped: self.shared.dropped.load(Ordering::SeqCst),
                reenables_after_timeout: self.shared.reenables.load(Ordering::SeqCst),
                user_disables: self.shared.user_disables.load(Ordering::SeqCst),
                unnotified_disables: self.shared.unnotified.load(Ordering::SeqCst),
            }
        }
    }

    impl Drop for TapSource {
        fn drop(&mut self) {
            tap_runloop_remove(&self.runloop_source);
        }
    }

    /// One mouse-tap drag edge: Meta+left press, held drag, or release.
    /// Positions ride as integers (CG global points rounded); `flags` is
    /// the raw `CGEventFlags` word so the owner re-derives the Meta chord
    /// exactly. Only consumed edges cross the boundary — never raw motion,
    /// never titles or content.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum DragMouseKind {
        Down,
        Drag,
        Up,
    }

    /// One consumed mouse-tap hit for the tile drag session.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct DragMouseHit {
        pub kind: DragMouseKind,
        pub x: i32,
        pub y: i32,
        pub flags: u64,
    }

    struct DragTapShared {
        tx: std::sync::mpsc::Sender<DragMouseHit>,
        gate: Arc<crate::drag_drop::DragTapGate>,
        meta_want: u64,
        meta_mask: u64,
        matched: AtomicU32,
        suppressed: AtomicU32,
        deliveries: AtomicU32,
        /// Disable cause observed by the callback: 0 none, 1 timeout
        /// (recovered inside `pump`), 2 user (refused by the caller).
        disable_kind: AtomicU32,
        reenables: AtomicU32,
        user_disables: AtomicU32,
        unnotified: AtomicU32,
        /// Gate released (lock screen, Secure Input, unknown session):
        /// the callback passes everything untouched while set.
        gated: AtomicBool,
    }

    /// Owned continuous mouse tap for the tile Meta+left drag route.
    /// Thread-bound by construction (tap plus runloop source;
    /// intentionally `!Send`). `Drop` removes the runloop source; the tap
    /// port invalidates with it.
    ///
    /// Pre-proven consume over the lock-free
    /// [`crate::drag_drop::DragTapGate`]: the callback consults only
    /// atomic snapshot state plus the Meta chord (never a lock, never AX /
    /// core / logging contact). A down consumes only when it matches the
    /// main thread's freshly proven eligibility snapshot; anything else
    /// passes untouched and remembers the pass-through gesture. Held
    /// capture is lock-independent, so a consumed down always balances
    /// through its consumed up even under main-thread contention. Only the
    /// global `gated` release passes events untouched from inside the
    /// callback. The channel is unbounded: a consumed edge is never lost
    /// to a full queue (send fails only when the main thread is gone, and
    /// the route then parks at teardown).
    pub struct DragTapSource {
        tap: core_graphics::event::CGEventTap<'static>,
        runloop_source: core_foundation::runloop::CFRunLoopSource,
        shared: Arc<DragTapShared>,
        _not_send: std::marker::PhantomData<std::rc::Rc<()>>,
    }

    impl DragTapSource {
        /// Create the mouse tap over left-button edges. `meta_want` plus
        /// `meta_mask` come from [`crate::input::cg_flag_bits`] for the
        /// run's configured Meta mapping (Control default, Command
        /// opt-in). `gate` is the pre-proven eligibility snapshot owned by
        /// the main thread. Fails closed when creation is denied (no
        /// consent) — a denial is `Err`, never a silent success.
        pub fn create(
            gate: &Arc<crate::drag_drop::DragTapGate>,
            meta_want: u64,
            meta_mask: u64,
            tx: &std::sync::mpsc::Sender<DragMouseHit>,
        ) -> Result<Self, TapSetupError> {
            use core_graphics::event::{
                CGEventTap, CGEventTapLocation, CGEventTapOptions, CGEventTapPlacement,
                CGEventType, CallbackResult,
            };

            let shared = Arc::new(DragTapShared {
                tx: tx.clone(),
                gate: Arc::clone(gate),
                meta_want,
                meta_mask,
                matched: AtomicU32::new(0),
                suppressed: AtomicU32::new(0),
                deliveries: AtomicU32::new(0),
                disable_kind: AtomicU32::new(0),
                reenables: AtomicU32::new(0),
                user_disables: AtomicU32::new(0),
                unnotified: AtomicU32::new(0),
                gated: AtomicBool::new(false),
            });
            let callback_shared = shared.clone();
            let tap = CGEventTap::new(
                CGEventTapLocation::Session,
                CGEventTapPlacement::HeadInsertEventTap,
                CGEventTapOptions::Default,
                vec![
                    CGEventType::LeftMouseDown,
                    CGEventType::LeftMouseDragged,
                    CGEventType::LeftMouseUp,
                ],
                move |_proxy, etype, event| {
                    if callback_shared.gated.load(Ordering::SeqCst) {
                        return CallbackResult::Keep;
                    }
                    // `CGEventType` has no `PartialEq`; compare discriminants.
                    let kind = etype as u32;
                    if kind == CGEventType::TapDisabledByTimeout as u32 {
                        callback_shared.disable_kind.store(1, Ordering::SeqCst);
                        return CallbackResult::Keep;
                    }
                    if kind == CGEventType::TapDisabledByUserInput as u32 {
                        callback_shared.disable_kind.store(2, Ordering::SeqCst);
                        return CallbackResult::Keep;
                    }
                    let mouse = if kind == CGEventType::LeftMouseDown as u32 {
                        DragMouseKind::Down
                    } else if kind == CGEventType::LeftMouseDragged as u32 {
                        DragMouseKind::Drag
                    } else if kind == CGEventType::LeftMouseUp as u32 {
                        DragMouseKind::Up
                    } else {
                        return CallbackResult::Keep;
                    };
                    callback_shared.deliveries.fetch_add(1, Ordering::SeqCst);
                    let flags = event.get_flags().bits();
                    let point = event.location();
                    let x = point.x.round().clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32;
                    let y = point.y.round().clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32;
                    // Lock-free pre-proven consume over the shared gate
                    // (never a lock, never AX/core/log contact): a down
                    // consumes only when it matches the main thread's
                    // freshly proven snapshot; held edges consume through
                    // the lock-independent capture; everything else passes
                    // untouched with pass-through memory. The unbounded
                    // send fails only when the main thread is gone.
                    let meta = flags & callback_shared.meta_mask == callback_shared.meta_want;
                    let consume = match mouse {
                        DragMouseKind::Down => callback_shared.gate.try_consume_down(x, y, meta),
                        DragMouseKind::Drag => callback_shared.gate.consume_held_drag(),
                        DragMouseKind::Up => callback_shared.gate.consume_up(),
                    };
                    if !consume {
                        return CallbackResult::Keep;
                    }
                    callback_shared.matched.fetch_add(1, Ordering::SeqCst);
                    if callback_shared
                        .tx
                        .send(DragMouseHit {
                            kind: mouse,
                            x,
                            y,
                            flags,
                        })
                        .is_err()
                    {
                        // The main thread is gone (teardown): release the
                        // capture so a late restart never inherits it, and
                        // pass the edge (nothing left to arm).
                        callback_shared.gate.cancel();
                        return CallbackResult::Keep;
                    }
                    callback_shared.suppressed.fetch_add(1, Ordering::SeqCst);
                    CallbackResult::Drop
                },
            )
            .map_err(|()| {
                TapSetupError::Denied(
                    "CGEventTapCreate returned null (needs Accessibility consent for the stable bundle identity; grant in System Settings, then retry)"
                        .to_owned(),
                )
            })?;
            let runloop_source = tap.mach_port().create_runloop_source(0).map_err(|()| {
                TapSetupError::Runloop("runloop source creation failed".to_owned())
            })?;
            tap_runloop_add(&runloop_source);
            tap.enable();
            Ok(Self {
                tap,
                runloop_source,
                shared,
                _not_send: std::marker::PhantomData,
            })
        }

        /// Take the disable notification delivered by the owner's runloop.
        /// A timeout attempts one verified same-tap re-enable; on failure
        /// the owner recreates instead of enabling the same tap twice.
        pub(crate) fn take_disable(&mut self) -> TapPump {
            match self.shared.disable_kind.swap(0, Ordering::SeqCst) {
                0 => TapPump::Held,
                1 => {
                    self.tap.enable();
                    if self.is_tap_direct_enabled() {
                        self.shared.reenables.fetch_add(1, Ordering::SeqCst);
                        TapPump::TimeoutRecovered
                    } else {
                        TapPump::NeedsRecreate
                    }
                }
                _ => {
                    self.shared.user_disables.fetch_add(1, Ordering::SeqCst);
                    TapPump::UserDisabled
                }
            }
        }

        /// Hold or release interception without destroying the tap (same
        /// callback-gate shape as [`TapSource::set_enabled`]).
        pub fn set_enabled(&self, enabled: bool) {
            self.shared.gated.store(!enabled, Ordering::SeqCst);
        }

        /// Actual OS tap-state readback (maintained
        /// `CGEvent::tap_is_enabled`).
        #[must_use]
        pub fn is_tap_direct_enabled(&self) -> bool {
            // SAFETY: same live-port borrow as `TapSource`; read-only.
            objc2_core_graphics::CGEvent::tap_is_enabled(tap_port(&self.tap))
        }

        /// Record one owner-side enabled-readback-only observation.
        pub fn note_unnotified_disabled(&self) {
            self.shared.unnotified.fetch_add(1, Ordering::SeqCst);
        }

        #[must_use]
        pub fn report(&self) -> TapSourceReport {
            TapSourceReport {
                matched: self.shared.matched.load(Ordering::SeqCst),
                suppressed: self.shared.suppressed.load(Ordering::SeqCst),
                deliveries: self.shared.deliveries.load(Ordering::SeqCst),
                // The mouse tap's channel is unbounded; a failed send is a
                // teardown refusal, not a matched-edge queue loss.
                dropped: 0,
                reenables_after_timeout: self.shared.reenables.load(Ordering::SeqCst),
                user_disables: self.shared.user_disables.load(Ordering::SeqCst),
                unnotified_disables: self.shared.unnotified.load(Ordering::SeqCst),
            }
        }
    }

    impl Drop for DragTapSource {
        fn drop(&mut self) {
            tap_runloop_remove(&self.runloop_source);
        }
    }

    // -- Scoped-tile read-only substrate (no titles, no writes) --
    //
    // Every reader below is a bounded AX/AppKit/CG read with no mutation and
    // no title acquisition. AX readers assume the caller set a finite
    // messaging timeout on the element first (a refused timeout aborts the
    // narrow operation before any join/read). Attribute-name prior art:
    // - role/subrole/minimized/fullscreen/size-settability: yabai
    //   `src/window.c` (`window_is_minimized`, `window_is_fullscreen` over
    //   `kAXFullscreenAttribute = "AXFullScreen"`, `window_ax_can_resize`
    //   over `AXUIElementIsAttributeSettable(kAXSizeAttribute)`) at
    //   https://github.com/asmvik/yabai/blob/dd845723416f5fe92af49fad5ebab00369e07edd/src/window.c
    // - role/subrole/minimized/fullscreen(`AXFullscreen` spelling)/resizable:
    //   rift `src/sys/axuielement.rs` + `src/sys/app.rs` at
    //   https://github.com/acsandmann/rift/blob/8114ccc534b5c9a7e6a77ce27568d8739be9216f/src/sys/axuielement.rs
    // - size settability: glide `src/sys/app.rs` (`is_settable(size)`) at
    //   https://github.com/tmandry/glide/blob/ef3b30f88445fe4b517eb4c60023011f6d3725dd/src/sys/app.rs
    //   and Silica `SIAccessibilityElement.m` (`isSizeWriteable`) at
    //   https://github.com/ianyh/Silica/blob/ebead82a28486e7719b7ed69633ecfed8a4fe2d2/Silica/Sources/SIAccessibilityElement.m
    // - min size (`AXMinSize`, then `AXMinimumSize`): Rectangle
    //   `AXExtension.swift` at
    //   https://github.com/rxhanson/Rectangle/blob/1d46069c27b3b0564bd7cc1e6d97bf6d53093079/Rectangle/Rectangle/Utilities/AXExtension.swift
    //   (no surveyed source reads an AX max size: max stays `None`, TBD).
    // - activation policy gate (`Regular` only): rift `src/sys/app.rs`
    //   (`activationPolicy() != Regular` skips) and glide (same shape).
    // - display/Space-change notifications (`NSApplicationDidChangeScreenParametersNotification`,
    //   `NSWorkspaceActiveSpaceDidChangeNotification`): glide
    //   `src/actor/notification_center.rs` and rift
    //   `src/actor/notification_center.rs` (observer wiring itself is later
    //   work; this unit exposes poll-changed over revisions instead).
    // `AXModal` has NO surveyed prior art: it is probed read-only and
    // `None` on any unsupported read, never defaulted here.

    /// String AX read (`AXRole`/`AXSubrole`). `Ok(None)` is honest unknown
    /// (missing value or non-string); `Err` is a real read failure.
    pub fn ax_string_attribute(element: &AxElement, name: &str) -> Result<Option<String>, i32> {
        match element.copy_attribute(name) {
            // `kAXErrorNoValue`: attribute present but valueless.
            Err(AX_NO_VALUE) => Ok(None),
            Err(code) => Err(code),
            Ok(value) => match value.downcast::<CFString>() {
                Ok(s) => Ok(Some(s.to_string())),
                Err(_) => Ok(None),
            },
        }
    }

    /// Boolean AX read. No defaults: an unreadable attribute is `Err`, so
    /// callers carry `None` (unknown) instead of inventing a state.
    pub fn ax_bool_attribute(element: &AxElement, name: &str) -> Result<bool, i32> {
        use objc2_core_foundation::CFBoolean;
        let value = element.copy_attribute(name)?;
        value
            .downcast::<CFBoolean>()
            .map(|b| b.as_bool())
            .map_err(|_| AX_NOT_IMPLEMENTED)
    }

    /// Boolean AX write (owned minimize/restore leg: `AXMinimized`).
    /// Safety audit: same shape as the frame setters above — stack-lived
    /// inputs only (`CFString` name plus a retained `CFBoolean` built by
    /// value, never a raw pointer the caller owns); the maintained
    /// `AXValue`-free path calls `set_attribute_value` on the live element
    /// with both arguments in maintained wrappers, and the returned status
    /// is the only effect read (callers must read back separately: an
    /// accepted status is never state proof). Scoped to the
    /// owned-test-control path ([`crate::ax::set_minimized_owned`]), which
    /// owns entry/exe/nonce/CG revalidation around every call; no other
    /// caller may adopt this for foreign windows.
    pub fn ax_set_bool_attribute(element: &AxElement, name: &str, value: bool) -> Result<(), i32> {
        use objc2_core_foundation::{CFBoolean, CFString};
        let attr = CFString::from_str(name);
        let flag = CFBoolean::new(value);
        // SAFETY: live element/name/value in maintained wrappers; status is
        // the only effect read.
        let status = unsafe { element.inner.set_attribute_value(&attr, flag) }.0;
        if status == 0 { Ok(()) } else { Err(status) }
    }

    /// `AXSize` settability (`AXUIElementIsAttributeSettable`). Carried fact
    /// only: no admission inference is drawn from it (TBD lane, see
    /// [`crate::classifier`]).
    pub fn ax_is_size_settable(element: &AxElement) -> Result<bool, i32> {
        let attr = CFString::from_str("AXSize");
        let mut raw: u8 = 0;
        // SAFETY: out-pointer is a live local; status gates the read.
        // `Boolean` is an 8-bit Darwin type; nonzero means settable.
        let status = unsafe {
            element.inner.is_attribute_settable(
                &attr,
                NonNull::new(std::ptr::addr_of_mut!(raw)).expect("non-null"),
            )
        };
        if status.0 == 0 {
            Ok(raw != 0)
        } else {
            Err(status.0)
        }
    }

    /// One CGSize AX read. Unsupported/missing shapes are `Ok(None)`, never
    /// guessed; real failures are `Err`.
    fn ax_cgsize_attribute(element: &AxElement, name: &str) -> Result<Option<(f64, f64)>, i32> {
        let value = match element.copy_attribute(name) {
            // NoValue / AttributeUnsupported / NotImplemented: no usable
            // bound here (the caller tries the next name or reports none).
            Err(AX_NO_VALUE) | Err(AX_ATTRIBUTE_UNSUPPORTED) | Err(AX_NOT_IMPLEMENTED) => {
                return Ok(None);
            }
            Err(code) => return Err(code),
            Ok(value) => value,
        };
        let size: CFRetained<AXValue> = value.downcast().map_err(|_| AX_NOT_IMPLEMENTED)?;
        let mut raw = CGSize {
            width: 0.0,
            height: 0.0,
        };
        // SAFETY: value lives in a maintained wrapper; the out-pointer is a
        // live local; the boolean result gates use.
        let ok = unsafe {
            size.value(
                AXValueType::CGSize,
                NonNull::new(std::ptr::addr_of_mut!(raw) as *mut std::ffi::c_void)
                    .expect("non-null"),
            )
        };
        if !ok {
            return Ok(None);
        }
        if raw.width.is_finite() && raw.height.is_finite() && raw.width >= 0.0 && raw.height >= 0.0
        {
            Ok(Some((raw.width, raw.height)))
        } else {
            Ok(None)
        }
    }

    /// Actual minimum size probe: `AXMinSize`, then `AXMinimumSize`
    /// (Rectangle prior art above). Unsupported everywhere is `Ok(None)`.
    /// There is deliberately no max-size probe: no surveyed source reads an
    /// AX max size, so max stays `None` (TBD), never inferred from
    /// settability.
    pub fn ax_min_size(element: &AxElement) -> Result<Option<(f64, f64)>, i32> {
        for name in ["AXMinSize", "AXMinimumSize"] {
            if let Some(min) = ax_cgsize_attribute(element, name)? {
                return Ok(Some(min));
            }
        }
        Ok(None)
    }

    /// Fullscreen state with both surveyed spellings: yabai's `AXFullScreen`
    /// first, rift's `AXFullscreen` as fallback. Still unreadable after both
    /// is `Err` (unknown), never a defaulted state.
    pub fn ax_fullscreen_state(element: &AxElement) -> Result<bool, i32> {
        match ax_bool_attribute(element, "AXFullScreen") {
            Err(AX_ATTRIBUTE_UNSUPPORTED) | Err(AX_NO_VALUE) | Err(AX_NOT_IMPLEMENTED) => {
                ax_bool_attribute(element, "AXFullscreen")
            }
            other => other,
        }
    }

    /// Runtime AX attribute names (names only, never values).
    /// Sorted and deduplicated. `Ok` is the full advertised list; `Err` is
    /// already an exact status string: the native [`ax_error_name`] on AX
    /// failure, or a `local: ...` string on local conditions (null array,
    /// over the entry/length/byte bounds, unreadable entry). The bounds cap
    /// diagnostic cost only: names remain runtime strings from the target,
    /// so bounded reads are not proof they carry no app data. Read-only
    /// diagnostic: proves whether attributes such as `AXZoomed` are
    /// advertised without reading values.
    pub fn ax_attribute_names(element: &AxElement) -> Result<Vec<String>, String> {
        const MAX_ATTR_NAMES: usize = 512;
        const MAX_ATTR_NAME_LEN: usize = 128;
        const MAX_ATTR_NAMES_BYTES: usize = 8192;
        let mut raw: *const CFArray = std::ptr::null();
        // SAFETY: live element from a checked constructor; the out-pointer
        // is a live stack local; a nonzero status returns `Err` with no use
        // of `raw`. Copy rule: success yields a +1 retained array, wrapped
        // exactly once below.
        let status = unsafe {
            element
                .inner
                .copy_attribute_names(NonNull::new(std::ptr::addr_of_mut!(raw)).expect("non-null"))
        };
        if status.0 != 0 {
            return Err(ax_error_name(status.0));
        }
        if raw.is_null() {
            return Err("local: null attribute-names array".to_owned());
        }
        let untyped: CFRetained<CFArray> =
            unsafe { CFRetained::from_raw(NonNull::new(raw as *mut CFArray).expect("non-null")) };
        if untyped.len() > MAX_ATTR_NAMES {
            return Err(format!(
                "local: {} attribute names exceed {MAX_ATTR_NAMES}",
                untyped.len()
            ));
        }
        // SAFETY: top-level kind verified as `CFArray` by the typed pointer
        // above; viewed as `CFArray<CFType>` (layouts identical; every CF
        // object is a `CFType`). Entries are checked-downcast to `CFString`
        // below; non-string entries are skipped, never guessed. Over-long
        // or over-budget lists are an explicit local error, never a silent
        // truncation or an inferred absence.
        let array: CFRetained<CFArray<CFType>> = unsafe { CFRetained::cast_unchecked(untyped) };
        let mut out = Vec::new();
        let mut total_bytes = 0usize;
        for i in 0..array.len() {
            let item = array
                .get(i)
                .ok_or_else(|| "local: unreadable attribute-names entry".to_owned())?;
            if let Ok(name) = item.downcast::<CFString>() {
                let name = name.to_string();
                if name.len() > MAX_ATTR_NAME_LEN {
                    return Err(format!(
                        "local: attribute name exceeds {MAX_ATTR_NAME_LEN} bytes"
                    ));
                }
                total_bytes += name.len();
                if total_bytes > MAX_ATTR_NAMES_BYTES {
                    return Err(format!(
                        "local: attribute names exceed {MAX_ATTR_NAMES_BYTES} bytes"
                    ));
                }
                out.push(name);
            }
        }
        out.sort();
        out.dedup();
        Ok(out)
    }

    /// `AXActionNames` of one AX element (read-only diagnostic). Names stay
    /// runtime strings from the target, so a bounded read is not proof they
    /// carry no app data. Same bounds and local-error discipline as
    /// [`ax_attribute_names`]: over-long lists/names/budgets are explicit
    /// local errors, never a silent truncation or an inferred absence.
    pub fn ax_action_names(element: &AxElement) -> Result<Vec<String>, String> {
        const MAX_ACTION_NAMES: usize = 256;
        const MAX_ACTION_NAME_LEN: usize = 128;
        const MAX_ACTION_NAMES_BYTES: usize = 4096;
        let mut raw: *const CFArray = std::ptr::null();
        // SAFETY: live element from a checked constructor; the out-pointer
        // is a live stack local; a nonzero status returns `Err` with no use
        // of `raw`. Copy rule: success yields a +1 retained array, wrapped
        // exactly once below.
        let status = unsafe {
            element
                .inner
                .copy_action_names(NonNull::new(std::ptr::addr_of_mut!(raw)).expect("non-null"))
        };
        if status.0 != 0 {
            return Err(ax_error_name(status.0));
        }
        if raw.is_null() {
            return Err("local: null action-names array".to_owned());
        }
        let untyped: CFRetained<CFArray> =
            unsafe { CFRetained::from_raw(NonNull::new(raw as *mut CFArray).expect("non-null")) };
        if untyped.len() > MAX_ACTION_NAMES {
            return Err(format!(
                "local: {} action names exceed {MAX_ACTION_NAMES}",
                untyped.len()
            ));
        }
        // SAFETY: top-level kind verified as `CFArray` by the typed pointer
        // above; viewed as `CFArray<CFType>` (layouts identical; every CF
        // object is a `CFType`). Entries are checked-downcast to `CFString`
        // below; non-string entries are skipped, never guessed.
        let array: CFRetained<CFArray<CFType>> = unsafe { CFRetained::cast_unchecked(untyped) };
        let mut out = Vec::new();
        let mut total_bytes = 0usize;
        for i in 0..array.len() {
            let item = array
                .get(i)
                .ok_or_else(|| "local: unreadable action-names entry".to_owned())?;
            if let Ok(name) = item.downcast::<CFString>() {
                let name = name.to_string();
                if name.len() > MAX_ACTION_NAME_LEN {
                    return Err(format!(
                        "local: action name exceeds {MAX_ACTION_NAME_LEN} bytes"
                    ));
                }
                total_bytes += name.len();
                if total_bytes > MAX_ACTION_NAMES_BYTES {
                    return Err(format!(
                        "local: action names exceed {MAX_ACTION_NAMES_BYTES} bytes"
                    ));
                }
                out.push(name);
            }
        }
        out.sort();
        out.dedup();
        Ok(out)
    }

    /// One sub-element via a named accessor attribute (`AXZoomButton`,
    /// `AXFullScreenButton`, ...). `Ok` is the joined element; `Err` is
    /// already an exact status string: the native [`ax_error_name`] when the
    /// read fails, or a `local: ...` string when the value is not an
    /// element. A missing or non-element value is never guessed. Read-only.
    pub fn ax_element_attribute(element: &AxElement, name: &str) -> Result<AxElement, String> {
        let value = element.copy_attribute(name).map_err(ax_error_name)?;
        let inner: CFRetained<AXUIElement> = value
            .downcast()
            .map_err(|_| format!("local: non-element value for {name}"))?;
        Ok(AxElement {
            inner,
            _not_send: std::marker::PhantomData,
        })
    }

    /// Presence of one named sub-element accessor (`AXCloseButton`,
    /// `AXZoomButton`, `AXMinimizeButton`, `AXFullScreenButton`, ...).
    /// `Absent` is reserved for an observed `kAXErrorNoValue`; any other
    /// status, or a readable value that is not an AX element, is
    /// `Indeterminate` (unknown, never absence). Read-only.
    pub fn ax_attribute_presence(element: &AxElement, name: &str) -> super::AxAttributePresence {
        match element.copy_attribute(name) {
            Err(code) if code == AX_NO_VALUE => super::AxAttributePresence::Absent,
            Err(_) => super::AxAttributePresence::Indeterminate,
            Ok(value) => {
                if value.downcast::<AXUIElement>().is_ok() {
                    super::AxAttributePresence::Present
                } else {
                    super::AxAttributePresence::Indeterminate
                }
            }
        }
    }

    /// Whether the app owning `pid` is hidden (`NSRunningApplication.isHidden`,
    /// public AppKit, no AX consent involved). Caller-thread read (main);
    /// unknown pids are `Err`, never assumed visible.
    pub fn app_hidden_for_pid(pid: i32) -> Result<bool, String> {
        if pid <= 1 {
            return Err(format!("refusing reserved pid {pid}"));
        }
        use objc2_app_kit::NSRunningApplication;
        match NSRunningApplication::runningApplicationWithProcessIdentifier(pid) {
            Some(app) => Ok(app.isHidden()),
            None => Err(format!("no running application for pid {pid}")),
        }
    }

    /// Raw activation policy for `pid` (`NSApplicationActivationPolicy`
    /// discriminant: 0=Regular, 1=Accessory, 2=Prohibited). Mapped to
    /// [`crate::classifier::ActivationPolicy`] by the pure layer; unknown
    /// pids or values are errors there, never guessed policy.
    pub fn activation_policy_raw_for_pid(pid: i32) -> Result<i64, String> {
        if pid <= 1 {
            return Err(format!("refusing reserved pid {pid}"));
        }
        use objc2_app_kit::NSRunningApplication;
        match NSRunningApplication::runningApplicationWithProcessIdentifier(pid) {
            Some(app) => Ok(app.activationPolicy().0 as i64),
            None => Err(format!("no running application for pid {pid}")),
        }
    }

    /// Hidden state, raw activation policy, and bundle ID for `pid` from
    /// one fresh `NSRunningApplication` handle
    /// (`runningApplicationWithProcessIdentifier`): one lookup instead of
    /// separate hidden/policy handles plus a workspace-wide bundle scan.
    /// Public AppKit only (no AX consent), and no launch-date or
    /// executable computation — that PID-reuse binding stays
    /// [`ns_app_identity_for_pid`]'s separate job. `NSRunningApplication`
    /// model-object reads involve no view, window, runloop, or
    /// notification state, so per-app AX owners may call this off the
    /// main thread (the same justified exception as
    /// [`ns_app_identity_for_pid`]). A reserved pid or a pid with no
    /// running-application entry fails closed (`Err`, never assumed
    /// visible or policy); a nil or empty bundle identifier reads back
    /// as `bundle_id: None`, never an error on that leg.
    pub fn app_model_facts_for_pid(pid: i32) -> Result<super::NsAppModelFacts, String> {
        if pid <= 1 {
            return Err(format!("refusing reserved pid {pid}"));
        }
        use objc2_app_kit::NSRunningApplication;
        let app = NSRunningApplication::runningApplicationWithProcessIdentifier(pid)
            .ok_or_else(|| format!("no running application for pid {pid}"))?;
        Ok(super::NsAppModelFacts {
            hidden: app.isHidden(),
            activation_policy_raw: app.activationPolicy().0 as i64,
            bundle_id: app
                .bundleIdentifier()
                .map(|b| b.to_string())
                .filter(|b| !b.is_empty()),
        })
    }

    /// One CGWindowList entry without the title leg: identity plus geometry
    /// plus layer/on-screen only. No `kCGWindowName` read, no owner names, no
    /// content — and therefore nothing to log.
    #[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
    pub struct CgWindowBasic {
        pub wid: u32,
        pub pid: u32,
        pub layer: i32,
        pub onscreen: bool,
        pub bounds: CgBounds,
    }

    /// Complete title-free inventory for qualification-only global absence
    /// proofs: every window-server entry is parsed (no
    /// [`crate::config::MAX_WINDOWS`] truncation), with the array's total
    /// count and the number skipped without a readable positive ID/PID.
    /// A global "no window of owner PID X" claim is valid only when this
    /// read succeeded and `skipped == 0`; a missing layer still defaults
    /// to 0 in the shared parser, so an unknown-layer window of the
    /// queried PID counts as presentation (conservative).
    #[derive(Debug, Clone, PartialEq)]
    pub struct CgWindowListComplete {
        pub windows: Vec<CgWindowBasic>,
        pub total: usize,
        pub skipped: usize,
    }

    /// Title-free window list: the same maintained binding as
    /// [`cg_window_list_all`], parsed with the title leg skipped (no title
    /// acquisition, not even transiently).
    pub fn cg_window_list_basic() -> Result<Vec<CgWindowBasic>, String> {
        cg_window_list_inner(false).map(|list| {
            list.into_iter()
                .map(|w| CgWindowBasic {
                    wid: w.wid,
                    pid: w.pid,
                    layer: w.layer,
                    onscreen: w.onscreen,
                    bounds: w.bounds,
                })
                .collect()
        })
    }

    /// Qualification-only complete inventory (see
    /// [`CgWindowListComplete`]): same title-free parser, never truncated,
    /// skipped unknown-owner rows counted rather than dropped silently.
    /// Production readers keep [`cg_window_list_basic`] unchanged.
    pub fn cg_window_list_complete() -> Result<CgWindowListComplete, String> {
        let (list, stats) = cg_window_list_inner_full(false, true)?;
        Ok(CgWindowListComplete {
            windows: list
                .into_iter()
                .map(|w| CgWindowBasic {
                    wid: w.wid,
                    pid: w.pid,
                    layer: w.layer,
                    onscreen: w.onscreen,
                    bounds: w.bounds,
                })
                .collect(),
            total: stats.total,
            skipped: stats.skipped,
        })
    }

    /// AppKit display in global bottom-left points: full frame plus the
    /// menu/Dock-excluded visible frame plus backing scale. Plain data only.
    #[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
    pub struct DisplayRect {
        pub x: f64,
        pub y: f64,
        pub w: f64,
        pub h: f64,
    }

    /// One display snapshot row: CG display ID plus the exact managed
    /// display UUID (public `CGDisplayCreateUUIDFromDisplayID`, never a
    /// private symbol) plus AppKit frames plus scale. `uuid` is `None` only
    /// when the public lookup fails (unknown, never guessed). No names, no
    /// content.
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    pub struct NsDisplay {
        pub cg_id: u32,
        pub uuid: Option<String>,
        pub frame: DisplayRect,
        pub visible: DisplayRect,
        pub scale: f64,
    }

    /// Read-only display snapshot. MUST run on the main thread (AppKit
    /// `NSScreen`); any other thread fails closed before touching UI state.
    /// Points throughout (never physical pixels); the AppKit bottom-left to
    /// CG/AX top-left conversion is pure (see [`crate::topology`]) so mixed
    /// scales need no pixel math.
    pub fn ns_display_snapshot() -> Result<Vec<NsDisplay>, String> {
        use objc2::MainThreadMarker;
        use objc2_app_kit::NSScreen;
        let Some(mtm) = MainThreadMarker::new() else {
            return Err("display snapshot requires the main thread".to_owned());
        };
        let screens = NSScreen::screens(mtm);
        let count = screens.len().min(MAX_DISPLAYS);
        let mut out = Vec::with_capacity(count);
        for i in 0..count {
            let screen = screens.objectAtIndex(i);
            let frame = screen.frame();
            let visible = screen.visibleFrame();
            let cg_id = screen.CGDirectDisplayID();
            out.push(NsDisplay {
                cg_id,
                uuid: cg_display_uuid(cg_id),
                frame: DisplayRect {
                    x: frame.origin.x,
                    y: frame.origin.y,
                    w: frame.size.width,
                    h: frame.size.height,
                },
                visible: DisplayRect {
                    x: visible.origin.x,
                    y: visible.origin.y,
                    w: visible.size.width,
                    h: visible.size.height,
                },
                scale: screen.backingScaleFactor(),
            });
        }
        Ok(out)
    }

    /// Whether the session uses separate Spaces per display (public
    /// `NSScreen.screensHaveSeparateSpaces`, the AppKit reading of the
    /// Mission Control "Displays have separate Spaces" setting that rift
    /// probes as `SLSGetSpaceManagementMode(cid) == 1`). `None` off the main
    /// thread (unknown, never guessed). The pure layer homes unified
    /// (non-separate) sessions conservatively: a single SLS row shares its
    /// current Space across displays; anything else refuses.
    /// Standalone probes must initialize AppKit first: `NSScreen` returns a
    /// stale `false` before the shared application exists. Creating the
    /// singleton neither finishes launching nor activates the application.
    pub fn ns_separate_spaces() -> Option<bool> {
        use objc2::MainThreadMarker;
        use objc2_app_kit::{NSApplication, NSScreen};
        let mtm = MainThreadMarker::new()?;
        let _ = NSApplication::sharedApplication(mtm);
        Some(NSScreen::screensHaveSeparateSpaces(mtm))
    }

    /// Managed display UUID for a CG display ID via the PUBLIC
    /// `CGDisplayCreateUUIDFromDisplayID` (CoreGraphics, create-rule +1).
    /// No maintained `objc2` binding covers it, so the public symbol resolves
    /// dynamically exactly like the other uncovered tables here; a missing
    /// symbol or null result is `None`, never a guessed UUID. Stringified
    /// with the maintained `CFUUID::new_string` (`CFUUIDCreateString`).
    pub fn cg_display_uuid(display_id: u32) -> Option<String> {
        use objc2_core_foundation::{CFRetained, CFUUID};
        if display_id == 0 {
            return None;
        }
        let table = cg_uuid_table()?;
        // SAFETY: resolved non-null public symbol; plain integer in;
        // create-rule +1 out (null-checked); owned exactly once below.
        let uuid: CFRetained<CFUUID> = unsafe {
            let raw = (table.create)(display_id);
            CFRetained::from_raw(std::ptr::NonNull::new(raw as *mut CFUUID)?)
        };
        let text = CFUUID::new_string(None, Some(&uuid))?;
        let uuid = text.to_string();
        if uuid.is_empty() { None } else { Some(uuid) }
    }

    struct CgUuidTable {
        create: unsafe extern "C" fn(u32) -> *mut std::ffi::c_void,
    }

    static CG_UUID_TABLE: std::sync::OnceLock<Option<CgUuidTable>> = std::sync::OnceLock::new();

    /// Public CoreGraphics framework only (plus the already-linked image as
    /// fallback). A missing symbol fails closed, never guessed.
    fn cg_uuid_table() -> Option<&'static CgUuidTable> {
        use std::ffi::CString;
        CG_UUID_TABLE
            .get_or_init(|| {
                // SAFETY: `dlsym` lookup null-checked before transmuting to
                // the documented public signature
                // (`CFUUIDRef CGDisplayCreateUUIDFromDisplayID(CGDirectDisplayID)`);
                // no call is made here.
                unsafe {
                    const CANDIDATE: &[u8] =
                        b"/System/Library/Frameworks/CoreGraphics.framework/CoreGraphics\0";
                    let cname = CString::new("CGDisplayCreateUUIDFromDisplayID").expect("static");
                    let probe = |handle: *mut std::ffi::c_void| {
                        if handle.is_null() {
                            return None;
                        }
                        let sym = libc::dlsym(handle, cname.as_ptr());
                        if sym.is_null() {
                            return None;
                        }
                        Some(CgUuidTable {
                            create: std::mem::transmute::<
                                *mut std::ffi::c_void,
                                unsafe extern "C" fn(u32) -> *mut std::ffi::c_void,
                            >(sym),
                        })
                    };
                    let handle = libc::dlopen(CANDIDATE.as_ptr().cast(), 0x1);
                    if let Some(table) = probe(handle) {
                        return Some(table);
                    }
                    let linked = libc::dlopen(std::ptr::null(), 0x1);
                    if let Some(table) = probe(linked) {
                        return Some(table);
                    }
                    None
                }
            })
            .as_ref()
    }

    /// One managed display/Space row keyed by its in-row
    /// `"Display Identifier"` (UUID match per yabai `display_space_list`:
    /// `CFEqual(uuid, identifier)` — exact, never positional). Unlike
    /// [`SlsDisplay`] (whose `uuid` pairs `SLSCopyManagedDisplays` order
    /// positionally), this row carries its own identifier, so multi-display
    /// homing is exact. A missing identifier leaves `current` unknown too
    /// (the current-Space query needs the UUID): `None`, never guessed.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct SlsDisplayRow {
        pub identifier: Option<String>,
        pub spaces: Vec<u64>,
        pub current: Option<u64>,
    }

    /// Read-only managed display/Space/current rows with in-row identifiers.
    /// Same bounds and container-kind verification as
    /// [`sls_display_spaces`]; IDs and counts only.
    pub fn sls_display_rows() -> Result<Vec<SlsDisplayRow>, String> {
        let table = sls_table().ok_or_else(|| "SLS symbols unavailable".to_owned())?;
        // SAFETY: resolved symbols; retained top-level result wrapped as
        // `CFType` and checked-downcast to `CFArray`; elements indexed
        // within `len().min(...)`; nested container kinds verified before
        // typed use; strings via `to_string`. Row identifiers come from
        // checked per-element downcasts of `"Display Identifier"`.
        unsafe {
            use objc2_core_foundation::CFDictionary as CFDictUntyped;
            let cid = (table.connection)();
            let spaces_raw = (table.copy_spaces)(cid);
            if spaces_raw.is_null() {
                return Err("SLSCopyManagedDisplaySpaces returned null".to_owned());
            }
            let spaces_top: CFRetained<CFType> =
                CFRetained::from_raw(NonNull::new(spaces_raw as *mut CFType).expect("non-null"));
            let spaces_untyped: CFRetained<CFArray> = spaces_top.downcast().map_err(|_| {
                "SLSCopyManagedDisplaySpaces returned a non-array top-level container".to_owned()
            })?;
            // SAFETY: top-level kind verified by the downcast above.
            let spaces_array: CFRetained<CFArray<CFType>> =
                CFRetained::cast_unchecked(spaces_untyped);
            let spaces_key = CFString::from_str("Spaces");
            let id_key = CFString::from_str("id64");
            let identifier_key = CFString::from_str("Display Identifier");
            let mut out = Vec::new();
            for index in 0..spaces_array.len().min(MAX_DISPLAYS) {
                let display_item = match spaces_array.get(index) {
                    Some(item) => item,
                    None => continue,
                };
                let mut identifier: Option<String> = None;
                let mut spaces: Vec<u64> = Vec::new();
                if display_item.downcast_ref::<CFDictUntyped>().is_some() {
                    // SAFETY: kind verified above; entries map `CFString`
                    // keys to `CFType` values.
                    let display_dict: CFRetained<CFDictionary<CFString, CFType>> =
                        CFRetained::cast_unchecked(display_item.clone());
                    identifier = display_dict
                        .get(&identifier_key)
                        .and_then(|v| v.downcast::<CFString>().ok())
                        .map(|s| s.to_string())
                        .filter(|s| !s.is_empty());
                    if let Some(spaces_val) = display_dict.get(&spaces_key)
                        && spaces_val.downcast_ref::<CFArray>().is_some()
                    {
                        // SAFETY: kind verified; space list holds dictionaries.
                        let spaces_list: CFRetained<CFArray<CFType>> =
                            CFRetained::cast_unchecked(spaces_val.clone());
                        for j in 0..spaces_list.len().min(MAX_SPACES_PER_DISPLAY) {
                            let space_item = match spaces_list.get(j) {
                                Some(item) => item,
                                None => continue,
                            };
                            if space_item.downcast_ref::<CFDictUntyped>().is_some() {
                                // SAFETY: kind verified; space entries map
                                // `CFString` keys to `CFType` values.
                                let space_dict: CFRetained<CFDictionary<CFString, CFType>> =
                                    CFRetained::cast_unchecked(space_item.clone());
                                if let Some(sid_val) = space_dict.get(&id_key)
                                    && let Ok(num) = sid_val.downcast::<CFNumber>()
                                    && let Some(sid) = num.as_i64()
                                    && sid >= 0
                                {
                                    spaces.push(sid as u64);
                                }
                            }
                        }
                    }
                }
                // The current-Space query needs the row's own identifier;
                // without one the current stays unknown (never guessed from
                // another row).
                let current = match identifier.clone() {
                    Some(uuid) => {
                        let uuid_cf = CFString::from_str(&uuid);
                        let uuid_ptr =
                            CFRetained::as_ptr(&uuid_cf).as_ptr() as *const std::ffi::c_void;
                        Some((table.current_space)(cid, uuid_ptr))
                    }
                    None => None,
                };
                out.push(SlsDisplayRow {
                    identifier,
                    spaces,
                    current,
                });
            }
            Ok(out)
        }
    }

    // -- Main-thread display/Space-change guard (read-only events) --
    //
    // Shape pinned against glide `src/actor/notification_center.rs`
    // (`NotificationCenterInner`: `NSApplicationDidChangeScreenParametersNotification`
    // on the default center, `NSWorkspaceActiveSpaceDidChangeNotification` on
    // the workspace center) at
    // https://github.com/tmandry/glide/blob/ef3b30f88445fe4b517eb4c60023011f6d3725dd/src/actor/notification_center.rs
    // and rift `src/actor/notification_center.rs` (same two names; rift
    // additionally registers with a nil object for screen parameters) at
    // https://github.com/acsandmann/rift/blob/8114ccc534b5c9a7e6a77ce27568d8739be9216f/src/actor/notification_center.rs
    // Differences (deliberate): the callbacks do NO snapshot/resnapshot work
    // and NO AX reads — they only bump generations and pulse waiters. The controller
    // polls [`DisplayChangeFlag::take_changed`] and re-snapshots on the main
    // thread itself. No AppKit object crosses threads: the guard
    // (`!Send + !Sync`, main-thread-owned) holds the observer; only the
    // `Send + Sync` flag (plain atomics) is shared.

    #[repr(C)]
    struct DisplayChangeIvars {
        flag: DisplayChangeFlag,
        main_wake: super::MainWakeSignal,
    }

    // SAFETY: opaque observer state passed through the `initWith:` shape
    // (rift/glide prior art above: `#[repr(C)]` struct, `Object` encoding,
    // carried to `set_ivars`); never dereferenced as an ObjC object.
    unsafe impl objc2::Encode for DisplayChangeIvars {
        const ENCODING: objc2::Encoding = objc2::Encoding::Object;
    }

    // Method receivers (`alloc`, `ivars`) resolve through these (rift/glide
    // `notification_center.rs` shape).
    use objc2::{AnyThread, DeclaredClass};

    objc2::define_class! {
        // SAFETY: `NSObject` imposes no subclassing requirements and this
        // class implements no `Drop`; callbacks bump one atomic only (no AX,
        // no layout, no logging, no panics).
        #[unsafe(super(objc2_foundation::NSObject))]
        #[ivars = Box<DisplayChangeIvars>]
        struct DisplayChangeObserver;

        // SAFETY: each signature matches its selector invocation below
        // (`name:` with one `NSNotification` argument).
        impl DisplayChangeObserver {
            #[unsafe(method(displayParametersDidChange:))]
            fn display_parameters_did_change(&self, _notif: &objc2_foundation::NSNotification) {
                // Keep screen bursts separate from active-Space changes:
                // the main loop debounces only the former.
                self.ivars().flag.screen_dirty.store(true, Ordering::SeqCst);
                self.ivars().main_wake.signal();
            }

            #[unsafe(method(activeSpaceDidChange:))]
            fn active_space_did_change(&self, _notif: &objc2_foundation::NSNotification) {
                // Minimal callback: bump dirty plus the select wake and the
                // host-wake poke (same truth/poke split as above). No
                // snapshot, no AX, no log.
                self.ivars().flag.mark_changed();
                self.ivars().flag.wake.notify();
                self.ivars().main_wake.signal();
            }
        }
    }

    /// Main-thread-owned observer guard. `!Send + !Sync` via
    /// `PhantomData<Rc>` (no `unsafe impl`): install, use, and drop on the
    /// main thread. `Drop` unregisters best-effort (`NSNotificationCenter`
    /// removal is thread-safe; explicit drop on the main thread is the
    /// honest path).
    pub struct DisplayChangeGuard {
        observer: objc2::rc::Retained<DisplayChangeObserver>,
        _not_send: std::marker::PhantomData<std::rc::Rc<()>>,
    }

    impl Drop for DisplayChangeGuard {
        fn drop(&mut self) {
            // SAFETY: live observer in maintained wrappers; removals are
            // teardown-only and thread-safe; statuses ignored (explicit
            // main-thread drop is the honest path).
            unsafe {
                use objc2_app_kit::NSWorkspace;
                use objc2_foundation::NSNotificationCenter;
                NSNotificationCenter::defaultCenter().removeObserver(&self.observer);
                NSWorkspace::sharedWorkspace()
                    .notificationCenter()
                    .removeObserver(&self.observer);
            }
        }
    }

    impl DisplayChangeGuard {
        /// Clone the shareable dirty flag for the controller thread.
        #[must_use]
        pub fn flag(&self) -> DisplayChangeFlag {
            self.observer.ivars().flag.clone()
        }

        /// Clone the shareable active-Space wake for off-main select
        /// owners (event-driven settlement waits on this generation).
        #[must_use]
        pub fn select_wake(&self) -> SpaceSelectWake {
            self.observer.ivars().flag.select_wake()
        }
    }

    /// Install the display/Space-change observer on the calling (main)
    /// thread. Registers `NSApplicationDidChangeScreenParametersNotification`
    /// (default center, nil object — rift shape) and
    /// `NSWorkspaceActiveSpaceDidChangeNotification` (workspace center,
    /// workspace object — glide/rift shape). Returns the main-thread guard
    /// plus the shareable flag. `main_wake` is poked by both callbacks so a
    /// parked main thread returns immediately (the sticky flag stays the
    /// truth). Any other thread fails closed before touching notification
    /// state.
    pub fn install_display_change_guard(
        main_wake: &super::MainWakeSignal,
    ) -> Result<(DisplayChangeGuard, DisplayChangeFlag), String> {
        use objc2::MainThreadMarker;
        use objc2_app_kit::NSWorkspace;
        use objc2_foundation::NSNotificationCenter;
        let Some(_mtm) = MainThreadMarker::new() else {
            return Err("display change guard requires the main thread".to_owned());
        };
        let flag = DisplayChangeFlag::new();
        // Bound before the macro: a struct literal inline would parse as a
        // block inside `msg_send!`.
        let ivars = DisplayChangeIvars {
            flag: flag.clone(),
            main_wake: main_wake.clone(),
        };
        // Ivars set directly, then the superclass `init` (the `define_class!`
        // doc shape): avoids an `initWith:` round-trip through `msg_send!`.
        let allocated: objc2::rc::Allocated<DisplayChangeObserver> = DisplayChangeObserver::alloc();
        let observer: objc2::rc::Retained<DisplayChangeObserver> =
            unsafe { objc2::msg_send![super(allocated.set_ivars(Box::new(ivars))), init] };
        // SAFETY: observer/centers/names live in maintained wrappers;
        // selectors match the `define_class!` methods above; the observer
        // is retained by the guard (centers hold weak references).
        unsafe {
            use objc2::sel;
            use objc2_app_kit::{
                NSApplicationDidChangeScreenParametersNotification,
                NSWorkspaceActiveSpaceDidChangeNotification,
            };
            NSNotificationCenter::defaultCenter().addObserver_selector_name_object(
                &observer,
                sel!(displayParametersDidChange:),
                Some(NSApplicationDidChangeScreenParametersNotification),
                None,
            );
            let workspace = NSWorkspace::sharedWorkspace();
            workspace
                .notificationCenter()
                .addObserver_selector_name_object(
                    &observer,
                    sel!(activeSpaceDidChange:),
                    Some(NSWorkspaceActiveSpaceDidChangeNotification),
                    Some(&workspace),
                );
        }
        Ok((
            DisplayChangeGuard {
                observer,
                _not_send: std::marker::PhantomData,
            },
            flag,
        ))
    }

    // -- Main-thread controller-notification guard (read-only events) --
    //
    // Same minimal shape as the display guard above: callbacks only mark
    // the sticky [`crate::controller_notifications::ControllerNotificationState`] (hint, pending
    // bits, generation, wake poke — no snapshot, no AX, no log, no
    // payload read). Registration subscribes BEFORE the consumer's first
    // session read, so a lock landing between subscribe and read is
    // retained in the hint and fails admission closed even while the
    // session dictionary still lags (see [`crate::controller_notifications::session_admission`]).
    // Screen-lock kinds ride the distributed center with
    // deliver-immediately suspension so a lock is never held behind a
    // suspended center; all other kinds ride the workspace center with a
    // nil object (any app / any poster).

    #[repr(C)]
    struct ControllerNotificationIvars {
        state: crate::controller_notifications::ControllerNotificationState,
    }

    // SAFETY: opaque observer state passed through the `init` shape (same
    // pattern as `DisplayChangeIvars`); never dereferenced as an ObjC
    // object.
    unsafe impl objc2::Encode for ControllerNotificationIvars {
        const ENCODING: objc2::Encoding = objc2::Encoding::Object;
    }

    objc2::define_class! {
        // SAFETY: `NSObject` imposes no subclassing requirements and this
        // class implements no `Drop`; callbacks mark atomics only (no AX,
        // no snapshot, no log, no panics).
        #[unsafe(super(objc2_foundation::NSObject))]
        #[ivars = Box<ControllerNotificationIvars>]
        struct ControllerNotificationObserver;

        // SAFETY: each signature matches its selector invocation below
        // (`name:` with one `NSNotification` argument).
        impl ControllerNotificationObserver {
            #[unsafe(method(sessionDidBecomeActive:))]
            fn session_did_become_active(&self, _notif: &objc2_foundation::NSNotification) {
                self.ivars()
                    .state
                    .mark(crate::controller_notifications::ControllerNotificationKind::SessionBecameActive);
            }

            #[unsafe(method(sessionDidResignActive:))]
            fn session_did_resign_active(&self, _notif: &objc2_foundation::NSNotification) {
                self.ivars()
                    .state
                    .mark(crate::controller_notifications::ControllerNotificationKind::SessionResignedActive);
            }

            #[unsafe(method(screenDidLock:))]
            fn screen_did_lock(&self, _notif: &objc2_foundation::NSNotification) {
                self.ivars()
                    .state
                    .mark(crate::controller_notifications::ControllerNotificationKind::ScreenLocked);
            }

            #[unsafe(method(screenDidUnlock:))]
            fn screen_did_unlock(&self, _notif: &objc2_foundation::NSNotification) {
                self.ivars()
                    .state
                    .mark(crate::controller_notifications::ControllerNotificationKind::ScreenUnlocked);
            }

            #[unsafe(method(workspaceWillSleep:))]
            fn workspace_will_sleep(&self, _notif: &objc2_foundation::NSNotification) {
                self.ivars()
                    .state
                    .mark(crate::controller_notifications::ControllerNotificationKind::WillSleep);
            }

            #[unsafe(method(workspaceDidWake:))]
            fn workspace_did_wake(&self, _notif: &objc2_foundation::NSNotification) {
                self.ivars()
                    .state
                    .mark(crate::controller_notifications::ControllerNotificationKind::DidWake);
            }

            #[unsafe(method(applicationDidActivate:))]
            fn application_did_activate(&self, _notif: &objc2_foundation::NSNotification) {
                self.ivars()
                    .state
                    .mark(crate::controller_notifications::ControllerNotificationKind::ForegroundActivated);
            }

            #[unsafe(method(applicationDidLaunch:))]
            fn application_did_launch(&self, _notif: &objc2_foundation::NSNotification) {
                self.ivars()
                    .state
                    .mark(crate::controller_notifications::ControllerNotificationKind::AppLaunched);
            }

            #[unsafe(method(applicationDidTerminate:))]
            fn application_did_terminate(&self, _notif: &objc2_foundation::NSNotification) {
                self.ivars()
                    .state
                    .mark(crate::controller_notifications::ControllerNotificationKind::AppTerminated);
            }
        }
    }

    /// Main-thread-owned controller-notification observer guard.
    /// `!Send + !Sync` via `PhantomData<Rc<()>` (no `unsafe impl`):
    /// install, use, and drop on the main thread. `Drop` unregisters from
    /// both centers best-effort (removal is thread-safe; explicit
    /// main-thread drop is the honest path). The shareable sticky state
    /// outlives the guard by clone (late marks after removal simply
    /// never occur).
    pub(crate) struct ControllerNotificationGuard {
        observer: objc2::rc::Retained<ControllerNotificationObserver>,
        _not_send: std::marker::PhantomData<std::rc::Rc<()>>,
    }

    impl Drop for ControllerNotificationGuard {
        fn drop(&mut self) {
            // SAFETY: live observer in maintained wrappers; removals are
            // teardown-only and thread-safe; statuses ignored (explicit
            // main-thread drop is the honest path).
            unsafe {
                use objc2_app_kit::NSWorkspace;
                use objc2_foundation::NSDistributedNotificationCenter;
                NSWorkspace::sharedWorkspace()
                    .notificationCenter()
                    .removeObserver(&self.observer);
                NSDistributedNotificationCenter::defaultCenter().removeObserver(&self.observer);
            }
        }
    }

    fn install_controller_notifications(
        main_wake: &super::MainWakeSignal,
    ) -> Result<
        (
            ControllerNotificationGuard,
            crate::controller_notifications::ControllerNotificationState,
        ),
        String,
    > {
        use objc2_app_kit::NSWorkspace;
        use objc2_foundation::NSString;
        let state = crate::controller_notifications::ControllerNotificationState::with_wake(
            main_wake.clone(),
        );
        let ivars = ControllerNotificationIvars {
            state: state.clone(),
        };
        let allocated: objc2::rc::Allocated<ControllerNotificationObserver> =
            ControllerNotificationObserver::alloc();
        let observer: objc2::rc::Retained<ControllerNotificationObserver> =
            unsafe { objc2::msg_send![super(allocated.set_ivars(Box::new(ivars))), init] };
        // SAFETY: observer/centers/names live in maintained wrappers;
        // selectors match the `define_class!` methods above; the observer
        // is retained by the guard (centers hold weak references). The
        // distributed registrations deliver immediately so a screen lock
        // is never coalesced behind suspension.
        unsafe {
            use objc2::sel;
            use objc2_app_kit::{
                NSWorkspaceDidActivateApplicationNotification,
                NSWorkspaceDidLaunchApplicationNotification,
                NSWorkspaceDidTerminateApplicationNotification, NSWorkspaceDidWakeNotification,
                NSWorkspaceSessionDidBecomeActiveNotification,
                NSWorkspaceSessionDidResignActiveNotification, NSWorkspaceWillSleepNotification,
            };
            let workspace = NSWorkspace::sharedWorkspace();
            let center = workspace.notificationCenter();
            center.addObserver_selector_name_object(
                &observer,
                sel!(sessionDidBecomeActive:),
                Some(NSWorkspaceSessionDidBecomeActiveNotification),
                None,
            );
            center.addObserver_selector_name_object(
                &observer,
                sel!(sessionDidResignActive:),
                Some(NSWorkspaceSessionDidResignActiveNotification),
                None,
            );
            center.addObserver_selector_name_object(
                &observer,
                sel!(workspaceWillSleep:),
                Some(NSWorkspaceWillSleepNotification),
                None,
            );
            center.addObserver_selector_name_object(
                &observer,
                sel!(workspaceDidWake:),
                Some(NSWorkspaceDidWakeNotification),
                None,
            );
            center.addObserver_selector_name_object(
                &observer,
                sel!(applicationDidActivate:),
                Some(NSWorkspaceDidActivateApplicationNotification),
                None,
            );
            center.addObserver_selector_name_object(
                &observer,
                sel!(applicationDidLaunch:),
                Some(NSWorkspaceDidLaunchApplicationNotification),
                None,
            );
            center.addObserver_selector_name_object(
                &observer,
                sel!(applicationDidTerminate:),
                Some(NSWorkspaceDidTerminateApplicationNotification),
                None,
            );
            let distributed = objc2_foundation::NSDistributedNotificationCenter::defaultCenter();
            let locked =
                NSString::from_str(crate::controller_notifications::SCREEN_LOCKED_NOTIFICATION);
            let unlocked =
                NSString::from_str(crate::controller_notifications::SCREEN_UNLOCKED_NOTIFICATION);
            distributed.addObserver_selector_name_object_suspensionBehavior(
                &observer,
                sel!(screenDidLock:),
                Some(&locked),
                None,
                objc2_foundation::NSNotificationSuspensionBehavior::DeliverImmediately,
            );
            distributed.addObserver_selector_name_object_suspensionBehavior(
                &observer,
                sel!(screenDidUnlock:),
                Some(&unlocked),
                None,
                objc2_foundation::NSNotificationSuspensionBehavior::DeliverImmediately,
            );
        }
        Ok((
            ControllerNotificationGuard {
                observer,
                _not_send: std::marker::PhantomData,
            },
            state,
        ))
    }

    /// Install the controller-notification observer on the calling (main)
    /// thread: workspace session active/resign, system will-sleep/
    /// did-wake, foreground activation, and app launch/terminate on the
    /// workspace center, plus distributed screen lock/unlock. Returns
    /// the main-thread guard plus the
    /// shareable sticky state whose marks poke `main_wake`. Any other
    /// thread fails closed before touching notification state (callers
    /// subscribe before their first session read).
    pub(crate) fn install_controller_notification_guard(
        main_wake: &super::MainWakeSignal,
    ) -> Result<
        (
            ControllerNotificationGuard,
            crate::controller_notifications::ControllerNotificationState,
        ),
        String,
    > {
        if objc2::MainThreadMarker::new().is_none() {
            return Err("controller notification guard requires the main thread".to_owned());
        }
        install_controller_notifications(main_wake)
    }

    /// Test-only install on the calling thread (any thread's notification
    /// centers — registration and removal are thread-safe, and the
    /// callbacks touch atomics only — so headless test threads can prove
    /// registration and local delivery without a main thread or a real
    /// lock; tests must never post the distributed screen-lock names,
    /// which broadcast system-wide).
    #[cfg(test)]
    pub(crate) fn install_controller_notification_guard_for_test(
        main_wake: &super::MainWakeSignal,
    ) -> Result<
        (
            ControllerNotificationGuard,
            crate::controller_notifications::ControllerNotificationState,
        ),
        String,
    > {
        install_controller_notifications(main_wake)
    }

    // -- Keyboard-layout translation (dynamic Carbon TIS/UCKeyTranslate) --
    //
    // No maintained binding names this surface, so the entry points
    // resolve from the Carbon umbrella image exactly like
    // `CopySymbolicHotKeys` above: all-or-nothing at first use, a
    // missing symbol fails the whole getter closed.

    type TisCopyCurrentFn = unsafe extern "C" fn() -> RawRef;
    type TisGetPropertyFn = unsafe extern "C" fn(RawRef, RawConstRef) -> RawConstRef;
    // SDK `UnicodeUtilities.h`: `OSStatus UCKeyTranslate(const
    // UCKeyboardLayout *, UInt16, UInt16, UInt32, UInt32, OptionBits,
    // UInt32 *, UniCharCount, UniCharCount *, UniChar [])` with
    // `UniCharCount` = `unsigned long` (`MacTypes.h`), i.e. `usize` on
    // 64-bit macOS — params 8/9 below are pointer-width, not `u32`.
    type UcKeyTranslateFn = unsafe extern "C" fn(
        *const u8,
        u16,
        u16,
        u32,
        u32,
        u32,
        *mut u32,
        usize,
        *mut usize,
        *mut u16,
    ) -> i32;
    type LmGetKbdTypeFn = unsafe extern "C" fn() -> u8;

    struct KeyboardLayoutTableFns {
        current: TisCopyCurrentFn,
        ascii_capable: TisCopyCurrentFn,
        get_property: TisGetPropertyFn,
        translate: UcKeyTranslateFn,
        keyboard_type: Option<LmGetKbdTypeFn>,
    }

    static KEYBOARD_LAYOUT_FNS: OnceLock<Option<KeyboardLayoutTableFns>> = OnceLock::new();

    fn tis_carbon_symbol(
        handle: *mut std::ffi::c_void,
        name: &'static str,
    ) -> *mut std::ffi::c_void {
        let cname = CString::new(name).expect("static symbol name");
        // SAFETY: `handle` is a live dlopen handle; `cname` is a live
        // NUL-terminated name for the call. Null means missing (caller
        // fails closed).
        unsafe { libc::dlsym(handle, cname.as_ptr()) }
    }

    fn keyboard_layout_fns() -> Option<&'static KeyboardLayoutTableFns> {
        KEYBOARD_LAYOUT_FNS
            .get_or_init(|| {
                // SAFETY: same Carbon umbrella resolution as the
                // symbolic-hotkey table; null handle fails closed.
                unsafe {
                    let handle = libc::dlopen(CARBON_PATH.as_ptr().cast(), 0x1);
                    if handle.is_null() {
                        return None;
                    }
                    let current =
                        tis_carbon_symbol(handle, "TISCopyCurrentKeyboardLayoutInputSource");
                    let ascii_capable = tis_carbon_symbol(
                        handle,
                        "TISCopyCurrentASCIICapableKeyboardLayoutInputSource",
                    );
                    let get_property = tis_carbon_symbol(handle, "TISGetInputSourceProperty");
                    let translate = tis_carbon_symbol(handle, "UCKeyTranslate");
                    if current.is_null()
                        || ascii_capable.is_null()
                        || get_property.is_null()
                        || translate.is_null()
                    {
                        return None;
                    }
                    let keyboard_type = tis_carbon_symbol(handle, "LMGetKbdType");
                    Some(KeyboardLayoutTableFns {
                        // SAFETY: each symbol null-checked above and
                        // transmuted to its exact SDK signature.
                        current: std::mem::transmute::<*mut libc::c_void, TisCopyCurrentFn>(
                            current,
                        ),
                        ascii_capable: std::mem::transmute::<*mut libc::c_void, TisCopyCurrentFn>(
                            ascii_capable,
                        ),
                        get_property: std::mem::transmute::<*mut libc::c_void, TisGetPropertyFn>(
                            get_property,
                        ),
                        translate: std::mem::transmute::<*mut libc::c_void, UcKeyTranslateFn>(
                            translate,
                        ),
                        keyboard_type: if keyboard_type.is_null() {
                            None
                        } else {
                            Some(std::mem::transmute::<*mut libc::c_void, LmGetKbdTypeFn>(
                                keyboard_type,
                            ))
                        },
                    })
                }
            })
            .as_ref()
    }

    /// Current keyboard-layout mnemonic table for virtual keycodes
    /// 0..=127 (base plane only), via
    /// `TISCopyCurrentKeyboardLayoutInputSource` with fallback to
    /// `TISCopyCurrentASCIICapableKeyboardLayoutInputSource` when the
    /// current source offers no 'uchr' data or its table carries no
    /// ASCII letter (a non-Latin layout). Each keycode translates
    /// with `UCKeyTranslate` at modifier state 0 (Display action, no
    /// dead keys, a fresh zero dead-key state per call) and keeps
    /// only a single ASCII letter/digit glyph. Main thread only
    /// (unforgeable marker; the SDK requires TextInputSources calls
    /// there). `None` when the Carbon table is missing or neither
    /// source yields an 'uchr' table carrying an ASCII letter.
    pub(crate) fn current_keyboard_layout_snapshot(
        _mtm: objc2::MainThreadMarker,
    ) -> Option<super::KeyboardLayoutSnapshot> {
        use objc2_core_foundation::CFData;
        let fns = keyboard_layout_fns()?;
        let key = CFString::from_str(super::KEYBOARD_LAYOUT_PROPERTY_KEY);
        let key_ptr = CFRetained::as_ptr(&key).as_ptr().cast::<std::ffi::c_void>();
        for (source_kind, copy) in [
            (super::KeyboardLayoutSourceKind::CurrentLayout, fns.current),
            (
                super::KeyboardLayoutSourceKind::AsciiCapableFallback,
                fns.ascii_capable,
            ),
        ] {
            // SAFETY: resolved non-null symbol with the exact SDK
            // signature, no arguments. Copy rule: a non-null result is
            // +1 and is owned by the wrapper below.
            let raw = unsafe { copy() };
            let Some(raw_nn) = NonNull::new(raw) else {
                continue;
            };
            // SAFETY: +1 retained source from the copy function above.
            let source: CFRetained<CFType> =
                unsafe { CFRetained::from_raw(raw_nn.cast::<CFType>()) };
            let source_ptr = CFRetained::as_ptr(&source)
                .as_ptr()
                .cast::<std::ffi::c_void>();
            // SAFETY: live source and key for the call. Get rule: the
            // result is borrowed (+0); it is retained into a typed
            // wrapper below before any use and never released through
            // this raw pointer.
            let value_raw = unsafe { (fns.get_property)(source_ptr.cast(), key_ptr.cast()) };
            let Some(value_nn) = NonNull::new(value_raw.cast_mut()) else {
                continue;
            };
            // SAFETY: live borrowed object kept alive by `source`;
            // retain takes our own +1 so the wrapper drops safely.
            let value: CFRetained<CFType> =
                unsafe { CFRetained::retain(value_nn.cast::<CFType>()) };
            let Ok(data) = value.downcast::<CFData>() else {
                continue;
            };
            if data.length() <= 0 {
                continue;
            }
            let uchr = data.byte_ptr();
            if uchr.is_null() {
                continue;
            }
            let keyboard_type = match fns.keyboard_type {
                // SAFETY: resolved non-null symbol, no arguments; the
                // u8 return widens losslessly (40 ANSI fallback when
                // the symbol is absent).
                Some(get_type) => u32::from(unsafe { get_type() }),
                None => 40,
            };
            let translate_base = |code: u16| -> Option<u8> {
                let mut dead_keys: u32 = 0;
                let mut buf = [0u16; 4];
                let mut len: usize = 0;
                // SAFETY: `uchr` points into the retained `data` bytes
                // above; code < 128; dead/len/buf are live stack
                // locals; max length matches the buffer; action 3 is
                // kUCKeyActionDisplay and option 1 is
                // kUCKeyTranslateNoDeadKeysMask (SDK constants).
                let status = unsafe {
                    (fns.translate)(
                        uchr,
                        code,
                        3,
                        0,
                        keyboard_type,
                        1,
                        std::ptr::addr_of_mut!(dead_keys),
                        4,
                        std::ptr::addr_of_mut!(len),
                        buf.as_mut_ptr(),
                    )
                };
                if status != 0 {
                    return None;
                }
                super::keyboard_layout_glyph(&buf[..len.min(buf.len())])
            };
            let mut table: super::KeyboardLayoutTable = [None; 128];
            for code in 0..128u16 {
                table[code as usize] = translate_base(code);
            }
            // Non-Latin routes (zero ASCII letters) fall through to
            // the ASCII-capable route instead of returning here.
            if !super::keyboard_layout_table_has_ascii_letter(&table) {
                continue;
            }
            return Some(super::KeyboardLayoutSnapshot {
                source: source_kind,
                table,
            });
        }
        None
    }

    /// Test-support bridge for the `harness=false` keyboard-layout
    /// main-thread test (`tests/keyboard_layout_main.rs`): builds the
    /// unforgeable marker internally (fails closed off the main thread)
    /// and returns the count of ASCII-alphabetic glyphs in the
    /// native snapshot, so the external test binary needs no
    /// `objc2` dependency and no crate-private types.
    #[cfg(feature = "test-support")]
    pub fn keyboard_layout_letter_count_for_test() -> Option<usize> {
        let mtm = objc2::MainThreadMarker::new()?;
        let snapshot = current_keyboard_layout_snapshot(mtm)?;
        Some(
            snapshot
                .table
                .iter()
                .filter(|glyph| matches!(glyph, Some(c) if c.is_ascii_alphabetic()))
                .count(),
        )
    }

    // -- Keyboard-layout-change distributed observer (main thread) --
    //
    // Same minimal shape as the controller guard above: the callback
    // only marks the sticky [`super::KeyboardLayoutChangeState`]. The
    // consumer re-reads the layout at take time on the main thread.

    #[repr(C)]
    struct KeyboardLayoutChangeIvars {
        state: super::KeyboardLayoutChangeState,
    }

    // SAFETY: opaque observer state passed through the `init` shape
    // (same pattern as `ControllerNotificationIvars`); never
    // dereferenced as an ObjC object.
    unsafe impl objc2::Encode for KeyboardLayoutChangeIvars {
        const ENCODING: objc2::Encoding = objc2::Encoding::Object;
    }

    objc2::define_class! {
        // SAFETY: `NSObject` imposes no subclassing requirements and
        // this class implements no `Drop`; the callback marks atomics
        // only (no TIS, no log, no panics).
        #[unsafe(super(objc2_foundation::NSObject))]
        #[ivars = Box<KeyboardLayoutChangeIvars>]
        struct KeyboardLayoutChangeObserver;

        // SAFETY: the signature matches its selector invocation below
        // (`name:` with one `NSNotification` argument).
        impl KeyboardLayoutChangeObserver {
            #[unsafe(method(keyboardInputSourceDidChange:))]
            fn keyboard_input_source_did_change(&self, _notif: &objc2_foundation::NSNotification) {
                self.ivars().state.mark_changed();
            }
        }
    }

    /// Main-thread-owned keyboard-layout-change observer guard.
    /// `!Send + !Sync` via `PhantomData<Rc<()>` (no `unsafe impl`):
    /// install, keep, and drop on the main thread. `Drop` unregisters
    /// from the distributed center best-effort (removal is
    /// thread-safe; explicit main-thread drop is the honest path, and
    /// delivery is main-thread so no callback can race it). The
    /// shareable sticky state outlives the guard by clone.
    pub(crate) struct KeyboardLayoutChangeGuard {
        observer: objc2::rc::Retained<KeyboardLayoutChangeObserver>,
        _not_send: std::marker::PhantomData<std::rc::Rc<()>>,
    }

    impl Drop for KeyboardLayoutChangeGuard {
        fn drop(&mut self) {
            // SAFETY: live observer in maintained wrappers; removal is
            // teardown-only and thread-safe; status ignored.
            unsafe {
                use objc2_foundation::NSDistributedNotificationCenter;
                NSDistributedNotificationCenter::defaultCenter().removeObserver(&self.observer);
            }
        }
    }

    /// Install the layout-change observer on the calling (main)
    /// thread under the pinned distributed name. Keep the guard on
    /// the main thread for the process lifetime; dropping it
    /// unregisters. Any other thread fails closed.
    pub(crate) fn install_keyboard_layout_change_guard(
        state: &super::KeyboardLayoutChangeState,
    ) -> Result<KeyboardLayoutChangeGuard, String> {
        if objc2::MainThreadMarker::new().is_none() {
            return Err("keyboard layout change guard requires the main thread".to_owned());
        }
        use objc2_foundation::NSString;
        let ivars = KeyboardLayoutChangeIvars {
            state: state.clone(),
        };
        let allocated: objc2::rc::Allocated<KeyboardLayoutChangeObserver> =
            KeyboardLayoutChangeObserver::alloc();
        let observer: objc2::rc::Retained<KeyboardLayoutChangeObserver> =
            unsafe { objc2::msg_send![super(allocated.set_ivars(Box::new(ivars))), init] };
        let name = NSString::from_str(super::KEYBOARD_LAYOUT_NOTIFY_NAME);
        // SAFETY: observer/center/name live in maintained wrappers;
        // the selector matches the `define_class!` method above; the
        // observer is retained by the guard (the center holds a weak
        // reference).
        unsafe {
            use objc2::sel;
            objc2_foundation::NSDistributedNotificationCenter::defaultCenter()
                .addObserver_selector_name_object_suspensionBehavior(
                    &observer,
                    sel!(keyboardInputSourceDidChange:),
                    Some(&name),
                    None,
                    objc2_foundation::NSNotificationSuspensionBehavior::DeliverImmediately,
                );
        }
        Ok(KeyboardLayoutChangeGuard {
            observer,
            _not_send: std::marker::PhantomData,
        })
    }
}

#[cfg(all(target_os = "macos", test))]
pub(crate) use macos::TapChordTable;

#[cfg(target_os = "macos")]
pub(crate) use macos::install_controller_notification_guard;
#[cfg(all(target_os = "macos", feature = "test-support"))]
pub use macos::keyboard_layout_letter_count_for_test;
#[cfg(target_os = "macos")]
pub(crate) use macos::{
    KeyboardLayoutChangeGuard, current_keyboard_layout_snapshot,
    install_keyboard_layout_change_guard,
};

#[cfg(target_os = "macos")]
pub(crate) use macos::{ax_exact_focused_window_title, ax_selected_focus_evidence_with};

#[cfg(target_os = "macos")]
pub use macos::{
    AX_ATTRIBUTE_UNSUPPORTED, AX_FAILURE, AX_ILLEGAL_ARGUMENT, AX_NO_VALUE, AxElement, AxFrame,
    AxHitDetail, BorderCarrier, BorderCarrierFlags, CgBounds, CgWindow, CgWindowBasic,
    CgWindowListComplete, DisplayChangeGuard, DisplayRect, DockExitWatch, DragMouseHit,
    DragMouseKind, DragTapSource, GroupUnderlayCarrier, HotkeySpi, KeyCounts, MainRunloopWake,
    MouseCounts, NsAppIdentity, NsDisplay, Phase1Observer, RunloopWake, SLPS_CPS_USER_GENERATED,
    SLPS_EVENT_LEN, SegmentReadback, SegmentRow, SlpsPsn, SlsBridgedAvailability, SlsDisplayRow,
    SlsMoveSymbols, TapChordSpec, TapHit, TapPump, TapSource, TapSourceReport, WorkspaceIndicator,
    activate_app, activation_policy_raw_for_pid, app_hidden_for_pid, audit_self, ax_action_names,
    ax_app_focus_leg, ax_attribute_names, ax_attribute_presence, ax_bool_attribute, ax_children,
    ax_direct_focused_read, ax_display_id, ax_element_at_position, ax_element_attribute,
    ax_elements_equal, ax_focused_preimage, ax_focused_preimage_detailed,
    ax_focused_preimage_evidence, ax_focused_window_state, ax_fullscreen_state, ax_get_frame,
    ax_hit_test_detail, ax_hit_test_owner, ax_identifier, ax_is_process_trusted,
    ax_is_size_settable, ax_min_size, ax_observe_bounded, ax_observe_session, ax_perform_action,
    ax_raise, ax_selected_focus_evidence, ax_set_bool_attribute, ax_set_focused_window,
    ax_set_frame, ax_set_messaging_timeout, ax_set_position, ax_set_size, ax_string_attribute,
    ax_system_focus_leg, ax_window_id, ax_window_id_detailed, ax_window_title,
    border_system_accent, bundle_id_for_pid, cg_carrier_above_target, cg_carrier_below_targets,
    cg_display_uuid, cg_post_event_access_known, cg_window_list_all, cg_window_list_basic,
    cg_window_list_complete, copy_symbolic_hotkeys, drain_app_events, drain_app_events_counted,
    frontmost_app, host_now_ns, host_timebase, hotkey_read, hotkey_set_enabled,
    hotkey_spi_available, install_display_change_guard, key_counts_snapshot, launch_date_for_pid,
    mach_absolute_time_ticks, macos_major, mc_launch_toggle, mouse_buttons_pressed,
    mouse_counts_snapshot, natural_scrolling_preference, ns_app_identity_for_pid,
    ns_display_snapshot, ns_image_for_bundle, ns_separate_spaces, own_bundle_id,
    process_executable_path, process_executables, process_exists, process_start_time,
    pump_runloop_once, resolve_hotkey_spi, run_event_tap_bounded, run_owned_probe_window,
    runloop_present, running_apps, secure_input_known, session_state, slps_available,
    slps_front_available, slps_front_pid, slps_post_event, slps_psn_for_pid, slps_set_front,
    sls_bridged_availability, sls_connection_available, sls_display_rows, sls_display_spaces,
    sls_main_connection_id, sls_move_symbols, sls_move_windows_bridged, sls_move_windows_direct,
    sls_order_available, sls_order_below, sls_order_below_txn, sls_order_txn_available,
    sls_space_front_available, sls_space_set_front_psn, sls_space_type, sls_spaces_for_window,
    sls_spaces_for_windows, sls_window_at_point, space_swipe_gesture_preferences,
    terminate_process, warp_cursor_position,
};

// One-handle model facts are crate-private (sole consumer:
// `crate::native_facts::read_app_facts`); the getter is re-exported
// conditionally, the shared `NsAppModelFacts` type lives at this root.
#[cfg(target_os = "macos")]
pub(crate) use macos::app_model_facts_for_pid;
#[cfg(not(target_os = "macos"))]
pub(crate) use stub::app_model_facts_for_pid;

#[cfg(not(target_os = "macos"))]
mod stub {
    use super::*;
    use std::time::Duration;

    /// Portable `kAXErrorAttributeUnsupported` (`AXError.h`, pinned by
    /// `tests::ax_error_codes_bind_sdk_constants` against the maintained
    /// macOS binding): match sites comparing AX result codes compile on
    /// every target. The stub backend never produces it (all reads fail
    /// closed with [`AX_NOT_IMPLEMENTED`](super::AX_NOT_IMPLEMENTED)).
    pub const AX_ATTRIBUTE_UNSUPPORTED: i32 = -25205;

    pub struct AxElement {
        _priv: (),
        _not_send: std::marker::PhantomData<std::rc::Rc<()>>,
    }

    impl AxElement {
        pub fn application(_pid: i32) -> Option<Self> {
            None
        }

        pub fn system_wide() -> Option<Self> {
            None
        }

        pub fn windows(&self) -> Result<Vec<AxElement>, i32> {
            Err(AX_NOT_IMPLEMENTED)
        }
    }

    #[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
    pub struct AxFrame {
        pub x: f64,
        pub y: f64,
        pub w: f64,
        pub h: f64,
    }

    impl AxFrame {
        pub fn valid_for_set(&self) -> bool {
            self.x.is_finite()
                && self.y.is_finite()
                && self.w.is_finite()
                && self.h.is_finite()
                && self.w > 0.0
                && self.h > 0.0
        }
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct AxHitDetail {
        pub owner: (u32, u32),
        pub role: Option<String>,
        pub subrole: Option<String>,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct TapChordSpec {
        pub want_flags: u64,
        pub flags_mask: u64,
        pub want_code: i64,
        pub key_code: u32,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct TapHit {
        pub key_code: u32,
        pub down: bool,
        pub flags: u64,
        /// Stage-timing receipt stamp (see the live struct): 0 on this
        /// fallback (no tap callback stamps here).
        pub tap_us: u64,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum TapPump {
        Held,
        TimeoutRecovered,
        NeedsRecreate,
        UserDisabled,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
    pub struct TapSourceReport {
        pub matched: u32,
        pub suppressed: u32,
        pub deliveries: u32,
        /// Exact-chord hits lost before owner-side triage (full or closed
        /// bounded owner channel). Zero off-macOS (no live tap exists).
        pub dropped: u32,
        pub reenables_after_timeout: u32,
        pub user_disables: u32,
        pub unnotified_disables: u32,
    }

    pub struct TapSource {
        _priv: (),
        _not_send: std::marker::PhantomData<std::rc::Rc<()>>,
    }

    // Preserve the native RAII guard's teardown boundary. Stub creation
    // always refuses, so there is no native resource to release here.
    impl Drop for TapSource {
        fn drop(&mut self) {}
    }

    impl TapSource {
        pub fn create(
            _chords: &[TapChordSpec],
            _suppress_armed: bool,
            _tx: &SyncSender<TapHit>,
        ) -> Result<Self, TapSetupError> {
            Err(TapSetupError::Denied("event tap is macOS-only".to_owned()))
        }

        pub fn create_scoped(
            _chords: &[TapChordSpec],
            _suppress_armed: bool,
            _tx: &SyncSender<TapHit>,
        ) -> Result<Self, TapSetupError> {
            Err(TapSetupError::Denied("event tap is macOS-only".to_owned()))
        }

        pub fn create_stall_once(
            _chords: &[TapChordSpec],
            _suppress_armed: bool,
            _tx: &SyncSender<TapHit>,
            _stall_ms: u64,
        ) -> Result<Self, TapSetupError> {
            Err(TapSetupError::Denied("event tap is macOS-only".to_owned()))
        }

        pub(crate) fn take_disable(&mut self) -> TapPump {
            TapPump::Held
        }

        pub fn set_enabled(&self, _enabled: bool) {}

        pub fn set_tap_direct_enabled(&self, _enabled: bool) {}

        #[must_use]
        pub fn is_tap_direct_enabled(&self) -> bool {
            false
        }

        /// Fail-closed stub: no live tap exists off-macOS, so a same-tap
        /// re-enable can never verify here.
        pub fn reenable_same_tap_verified(&self) -> bool {
            false
        }

        /// Fail-closed stub: no live tap exists off-macOS; the count has
        /// nowhere to land.
        pub fn note_unnotified_disabled(&self) {}

        #[must_use]
        pub fn report(&self) -> TapSourceReport {
            TapSourceReport {
                matched: 0,
                suppressed: 0,
                deliveries: 0,
                dropped: 0,
                reenables_after_timeout: 0,
                user_disables: 0,
                unnotified_disables: 0,
            }
        }

        pub fn set_drag_escape_watch(
            &self,
            _active: Arc<AtomicBool>,
            _escape_pending: Arc<AtomicBool>,
            _escape_tx: SyncSender<TapHit>,
            _escape_dropped: Arc<AtomicU32>,
        ) {
        }
    }

    /// Off-platform runloop wake: no host runloop exists, so the portable
    /// [`super::MainWakeSignal`] wait stands in for the self-pipe park (same
    /// generation/signal protocol, no foreign objects). Product tap
    /// creation fails closed before a wake installs here.
    pub struct RunloopWake {
        signal: super::MainWakeSignal,
        _not_send: std::marker::PhantomData<std::rc::Rc<()>>,
    }

    impl RunloopWake {
        pub fn install() -> Result<Self, String> {
            Self::install_with_signal(super::MainWakeSignal::detached())
        }

        pub(crate) fn install_with_signal(signal: super::MainWakeSignal) -> Result<Self, String> {
            Ok(Self {
                signal,
                _not_send: std::marker::PhantomData,
            })
        }

        #[must_use]
        pub fn signal_handle(&self) -> super::MainWakeSignal {
            self.signal.clone()
        }

        #[must_use]
        pub fn generation(&self) -> u64 {
            self.signal.generation()
        }

        pub(crate) fn park(
            &self,
            seen: u64,
            deadline: Option<std::time::Instant>,
        ) -> super::RunloopPark {
            if self.signal.generation() != seen {
                return super::RunloopPark::Signaled;
            }
            let now = std::time::Instant::now();
            let timeout = match deadline {
                Some(deadline) if now >= deadline => return super::RunloopPark::TimedOut,
                Some(deadline) => deadline - now,
                // Stand-in for the native no-timer park; a stop signal still
                // returns through the portable wait.
                None => std::time::Duration::from_secs(3600),
            };
            if self.signal.wait_for_advance(seen, timeout) {
                return super::RunloopPark::Signaled;
            }
            if deadline.is_some_and(|deadline| std::time::Instant::now() >= deadline) {
                super::RunloopPark::TimedOut
            } else {
                super::RunloopPark::SourceHandled
            }
        }
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum DragMouseKind {
        Down,
        Drag,
        Up,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct DragMouseHit {
        pub kind: DragMouseKind,
        pub x: i32,
        pub y: i32,
        pub flags: u64,
    }

    pub struct DragTapSource {
        _priv: (),
        _not_send: std::marker::PhantomData<std::rc::Rc<()>>,
    }

    impl Drop for DragTapSource {
        fn drop(&mut self) {}
    }

    impl DragTapSource {
        pub fn create(
            _gate: &Arc<crate::drag_drop::DragTapGate>,
            _meta_want: u64,
            _meta_mask: u64,
            _tx: &std::sync::mpsc::Sender<DragMouseHit>,
        ) -> Result<Self, TapSetupError> {
            Err(TapSetupError::Denied("event tap is macOS-only".to_owned()))
        }

        pub fn set_enabled(&self, _enabled: bool) {}

        #[must_use]
        pub fn is_tap_direct_enabled(&self) -> bool {
            false
        }

        pub fn note_unnotified_disabled(&self) {}

        #[must_use]
        pub fn report(&self) -> TapSourceReport {
            TapSourceReport {
                matched: 0,
                suppressed: 0,
                deliveries: 0,
                dropped: 0,
                reenables_after_timeout: 0,
                user_disables: 0,
                unnotified_disables: 0,
            }
        }
    }

    #[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
    pub struct CgBounds {
        pub x: f64,
        pub y: f64,
        pub w: f64,
        pub h: f64,
    }

    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    pub struct CgWindow {
        pub wid: u32,
        pub pid: u32,
        pub layer: i32,
        pub onscreen: bool,
        pub bounds: CgBounds,
        pub title: Option<String>,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
    pub struct CgWindowBasic {
        pub wid: u32,
        pub pid: u32,
        pub layer: i32,
        pub onscreen: bool,
        pub bounds: CgBounds,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
    pub struct DisplayRect {
        pub x: f64,
        pub y: f64,
        pub w: f64,
        pub h: f64,
    }

    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    pub struct NsDisplay {
        pub cg_id: u32,
        pub uuid: Option<String>,
        pub frame: DisplayRect,
        pub visible: DisplayRect,
        pub scale: f64,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct SlsDisplayRow {
        pub identifier: Option<String>,
        pub spaces: Vec<u64>,
        pub current: Option<u64>,
    }

    pub struct DisplayChangeGuard {
        _priv: (),
        _not_send: std::marker::PhantomData<std::rc::Rc<()>>,
    }

    impl DisplayChangeGuard {
        #[must_use]
        pub fn select_wake(&self) -> SpaceSelectWake {
            SpaceSelectWake::new()
        }
    }

    pub fn install_display_change_guard() -> Result<(DisplayChangeGuard, DisplayChangeFlag), String>
    {
        Err("macOS-only".to_owned())
    }
    /// Stub main-thread wake (macOS-only runloop; never constructed here):
    /// mirrors the macOS [`super::MainPark`] contract over the portable
    /// [`super::MainWakeSignal`] so scheduling logic compiles and its
    /// protocol tests run on every host. Production tile runs are macOS.
    pub struct MainRunloopWake {
        signal: super::MainWakeSignal,
    }

    impl MainRunloopWake {
        /// Stub install: always succeeds with a detached signal (no host
        /// runloop off-macOS; the generation protocol still applies).
        pub fn install() -> Result<Self, String> {
            Ok(Self {
                signal: super::MainWakeSignal::detached(),
            })
        }

        /// Shareable publisher signal (same shape as macOS).
        #[must_use]
        pub fn signal_handle(&self) -> super::MainWakeSignal {
            self.signal.clone()
        }

        /// Current wake generation (same shape as macOS).
        #[must_use]
        pub fn generation(&self) -> u64 {
            self.signal.generation()
        }

        /// Stub park: signal-before-park returns
        /// [`super::MainPark::Signaled`] without waiting (same fast path
        /// as macOS); otherwise waits on the portable signal condvar until
        /// `deadline` (no host runloop off-macOS).
        pub fn park_until(&self, seen: u64, deadline: std::time::Instant) -> super::MainPark {
            if self.signal.generation() != seen {
                return super::MainPark::Signaled;
            }
            let now = std::time::Instant::now();
            if now >= deadline {
                return super::MainPark::TimedOut;
            }
            if self.signal.wait_for_advance(seen, deadline - now) {
                super::MainPark::Signaled
            } else {
                super::MainPark::TimedOut
            }
        }
    }

    pub fn cg_display_uuid(_display_id: u32) -> Option<String> {
        None
    }

    pub fn ns_separate_spaces() -> Option<bool> {
        None
    }

    pub fn sls_display_rows() -> Result<Vec<SlsDisplayRow>, String> {
        Err("macOS-only".to_owned())
    }

    pub fn cg_window_list_basic() -> Result<Vec<CgWindowBasic>, String> {
        Err("macOS-only".to_owned())
    }

    pub fn ax_hit_test_owner(_x: f64, _y: f64) -> Result<(u32, u32), String> {
        Err("macOS-only".to_owned())
    }

    pub fn ax_hit_test_detail(_x: f64, _y: f64) -> Result<AxHitDetail, String> {
        Err("macOS-only".to_owned())
    }

    pub fn sls_window_at_point(_x: f64, _y: f64) -> Result<u32, String> {
        Err("macOS-only".to_owned())
    }

    pub fn ax_element_at_position(_x: f64, _y: f64) -> Result<AxElement, String> {
        Err("macOS-only".to_owned())
    }

    pub fn warp_cursor_position(_x: f64, _y: f64) -> Result<(), String> {
        Err("macOS-only".to_owned())
    }

    pub fn ns_display_snapshot() -> Result<Vec<NsDisplay>, String> {
        Err("macOS-only".to_owned())
    }

    pub fn ax_string_attribute(_element: &AxElement, _name: &str) -> Result<Option<String>, i32> {
        Err(AX_NOT_IMPLEMENTED)
    }

    pub fn ax_bool_attribute(_element: &AxElement, _name: &str) -> Result<bool, i32> {
        Err(AX_NOT_IMPLEMENTED)
    }

    pub fn ax_set_bool_attribute(
        _element: &AxElement,
        _name: &str,
        _value: bool,
    ) -> Result<(), i32> {
        Err(AX_NOT_IMPLEMENTED)
    }

    pub fn ax_is_size_settable(_element: &AxElement) -> Result<bool, i32> {
        Err(AX_NOT_IMPLEMENTED)
    }

    pub fn ax_min_size(_element: &AxElement) -> Result<Option<(f64, f64)>, i32> {
        Err(AX_NOT_IMPLEMENTED)
    }

    pub fn ax_fullscreen_state(_element: &AxElement) -> Result<bool, i32> {
        Err(AX_NOT_IMPLEMENTED)
    }

    pub fn ax_attribute_names(_element: &AxElement) -> Result<Vec<String>, String> {
        Err("macOS-only".to_owned())
    }

    pub fn ax_action_names(_element: &AxElement) -> Result<Vec<String>, String> {
        Err("macOS-only".to_owned())
    }

    pub fn ax_element_attribute(_element: &AxElement, _name: &str) -> Result<AxElement, String> {
        Err("macOS-only".to_owned())
    }

    pub fn ax_attribute_presence(_element: &AxElement, _name: &str) -> super::AxAttributePresence {
        super::AxAttributePresence::Indeterminate
    }

    pub fn app_hidden_for_pid(_pid: i32) -> Result<bool, String> {
        Err("macOS-only".to_owned())
    }

    pub fn activation_policy_raw_for_pid(_pid: i32) -> Result<i64, String> {
        Err("macOS-only".to_owned())
    }

    pub fn app_model_facts_for_pid(_pid: i32) -> Result<super::NsAppModelFacts, String> {
        Err("macOS-only".to_owned())
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
    pub struct SlsMoveSymbols {
        pub direct: bool,
        pub compat_pair: bool,
        pub bridged_async: bool,
    }

    /// Bridged-route availability off-macOS: never present, never dispatched.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
    pub struct SlsBridgedAvailability {
        pub fn_present: bool,
        pub class_present: bool,
        pub selector_present: bool,
        pub available: bool,
    }

    pub fn sls_bridged_availability() -> SlsBridgedAvailability {
        SlsBridgedAvailability {
            fn_present: false,
            class_present: false,
            selector_present: false,
            available: false,
        }
    }

    pub fn cg_window_list_all() -> Result<Vec<CgWindow>, String> {
        Err("macOS-only".to_owned())
    }

    pub fn sls_move_symbols() -> SlsMoveSymbols {
        SlsMoveSymbols {
            direct: false,
            compat_pair: false,
            bridged_async: false,
        }
    }

    pub fn sls_move_windows_direct(_sid: u64, _wids: &[u32]) -> Result<(), String> {
        Err("macOS-only".to_owned())
    }

    pub fn sls_move_windows_bridged(_sid: u64, _wids: &[u32]) -> Result<(), String> {
        Err("macOS-only".to_owned())
    }

    /// Destination front pin off-macOS: never present, never dispatched.
    pub fn sls_space_front_available() -> bool {
        false
    }

    pub fn sls_space_set_front_psn(_sid: u64, _psn: SlpsPsn) -> Result<(), i32> {
        Err(AX_NOT_IMPLEMENTED)
    }

    pub fn sls_space_type(_sid: u64) -> Result<super::SlsSpaceType, String> {
        Err("macOS-only".to_owned())
    }

    pub fn ax_is_process_trusted() -> Option<bool> {
        None
    }

    pub fn ax_set_messaging_timeout(_element: &AxElement, _seconds: f32) -> i32 {
        AX_NOT_IMPLEMENTED
    }

    pub fn ax_window_id(_element: &AxElement) -> Option<u32> {
        None
    }

    pub fn ax_window_id_detailed(_element: &AxElement) -> Result<u32, String> {
        Err("macOS-only".to_owned())
    }

    pub fn ax_elements_equal(_a: &AxElement, _b: &AxElement) -> bool {
        false
    }

    pub fn ax_focused_preimage() -> Option<(i32, Option<u32>)> {
        None
    }

    pub fn ax_focused_preimage_detailed() -> Result<(i32, Option<u32>), String> {
        Err("macOS-only".to_owned())
    }

    pub fn runloop_present() -> bool {
        false
    }

    pub fn ax_system_focus_leg() -> super::AxSystemFocusLeg {
        super::AxSystemFocusLeg {
            system_element: "macOS-only".to_owned(),
            system_timeout_status: None,
            system_timeout_name: None,
            focused_app_status: "macOS-only".to_owned(),
            focused_pid: None,
            app_timeout_status: None,
            app_timeout_name: None,
            app_pid_status: "macOS-only".to_owned(),
            focused_window_status: "macOS-only".to_owned(),
            focused_wid: None,
        }
    }

    pub fn ax_app_focus_leg(pid: i32) -> super::AxAppFocusLeg {
        super::AxAppFocusLeg {
            pid,
            element: "macOS-only".to_owned(),
            timeout_status: None,
            timeout_name: None,
            windows_status: "macOS-only".to_owned(),
            windows_count: None,
            window_join_failures: 0,
            joined_wids: Vec::new(),
            focused_status: "macOS-only".to_owned(),
            focused_wid: None,
            main_status: "macOS-only".to_owned(),
            main_wid: None,
            frontmost_before_status: "macOS-only".to_owned(),
            frontmost_before: None,
            frontmost_after_status: "macOS-only".to_owned(),
            frontmost_after: None,
        }
    }

    pub fn slps_front_available() -> bool {
        false
    }

    pub fn slps_front_pid() -> Result<i32, String> {
        Err("macOS-only".to_owned())
    }

    pub fn ax_focused_preimage_evidence() -> Result<super::PreimageEvidence, String> {
        Err("macOS-only".to_owned())
    }

    pub fn ax_direct_focused_read(pid: i32) -> super::DirectFocusRead {
        super::DirectFocusRead {
            pid,
            ax_pid: None,
            focused_status: "macOS-only".to_owned(),
            focused_wid: None,
            main_status: "macOS-only".to_owned(),
            main_wid: None,
            selected_wid: None,
            selected_source: "none".to_owned(),
        }
    }

    pub fn ax_selected_focus_evidence() -> Result<super::PreimageEvidence, String> {
        Err("macOS-only".to_owned())
    }

    pub fn ax_focused_window_state(_pid: i32, _wid: u32) -> Result<Option<bool>, String> {
        Err("macOS-only".to_owned())
    }

    pub fn ax_get_frame(_element: &AxElement) -> Result<AxFrame, i32> {
        Err(AX_NOT_IMPLEMENTED)
    }

    pub fn ax_set_frame(_element: &AxElement, _frame: &AxFrame) -> Result<(), i32> {
        Err(AX_NOT_IMPLEMENTED)
    }

    pub fn ax_set_position(_element: &AxElement, _frame: &AxFrame) -> Result<(), i32> {
        Err(AX_NOT_IMPLEMENTED)
    }

    pub fn ax_set_size(_element: &AxElement, _frame: &AxFrame) -> Result<(), i32> {
        Err(AX_NOT_IMPLEMENTED)
    }

    pub fn ax_window_title(_element: &AxElement) -> Result<Option<String>, i32> {
        Err(AX_NOT_IMPLEMENTED)
    }

    pub fn cg_post_event_access_known() -> Option<bool> {
        None
    }

    pub fn ax_raise(_element: &AxElement) -> Result<(), i32> {
        Err(AX_NOT_IMPLEMENTED)
    }

    pub fn ax_set_focused_window(_app: &AxElement, _window: &AxElement) -> Result<(), i32> {
        Err(AX_NOT_IMPLEMENTED)
    }

    pub fn ax_children(_element: &AxElement) -> Result<Vec<AxElement>, i32> {
        Err(AX_NOT_IMPLEMENTED)
    }

    pub fn ax_identifier(_element: &AxElement) -> Result<Option<String>, i32> {
        Err(AX_NOT_IMPLEMENTED)
    }

    pub fn ax_display_id(_element: &AxElement) -> Result<Option<i64>, i32> {
        Err(AX_NOT_IMPLEMENTED)
    }

    pub fn ax_perform_action(_element: &AxElement, _name: &str) -> Result<(), i32> {
        Err(AX_NOT_IMPLEMENTED)
    }

    pub fn mc_launch_toggle() -> bool {
        false
    }

    pub fn ax_observe_bounded(
        _pid: i32,
        _timeout: Duration,
        _messaging_timeout_secs: f32,
        _tx: &SyncSender<EngineMessage>,
    ) -> Result<AxObserveOutcome, AxObserveError> {
        Err(AxObserveError::Unsupported("macOS-only".to_owned()))
    }

    pub fn ax_observe_session(
        _pid: i32,
        _window_wid: Option<u32>,
        _timeout: Duration,
        _messaging_timeout_secs: f32,
        _tx: &SyncSender<EngineMessage>,
    ) -> Result<AxSessionOutcome, AxObserveError> {
        Err(AxObserveError::Unsupported("macOS-only".to_owned()))
    }

    /// Off-macOS stub for the Phase 1 thread-affine observer guard: creation
    /// always fails fast (AX is macOS-only); every other method is a no-op so
    /// portable code paths compile without live behavior.
    pub struct Phase1Observer {
        _priv: (),
        _not_send: std::marker::PhantomData<std::rc::Rc<()>>,
    }

    impl Phase1Observer {
        pub fn create(
            _pid: i32,
            _messaging_timeout_secs: f32,
            _wake: Option<super::MainWakeSignal>,
        ) -> Result<Self, String> {
            Err("Phase1Observer is macOS-only".to_owned())
        }

        pub fn take_notified(&self) -> u32 {
            0
        }

        pub fn sync_windows(
            &mut self,
            _wids: &[u32],
            _messaging_timeout_secs: f32,
        ) -> Result<(), String> {
            Ok(())
        }

        pub fn focused_wid(&self, _messaging_timeout_secs: f32) -> Option<u32> {
            None
        }

        pub fn shutdown(self) -> Result<(), String> {
            Ok(())
        }
    }

    /// Off-macOS stub for the Dock MC-exit watch: arming always fails fast
    /// (AX is macOS-only); every other method is a no-op so portable code
    /// paths compile without live behavior.
    pub struct DockExitWatch {
        _priv: (),
        _not_send: std::marker::PhantomData<std::rc::Rc<()>>,
    }

    impl DockExitWatch {
        pub fn arm(
            _pid: i32,
            _latch: super::SpaceSelectLatch,
            _messaging_timeout_secs: f32,
        ) -> Result<Self, String> {
            Err("DockExitWatch is macOS-only".to_owned())
        }

        #[must_use]
        pub fn wake_handle(&self) -> super::MainWakeSignal {
            super::MainWakeSignal::detached()
        }

        #[must_use]
        pub fn wake_generation(&self) -> u64 {
            0
        }

        pub fn park_until(&self, _seen: u64, _deadline: std::time::Instant) -> super::RunloopPark {
            super::RunloopPark::TimedOut
        }

        pub fn shutdown(self) -> Result<(), String> {
            Ok(())
        }

        pub fn disarm(&mut self) {}
    }

    pub fn secure_input_known() -> Option<bool> {
        None
    }

    /// Off-platform session: no window server, so the lock state is unknown
    /// (fail closed everywhere it gates, same as an unreadable live session).
    pub fn session_state() -> SessionState {
        SessionState::unknown()
    }

    /// Off-platform helper: never bundled.
    pub fn own_bundle_id() -> Option<String> {
        None
    }

    pub fn sls_connection_available() -> bool {
        false
    }

    pub fn sls_main_connection_id() -> Option<i32> {
        None
    }

    pub fn sls_order_available() -> bool {
        false
    }

    pub fn sls_order_txn_available() -> bool {
        false
    }

    pub fn sls_order_below(_carrier_wid: u32, _target_wid: u32) -> Result<i32, String> {
        Err("macOS-only".to_owned())
    }

    pub fn sls_order_below_txn(_carrier_wid: u32, _target_wid: u32) -> Result<i32, String> {
        Err("macOS-only".to_owned())
    }

    pub fn sls_display_spaces() -> Result<Vec<SlsDisplay>, String> {
        Err("macOS-only".to_owned())
    }

    pub fn sls_spaces_for_windows(_wids: &[u32]) -> Result<Vec<u64>, String> {
        Err("macOS-only".to_owned())
    }

    pub fn sls_spaces_for_window(_wid: u32) -> Result<Vec<u64>, String> {
        Err("macOS-only".to_owned())
    }

    pub fn copy_symbolic_hotkeys() -> Result<Vec<super::SymbolicHotKeyEntry>, String> {
        Err("macOS-only".to_owned())
    }

    #[derive(Debug, Clone, Copy)]
    pub struct HotkeySpi {
        _priv: (),
    }

    pub fn resolve_hotkey_spi() -> Option<HotkeySpi> {
        None
    }

    pub fn hotkey_spi_available() -> bool {
        false
    }

    pub fn hotkey_read(_spi: HotkeySpi, _symbolic_id: u32) -> Result<(u32, u64, bool), String> {
        Err("macOS-only".to_owned())
    }

    pub fn hotkey_set_enabled(
        _spi: HotkeySpi,
        _symbolic_id: u32,
        _enabled: bool,
    ) -> Result<(), String> {
        Err("macOS-only".to_owned())
    }

    pub fn macos_major() -> Option<u32> {
        None
    }

    pub fn mach_absolute_time_ticks() -> u64 {
        0
    }

    pub fn natural_scrolling_preference() -> Option<i64> {
        None
    }

    pub fn space_swipe_gesture_preferences() -> [Option<i64>; 6] {
        [None; 6]
    }

    pub fn mouse_buttons_pressed() -> bool {
        false
    }

    pub fn running_apps() -> Vec<(i32, String)> {
        Vec::new()
    }

    pub fn bundle_id_for_pid(_pid: i32) -> Option<String> {
        None
    }

    pub fn frontmost_app() -> Option<(i32, String)> {
        None
    }

    pub fn activate_app(_pid: i32) -> bool {
        false
    }

    pub fn process_executable_path(_pid: i32) -> Option<String> {
        None
    }

    pub fn launch_date_for_pid(_pid: i32) -> Option<String> {
        None
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct NsAppIdentity {
        pub bundle: Option<String>,
        pub launch_date: Option<String>,
        pub launch_ref_bits: Option<u64>,
        pub exe: Option<String>,
    }

    pub fn ns_app_identity_for_pid(_pid: i32) -> NsAppIdentity {
        NsAppIdentity {
            bundle: None,
            launch_date: None,
            launch_ref_bits: None,
            exe: None,
        }
    }

    pub fn audit_self() -> Result<(u32, i32), String> {
        Err("macOS-only".to_owned())
    }

    pub fn process_exists(_pid: i32) -> bool {
        false
    }

    pub fn process_start_time(_pid: i32) -> Option<(u64, u64)> {
        None
    }

    pub fn terminate_process(_pid: i32) -> bool {
        false
    }

    /// Stub host clock (macOS-only): the shared monotonic origin does not
    /// exist here, so every timestamp refuses as `None`, never a portable
    /// fallback. Shape parity with the live [`super::host_now_ns`].
    pub fn host_timebase() -> Option<(u32, u32)> {
        None
    }

    /// Stub host now (macOS-only): always `None`; see [`host_timebase`].
    pub fn host_now_ns() -> Option<u64> {
        None
    }

    pub fn pump_runloop_once(_millis: u64) {}

    /// Stub indicator row (macOS-only render; never constructed here).
    /// Mirrors the macOS `SegmentRow` field names so portable callers
    /// compile on every host; the click binding is the portable
    /// [`crate::workspace_indicator::IndicatorClick`]. Miniatures are the
    /// portable [`crate::pager::MiniatureDraw`] rows (never drawn here).
    pub struct SegmentRow {
        pub position: usize,
        pub ordinal: usize,
        pub title: String,
        pub current: bool,
        pub enabled: bool,
        pub occupancy: crate::workspace_indicator::SpaceOccupancy,
        pub miniatures: Vec<crate::pager::MiniatureDraw>,
        pub separator: bool,
        pub fullscreen: bool,
        pub click: crate::workspace_indicator::IndicatorClick,
    }

    /// Stub segment readback (macOS-only): shape parity with the live
    /// view readback, never populated off-macOS.
    #[derive(Debug, Clone, PartialEq)]
    pub struct SegmentReadback {
        pub position: usize,
        pub title: String,
        pub current: bool,
        pub enabled: bool,
        pub occupancy: String,
        pub bold: bool,
        pub has_icon: bool,
        pub alpha: f64,
        pub frame: (f64, f64, f64, f64),
    }

    /// Stub indicator handle (macOS-only): unconstructible off-macOS.
    pub struct WorkspaceIndicator {
        _priv: (),
    }

    impl WorkspaceIndicator {
        pub fn create(
            _mtm: (),
            _title: &str,
            _clicks: std::sync::mpsc::SyncSender<crate::workspace_indicator::IndicatorClick>,
            _toggles: std::sync::mpsc::SyncSender<crate::workspace_indicator::IndicatorToggleClick>,
            _quits: std::sync::Arc<crate::workspace_indicator::IndicatorQuitLatch>,
        ) -> Result<Self, String> {
            Err("macOS-only".to_owned())
        }

        pub fn set_title(&self, _mtm: (), _title: &str) {}

        pub fn disarm_inputs(&self) {}

        pub fn rebuild(
            &self,
            _mtm: (),
            _rows: &[SegmentRow],
            _menu_rows: &[crate::workspace_indicator::IndicatorMenuRow],
        ) {
        }

        pub fn title_text(&self) -> String {
            String::new()
        }

        pub fn row_titles(&self) -> Vec<String> {
            Vec::new()
        }

        pub fn segment_snapshot(&self) -> Vec<SegmentReadback> {
            Vec::new()
        }

        pub fn segment_targets(
            &self,
        ) -> Vec<(
            usize,
            u64,
            u64,
            u64,
            crate::workspace_indicator::IndicatorClickKind,
        )> {
            Vec::new()
        }

        pub fn status_frame(&self) -> Option<(f64, f64, f64, f64)> {
            None
        }

        pub fn is_visible(&self) -> bool {
            false
        }

        pub fn destroy(self, _mtm: ()) {}
    }

    /// Stub icon resolution (macOS-only): never resolves off-macOS.
    pub fn ns_image_for_bundle(_bundle: &str) -> Option<()> {
        None
    }

    pub fn run_event_tap_bounded(
        _want_flags: u64,
        _flags_mask: u64,
        _want_keycode: i64,
        _seconds: u64,
        _suppress_armed: bool,
        _tx: &SyncSender<EngineMessage>,
    ) -> Result<TapRunReport, TapSetupError> {
        Err(TapSetupError::Denied("macOS-only".to_owned()))
    }

    // Keep the unsupported stub signature and lint policy in parity with macOS.
    #[allow(clippy::too_many_arguments)]
    pub fn run_owned_probe_window(
        _seconds: u64,
        _hung_ms: u64,
        _title: &str,
        _fixed_size: bool,
        _defer_window_ms: u64,
        _close_window_ms: u64,
        _regular_policy: bool,
        _transient_panel_ms: u64,
        _transient_sheet_ms: u64,
        _space_join_poll: bool,
        _origin: Option<(f64, f64)>,
        _ready: &dyn Fn(),
    ) -> Result<(), String> {
        Err("owned probe window is macOS-only".to_owned())
    }

    /// Stub carrier handle (macOS-only fixture): unconstructible off-macOS.
    pub struct BorderCarrier {
        _priv: (),
    }

    /// Stub carrier flags (macOS-only fixture).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct BorderCarrierFlags {
        /// `ignoresMouseEvents` readback.
        pub ignores_mouse: bool,
        /// `canBecomeKeyWindow` readback.
        pub can_key: bool,
        /// `canBecomeMainWindow` readback.
        pub can_main: bool,
        /// Collection behavior holds Managed only.
        pub collection_managed_only: bool,
        /// Window level.
        pub level: i64,
    }

    pub fn border_system_accent() -> Option<crate::active_border::SystemAccent> {
        None
    }

    /// Pure global pairwise ordering (same semantics as the macOS leg; no
    /// owner filtering on either platform).
    pub fn cg_carrier_above_target(
        windows: &[CgWindow],
        carrier_wid: isize,
        target_wid: isize,
    ) -> (bool, isize, isize) {
        let (Ok(carrier), Ok(target)) = (u32::try_from(carrier_wid), u32::try_from(target_wid))
        else {
            return (false, -1, -1);
        };
        let mut carrier_idx: isize = -1;
        let mut target_idx: isize = -1;
        for (i, w) in windows.iter().enumerate() {
            if w.wid == carrier && carrier_idx < 0 {
                carrier_idx = i as isize;
            }
            if w.wid == target && target_idx < 0 {
                target_idx = i as isize;
            }
        }
        let above = carrier_idx >= 0 && target_idx >= 0 && carrier_idx < target_idx;
        (above, carrier_idx, target_idx)
    }

    /// Pure global below-group ordering (same semantics as the macOS leg; no
    /// owner filtering on either platform).
    pub fn cg_carrier_below_targets(
        windows: &[CgWindow],
        carrier_wid: isize,
        member_wids: &[u32],
    ) -> (bool, isize, Vec<isize>) {
        let Ok(carrier) = u32::try_from(carrier_wid) else {
            return (false, -1, vec![-1; member_wids.len()]);
        };
        if member_wids.is_empty() {
            return (false, -1, Vec::new());
        }
        let mut carrier_idx: isize = -1;
        let mut member_idx = vec![-1isize; member_wids.len()];
        for (i, w) in windows.iter().enumerate() {
            if w.wid == carrier && carrier_idx < 0 {
                carrier_idx = i as isize;
            }
            for (j, member) in member_wids.iter().enumerate() {
                if w.wid == *member && member_idx[j] < 0 {
                    member_idx[j] = i as isize;
                }
            }
        }
        let below = carrier_idx >= 0
            && member_idx.iter().all(|m| *m >= 0)
            && member_idx.iter().all(|m| carrier_idx > *m);
        (below, carrier_idx, member_idx)
    }

    /// Stub underlay carrier handle (macOS-only fixture): unconstructible
    /// off-macOS.
    pub struct GroupUnderlayCarrier {
        _priv: (),
    }

    /// Stub downstream key-delivery counters (always zero off-macOS).
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
    pub struct KeyCounts {
        pub h_down: [u64; 16],
        pub h_up: [u64; 16],
        pub other_down: u64,
        pub other_up: u64,
    }

    #[must_use]
    pub fn key_counts_snapshot() -> KeyCounts {
        KeyCounts {
            h_down: [0; 16],
            h_up: [0; 16],
            other_down: 0,
            other_up: 0,
        }
    }

    /// Stub downstream mouse-delivery counters (always zero off-macOS).
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
    pub struct MouseCounts {
        pub left_down: u64,
        pub left_up: u64,
    }

    #[must_use]
    pub fn mouse_counts_snapshot() -> MouseCounts {
        MouseCounts {
            left_down: 0,
            left_up: 0,
        }
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct SlpsPsn {
        pub high: u32,
        pub low: u32,
    }

    /// Same 8-byte layout guard as the macOS `SlpsPsn` above.
    const _: () = assert!(std::mem::size_of::<SlpsPsn>() == 8);

    pub const SLPS_CPS_USER_GENERATED: u32 = 0x200;
    pub const SLPS_EVENT_LEN: usize = 0xf8;

    pub fn slps_available() -> bool {
        false
    }

    pub fn slps_psn_for_pid(_pid: i32) -> Result<SlpsPsn, String> {
        Err("macOS-only".to_owned())
    }

    pub fn slps_set_front(_psn: &SlpsPsn, _wid: u32, _mode: u32) -> Result<(), i32> {
        Err(AX_NOT_IMPLEMENTED)
    }

    pub fn slps_post_event(_psn: &SlpsPsn, _bytes: &[u8; SLPS_EVENT_LEN]) -> Result<(), i32> {
        Err(AX_NOT_IMPLEMENTED)
    }
}

// Mirror every `macos` re-export here: a stub function that exists but is
// not re-exported compiles on macOS and fails only the hosted non-macOS
// workspace check (unresolved import). One deliberate exception: the
// qualification-only `cg_window_list_complete` is macOS-gated with its
// sole consumer and has no stub.
#[cfg(not(target_os = "macos"))]
pub use stub::{
    AX_ATTRIBUTE_UNSUPPORTED, AxElement, AxFrame, AxHitDetail, BorderCarrier, BorderCarrierFlags,
    CgBounds, CgWindow, CgWindowBasic, DisplayChangeGuard, DisplayRect, DockExitWatch,
    DragMouseHit, DragMouseKind, DragTapSource, GroupUnderlayCarrier, HotkeySpi, KeyCounts,
    MainRunloopWake, MouseCounts, NsAppIdentity, NsDisplay, Phase1Observer, RunloopWake,
    SLPS_CPS_USER_GENERATED, SLPS_EVENT_LEN, SegmentReadback, SegmentRow, SlpsPsn,
    SlsBridgedAvailability, SlsDisplayRow, SlsMoveSymbols, TapChordSpec, TapHit, TapPump,
    TapSource, TapSourceReport, WorkspaceIndicator, activate_app, activation_policy_raw_for_pid,
    app_hidden_for_pid, audit_self, ax_action_names, ax_app_focus_leg, ax_attribute_names,
    ax_attribute_presence, ax_bool_attribute, ax_children, ax_direct_focused_read, ax_display_id,
    ax_element_at_position, ax_element_attribute, ax_elements_equal, ax_focused_preimage,
    ax_focused_preimage_detailed, ax_focused_preimage_evidence, ax_focused_window_state,
    ax_fullscreen_state, ax_get_frame, ax_hit_test_detail, ax_hit_test_owner, ax_identifier,
    ax_is_process_trusted, ax_is_size_settable, ax_min_size, ax_observe_bounded,
    ax_observe_session, ax_perform_action, ax_raise, ax_selected_focus_evidence,
    ax_set_bool_attribute, ax_set_focused_window, ax_set_frame, ax_set_messaging_timeout,
    ax_set_position, ax_set_size, ax_string_attribute, ax_system_focus_leg, ax_window_id,
    ax_window_id_detailed, ax_window_title, border_system_accent, bundle_id_for_pid,
    cg_carrier_above_target, cg_carrier_below_targets, cg_display_uuid, cg_post_event_access_known,
    cg_window_list_all, cg_window_list_basic, copy_symbolic_hotkeys, frontmost_app, host_now_ns,
    host_timebase, hotkey_read, hotkey_set_enabled, hotkey_spi_available,
    install_display_change_guard, key_counts_snapshot, launch_date_for_pid,
    mach_absolute_time_ticks, macos_major, mc_launch_toggle, mouse_buttons_pressed,
    mouse_counts_snapshot, natural_scrolling_preference, ns_app_identity_for_pid,
    ns_display_snapshot, ns_image_for_bundle, ns_separate_spaces, own_bundle_id,
    process_executable_path, process_exists, process_start_time, pump_runloop_once,
    resolve_hotkey_spi, run_event_tap_bounded, run_owned_probe_window, runloop_present,
    running_apps, secure_input_known, session_state, slps_available, slps_front_available,
    slps_front_pid, slps_post_event, slps_psn_for_pid, slps_set_front, sls_bridged_availability,
    sls_connection_available, sls_display_rows, sls_display_spaces, sls_main_connection_id,
    sls_move_symbols, sls_move_windows_bridged, sls_move_windows_direct, sls_order_available,
    sls_order_below, sls_order_below_txn, sls_order_txn_available, sls_space_front_available,
    sls_space_set_front_psn, sls_space_type, sls_spaces_for_window, sls_spaces_for_windows,
    sls_window_at_point, space_swipe_gesture_preferences, terminate_process, warp_cursor_position,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn select_latch_notifies_cancels_and_times_out() {
        // Portable latch contract: subscribe at the current generation,
        // notify advances exactly the subscribed latch, cancel pulses
        // without advancing, waits distinguish all three outcomes, and a
        // dropped latch never breaks later notifications.
        let wake = SpaceSelectWake::new();
        let first = wake.subscribe();
        assert_eq!(first.generation(), 0);
        assert!(!first.cancelled());
        assert_eq!(
            first.wait(0, std::time::Duration::from_millis(10)),
            LatchWait::TimedOut
        );
        wake.notify();
        assert_eq!(wake.generation(), 1);
        assert_eq!(
            first.wait(0, std::time::Duration::from_millis(10)),
            LatchWait::Advanced(1)
        );
        let second = wake.subscribe();
        assert_eq!(second.generation(), 1);
        second.cancel();
        assert!(second.cancelled());
        assert!(!first.cancelled());
        assert_eq!(
            second.wait(1, std::time::Duration::from_millis(10)),
            LatchWait::Cancelled
        );
        // Cancellation never advances the generation: no waiter can
        // mistake it for arrival.
        assert_eq!(first.generation(), 1);
        drop(second);
        wake.notify();
        assert_eq!(
            first.wait(1, std::time::Duration::from_millis(10)),
            LatchWait::Advanced(2)
        );
    }

    #[test]
    fn select_latch_early_timeout_report_rewaits_remainder() {
        // Fully scripted clock and sleep: the first sleep reports
        // timed-out while the fake clock is still before the deadline,
        // so only the guarded re-wait reaches the bound. No real
        // sleeping, no elapsed-time assertion.
        let latch = SpaceSelectLatch::detached();
        let from = latch.generation();
        let t0 = std::time::Instant::now();
        let deadline = t0 + std::time::Duration::from_millis(100);
        let mut sleeps = 0;
        let mut ticks = 0;
        let outcome = latch.wait_until(
            from,
            deadline,
            |_cvar, guard, _dur| {
                sleeps += 1;
                (guard, true)
            },
            || {
                ticks += 1;
                if ticks >= 4 { deadline } else { t0 }
            },
        );
        assert_eq!(outcome, LatchWait::TimedOut);
        assert_eq!(sleeps, 2, "early report must re-wait exactly once");
        assert_eq!(ticks, 4, "clock must reach the bound on the second check");
    }

    #[test]
    fn select_latch_wait_wakes_promptly_on_notify() {
        // Event-driven (no polling): a waiter with a long timeout returns
        // as soon as another thread notifies.
        let wake = SpaceSelectWake::new();
        let latch = wake.subscribe();
        let driver = latch.clone();
        let handle = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(20));
            driver.notify();
        });
        let t0 = std::time::Instant::now();
        assert_eq!(
            latch.wait(0, std::time::Duration::from_secs(10)),
            LatchWait::Advanced(1)
        );
        assert!(t0.elapsed() < std::time::Duration::from_secs(5));
        let _ = handle.join();
    }

    #[test]
    fn ax_error_names_cover_known_codes() {
        assert_eq!(ax_error_name(0), "kAXErrorSuccess");
        assert!(ax_error_name(-25204).contains("CannotComplete"));
        assert!(ax_error_name(99999).contains("99999"));
    }

    #[test]
    fn key_counts_serde_round_trip() {
        // `input_session` serializes `KeyCounts` on every platform; the
        // off-macOS stub lost its serde derive once when an edit joined the
        // doc comment and `#[derive]` lines, breaking Linux/Windows CI. This
        // pins the bound on all targets.
        let snapshot = key_counts_snapshot();
        let value = serde_json::to_value(snapshot).expect("KeyCounts serializes");
        let parsed: KeyCounts = serde_json::from_value(value).expect("KeyCounts deserializes");
        assert_eq!(parsed, snapshot);
    }

    #[test]
    fn ax_error_codes_bind_sdk_constants() {
        // Every maintained `objc2-application-services::AXError` constant
        // must equal its SDK `AXError.h` value, and `ax_error_name` must
        // classify each one under its exact name. This pins the table
        // against the historic shift that mislabeled actual `NoValue`
        // (-25212) as `NotEnoughPrecision`: any drift fails here, never in
        // a live traversal. The `objc2` binding is macOS-only, so the
        // constant side is cfg-gated while the formatting side runs
        // everywhere (stub reports must classify identically).
        #[cfg(target_os = "macos")]
        {
            use objc2_application_services::AXError;
            assert_eq!(AXError::Success.0, 0);
            assert_eq!(AXError::Failure.0, -25200);
            assert_eq!(AXError::IllegalArgument.0, -25201);
            assert_eq!(AXError::InvalidUIElement.0, -25202);
            assert_eq!(AXError::InvalidUIElementObserver.0, -25203);
            assert_eq!(AXError::CannotComplete.0, -25204);
            assert_eq!(AXError::AttributeUnsupported.0, -25205);
            assert_eq!(AXError::ActionUnsupported.0, -25206);
            assert_eq!(AXError::NotificationUnsupported.0, -25207);
            assert_eq!(AXError::NotImplemented.0, -25208);
            assert_eq!(AXError::NotificationAlreadyRegistered.0, -25209);
            assert_eq!(AXError::NotificationNotRegistered.0, -25210);
            assert_eq!(AXError::APIDisabled.0, -25211);
            assert_eq!(AXError::NoValue.0, -25212);
            assert_eq!(AXError::ParameterizedAttributeUnsupported.0, -25213);
            assert_eq!(AXError::NotEnoughPrecision.0, -25214);
            // The match-site constants bind the same maintained values.
            assert_eq!(super::AX_NO_VALUE, AXError::NoValue.0);
            assert_eq!(
                super::AX_ATTRIBUTE_UNSUPPORTED,
                AXError::AttributeUnsupported.0
            );
            assert_eq!(super::AX_FAILURE, AXError::Failure.0);
            assert_eq!(super::AX_ILLEGAL_ARGUMENT, AXError::IllegalArgument.0);
            assert_eq!(super::AX_NOT_IMPLEMENTED, AXError::NotImplemented.0);
        }
        // The stub carries the same literal on every target (match sites
        // compare against it cross-platform): pin it here, not only under
        // the macOS SDK binding above.
        assert_eq!(super::AX_ATTRIBUTE_UNSUPPORTED, -25205);
        // Classification/formatting for the full table, all platforms.
        for (code, name) in [
            (0, "kAXErrorSuccess"),
            (-25200, "kAXErrorFailure"),
            (-25201, "kAXErrorIllegalArgument"),
            (-25202, "kAXErrorInvalidUIElement"),
            (-25203, "kAXErrorInvalidUIElementObserver"),
            (-25204, "kAXErrorCannotComplete"),
            (-25205, "kAXErrorAttributeUnsupported"),
            (-25206, "kAXErrorActionUnsupported"),
            (-25207, "kAXErrorNotificationUnsupported"),
            (-25208, "kAXErrorNotImplemented"),
            (-25209, "kAXErrorNotificationAlreadyRegistered"),
            (-25210, "kAXErrorNotificationNotRegistered"),
            (-25211, "kAXErrorAPIDisabled"),
            (-25212, "kAXErrorNoValue"),
            (-25213, "kAXErrorParameterizedAttributeUnsupported"),
            (-25214, "kAXErrorNotEnoughPrecision"),
        ] {
            assert_eq!(ax_error_name(code), name, "code {code}");
        }
        // Unknown codes surface numerically, never guessed.
        assert_eq!(ax_error_name(99999), "AXError 99999");
        assert_eq!(ax_error_name(-25999), "AXError -25999");
    }

    #[test]
    fn fallback_trigger_is_exactly_the_service_failure() {
        // The exactly observed host failures trigger; every other outcome
        // never does (success, window-leg failures, timeout legs,
        // malformed/downcast, permission, unknown text). Diagnostic-only.
        assert!(super::preimage_fallback_trigger(
            "AXFocusedApplication unreadable: kAXErrorCannotComplete"
        ));
        assert!(super::preimage_fallback_trigger(
            "system-wide AX element unavailable"
        ));
        assert!(!super::preimage_fallback_trigger(
            "AXFocusedWindow unreadable: kAXErrorCannotComplete"
        ));
        assert!(!super::preimage_fallback_trigger(
            "AXFocusedWindow join: _AXUIElementGetWindow status -25204"
        ));
        assert!(!super::preimage_fallback_trigger(
            "system-wide AX messaging timeout unset: kAXErrorFailure"
        ));
        assert!(!super::preimage_fallback_trigger(
            "focused application AX messaging timeout unset: kAXErrorFailure"
        ));
        assert!(!super::preimage_fallback_trigger(
            "AXFocusedApplication is not an AXUIElement"
        ));
        assert!(!super::preimage_fallback_trigger(
            "AXFocusedApplication unreadable: kAXErrorFailure"
        ));
        assert!(!super::preimage_fallback_trigger(
            "AXFocusedApplication unreadable: kAXErrorIllegalArgument"
        ));
        assert!(!super::preimage_fallback_trigger(
            "AXFocusedApplication unreadable: kAXErrorInvalidUIElement"
        ));
        assert!(!super::preimage_fallback_trigger(
            "AXFocusedApplication unreadable: kAXErrorNoValue"
        ));
        assert!(!super::preimage_fallback_trigger(
            "AXFocusedApplication unreadable: kAXErrorNotImplemented"
        ));
        assert!(!super::preimage_fallback_trigger(
            "focused application pid unreadable: kAXErrorCannotComplete"
        ));
        assert!(!super::preimage_fallback_trigger("kAXErrorSuccess"));
        assert!(!super::preimage_fallback_trigger(""));
    }

    #[test]
    fn frontmost_pair_requires_both_true_and_stable() {
        // Pure instability regression: any unknown/false/disagreement is
        // instability data that refuses, never a proven host claim.
        use super::frontmost_pair_stable as stable;
        assert!(stable(Some(true), Some(true)));
        assert!(!stable(Some(true), Some(false)));
        assert!(!stable(Some(false), Some(true)));
        assert!(!stable(Some(false), Some(false)));
        assert!(!stable(Some(true), None));
        assert!(!stable(None, Some(true)));
        assert!(!stable(None, None));
    }

    #[test]
    fn fallback_agrees_only_on_full_corroboration() {
        use super::preimage_fallback_agrees as agrees;
        // All legs agree, frontmost before+after both true/stable.
        assert!(agrees(
            100,
            Some(100),
            Some(100),
            Some(true),
            Some(true),
            Some(100),
            Some(7),
            true
        ));
        // Reserved PSN refuses.
        assert!(!agrees(
            1,
            Some(1),
            Some(1),
            Some(true),
            Some(true),
            Some(1),
            Some(7),
            true
        ));
        // PSN/workspace disagreement refuses (never fabricated).
        assert!(!agrees(
            100,
            Some(200),
            Some(200),
            Some(true),
            Some(true),
            Some(100),
            Some(7),
            true
        ));
        // Workspace instability mid-read refuses.
        assert!(!agrees(
            100,
            Some(100),
            Some(200),
            Some(true),
            Some(true),
            Some(100),
            Some(7),
            true
        ));
        assert!(!agrees(
            100,
            None,
            Some(100),
            Some(true),
            Some(true),
            Some(100),
            Some(7),
            true
        ));
        // Unknown/false AXFrontmost on either side refuses.
        assert!(!agrees(
            100,
            Some(100),
            Some(100),
            Some(false),
            Some(true),
            Some(100),
            Some(7),
            true
        ));
        assert!(!agrees(
            100,
            Some(100),
            Some(100),
            Some(true),
            Some(false),
            Some(100),
            Some(7),
            true
        ));
        assert!(!agrees(
            100,
            Some(100),
            Some(100),
            Some(true),
            None,
            Some(100),
            Some(7),
            true
        ));
        assert!(!agrees(
            100,
            Some(100),
            Some(100),
            None,
            Some(true),
            Some(100),
            Some(7),
            true
        ));
        // AX identity mismatch refuses.
        assert!(!agrees(
            100,
            Some(100),
            Some(100),
            Some(true),
            Some(true),
            Some(200),
            Some(7),
            true
        ));
        // Missing/zero window refuses (no wid => no restorable focus).
        assert!(!agrees(
            100,
            Some(100),
            Some(100),
            Some(true),
            Some(true),
            Some(100),
            None,
            true
        ));
        assert!(!agrees(
            100,
            Some(100),
            Some(100),
            Some(true),
            Some(true),
            Some(100),
            Some(0),
            true
        ));
        // Lost CG join refuses.
        assert!(!agrees(
            100,
            Some(100),
            Some(100),
            Some(true),
            Some(true),
            Some(100),
            Some(7),
            false
        ));
    }

    #[test]
    fn preimage_route_names_are_stable() {
        assert_eq!(super::PreimageRoute::Systemwide.as_str(), "systemwide");
        assert_eq!(
            super::PreimageRoute::SlpsFrontCorroborated.as_str(),
            "slps-front-corroborated"
        );
        assert_eq!(
            super::PreimageRoute::SlpsFrontDirectFocused.as_str(),
            "slps-front-direct-focused"
        );
        assert_eq!(
            super::PreimageRoute::SlpsFrontDirectMain.as_str(),
            "slps-front-direct-main"
        );
    }

    #[test]
    fn direct_selection_prefers_focused_then_main() {
        // Joined focused leg wins when present and nonzero.
        assert_eq!(
            super::select_direct_window(Some(7), Some(8)),
            (Some(7), "focused")
        );
        assert_eq!(
            super::select_direct_window(Some(7), None),
            (Some(7), "focused")
        );
        // Unavailable/missing focused leg falls back to a usable main leg.
        assert_eq!(
            super::select_direct_window(None, Some(8)),
            (Some(8), "main")
        );
        // Zero WIDs are missing, never selected (either leg).
        assert_eq!(
            super::select_direct_window(Some(0), Some(8)),
            (Some(8), "main")
        );
        assert_eq!(
            super::select_direct_window(Some(0), Some(0)),
            (None, "none")
        );
        assert_eq!(super::select_direct_window(None, Some(0)), (None, "none"));
        // Unknown on both legs selects nothing.
        assert_eq!(super::select_direct_window(None, None), (None, "none"));
    }

    #[test]
    fn selected_agreement_requires_foreground_and_exact_window() {
        // Full selected agreement: SLPS == workspace == want, exact
        // selected WID, CG owned.
        assert!(super::selected_focus_agrees(
            100,
            7,
            Some(100),
            Some(100),
            Some(7),
            true
        ));
        // SLPS/workspace mismatch refuses even with the right window.
        assert!(!super::selected_focus_agrees(
            100,
            7,
            Some(200),
            Some(100),
            Some(7),
            true
        ));
        assert!(!super::selected_focus_agrees(
            100,
            7,
            Some(100),
            Some(200),
            Some(7),
            true
        ));
        // Unknown foreground legs refuse.
        assert!(!super::selected_focus_agrees(
            100,
            7,
            None,
            Some(100),
            Some(7),
            true
        ));
        assert!(!super::selected_focus_agrees(
            100,
            7,
            Some(100),
            None,
            Some(7),
            true
        ));
        // Non-exact window refuses: selected names another WID, is
        // missing, or the target is zero.
        assert!(!super::selected_focus_agrees(
            100,
            7,
            Some(100),
            Some(100),
            Some(8),
            true
        ));
        assert!(!super::selected_focus_agrees(
            100,
            7,
            Some(100),
            Some(100),
            None,
            true
        ));
        assert!(!super::selected_focus_agrees(
            100,
            0,
            Some(100),
            Some(100),
            Some(0),
            true
        ));
        // Lost CG join refuses.
        assert!(!super::selected_focus_agrees(
            100,
            7,
            Some(100),
            Some(100),
            Some(7),
            false
        ));
        // Reserved want PID refuses before any read.
        assert!(!super::selected_focus_agrees(
            1,
            7,
            Some(1),
            Some(1),
            Some(7),
            true
        ));
    }

    #[test]
    fn frame_validation_rejects_degenerate() {
        let bad = AxFrame {
            x: 0.0,
            y: 0.0,
            w: 0.0,
            h: 10.0,
        };
        assert!(!bad.valid_for_set());
        let good = AxFrame {
            x: 10.0,
            y: 10.0,
            w: 100.0,
            h: 100.0,
        };
        assert!(good.valid_for_set());
    }

    #[test]
    fn space_type_mapping_matches_pinned_yabai_ids() {
        // Pinned yabai `src/space.c`: 0=user, 4=fullscreen, 2=system.
        // Unknown ids stay `Other`, never guessed into a known kind.
        assert_eq!(classify_space_type(0), SlsSpaceType::User);
        assert_eq!(classify_space_type(4), SlsSpaceType::Fullscreen);
        assert_eq!(classify_space_type(2), SlsSpaceType::System);
        assert_eq!(classify_space_type(7), SlsSpaceType::Other(7));
        assert_eq!(classify_space_type(-1), SlsSpaceType::Other(-1));
    }

    // Producer-shaped synthetic Mach-O fixtures for the bridged-dispatcher
    // symtab parser: a `__LINKEDIT` segment command plus an `LC_SYMTAB`
    // command (yabai `src/misc/macho_dlsym.h` walk order), then one `nlist_64`
    // table plus string table. Malformed variants must fail closed (`None`).

    fn fixture_segment_linkedit(vmaddr: u64, fileoff: u64, filesize: u64) -> Vec<u8> {
        let mut cmd = Vec::new();
        cmd.extend_from_slice(&0x19u32.to_le_bytes());
        cmd.extend_from_slice(&72u32.to_le_bytes());
        let mut segname = [0u8; 16];
        segname[..10].copy_from_slice(b"__LINKEDIT");
        cmd.extend_from_slice(&segname);
        cmd.extend_from_slice(&vmaddr.to_le_bytes());
        cmd.extend_from_slice(&filesize.to_le_bytes());
        cmd.extend_from_slice(&fileoff.to_le_bytes());
        cmd.extend_from_slice(&filesize.to_le_bytes());
        cmd.extend_from_slice(&0i32.to_le_bytes());
        cmd.extend_from_slice(&0i32.to_le_bytes());
        cmd.extend_from_slice(&0u32.to_le_bytes());
        cmd.extend_from_slice(&0u32.to_le_bytes());
        cmd
    }

    fn fixture_symtab(symoff: u32, nsyms: u32, stroff: u32, strsize: u32) -> Vec<u8> {
        let mut cmd = Vec::new();
        cmd.extend_from_slice(&0x2u32.to_le_bytes());
        cmd.extend_from_slice(&24u32.to_le_bytes());
        cmd.extend_from_slice(&symoff.to_le_bytes());
        cmd.extend_from_slice(&nsyms.to_le_bytes());
        cmd.extend_from_slice(&stroff.to_le_bytes());
        cmd.extend_from_slice(&strsize.to_le_bytes());
        cmd
    }

    fn fixture_nlist(strx: u32, value: u64) -> Vec<u8> {
        let mut entry = Vec::new();
        entry.extend_from_slice(&strx.to_le_bytes());
        entry.push(0x0f);
        entry.push(0x01);
        entry.extend_from_slice(&0u16.to_le_bytes());
        entry.extend_from_slice(&value.to_le_bytes());
        entry
    }

    fn fixture_loads_with(sym_bytes: &[u8], str_bytes: &[u8]) -> Vec<u8> {
        let symoff = 96u32;
        let stroff = symoff + sym_bytes.len() as u32;
        let filesize = stroff as u64 + str_bytes.len() as u64;
        let mut loads = fixture_segment_linkedit(0x1_0000, 0x0, filesize);
        loads.extend_from_slice(&fixture_symtab(
            symoff,
            (sym_bytes.len() / 16) as u32,
            stroff,
            str_bytes.len() as u32,
        ));
        loads
    }

    /// Windowed scan over a live fixture string table: the `unsafe` only
    /// borrows the fixture array for the call (same contract as the live
    /// `__LINKEDIT` window).
    fn fixture_scan(sym_bytes: &[u8], str_bytes: &[u8], slide: u64, target: &[u8]) -> Option<u64> {
        // SAFETY: the fixture array outlives the call and `strsize` is its
        // exact length, so the full window stays mapped.
        unsafe {
            super::macho_scan_symtab(
                sym_bytes,
                str_bytes.as_ptr(),
                str_bytes.len() as u64,
                slide,
                target,
            )
        }
    }

    #[test]
    fn bridged_symtab_params_find_linkedit_and_symtab() {
        let loads = fixture_loads_with(&[0u8; 16], b"\0");
        let params = super::macho_symtab_params(&loads, 2).expect("valid fixture parses");
        assert_eq!(
            (
                params.linkedit_vmaddr,
                params.linkedit_vmsize,
                params.linkedit_fileoff
            ),
            (0x1_0000, 113, 0x0)
        );
        assert_eq!((params.symoff, params.nsyms), (96, 1));
        assert_eq!((params.stroff, params.strsize), (112, 1));
    }

    #[test]
    fn bridged_symtab_params_contain_tables_in_linkedit() {
        // Symbol table escaping the `__LINKEDIT` file range fails closed.
        let mut escaping_sym = fixture_segment_linkedit(0x1_0000, 0, 100);
        escaping_sym.extend_from_slice(&fixture_symtab(96, 1, 112, 1));
        assert_eq!(super::macho_symtab_params(&escaping_sym, 2), None);
        // String table escaping the `__LINKEDIT` file range fails closed.
        let mut escaping_str = fixture_segment_linkedit(0x1_0000, 0, 112);
        escaping_str.extend_from_slice(&fixture_symtab(96, 1, 112, 1));
        assert_eq!(super::macho_symtab_params(&escaping_str, 2), None);
        // No absolute string-table size cap: a large but contained table
        // parses (loaded framework string tables can be hundreds of
        // megabytes; the scan never materializes them).
        let mut big = fixture_segment_linkedit(0x1_0000, 0, u64::from(u32::MAX));
        big.extend_from_slice(&fixture_symtab(96, 1, 112, u32::MAX - 112));
        assert!(super::macho_symtab_params(&big, 2).is_some());
    }

    #[test]
    fn bridged_scan_finds_exact_mangled_symbol() {
        let target = super::BRIDGED_DISPATCHER_SYMBOL;
        let mut str_bytes = vec![0u8];
        let target_off = str_bytes.len() as u32;
        str_bytes.extend_from_slice(target);
        str_bytes.push(0);
        let other_off = str_bytes.len() as u32;
        str_bytes.extend_from_slice(b"other\0");
        let mut sym_bytes = fixture_nlist(other_off, 0x3000);
        sym_bytes.extend_from_slice(&fixture_nlist(target_off, 0x1234));
        let addr = fixture_scan(&sym_bytes, &str_bytes, 0x1_0000, target).expect("exact hit");
        assert_eq!(addr, 0x1_1234);
    }

    #[test]
    fn bridged_scan_rejects_unmangled_and_prefix_names() {
        // The old `dlsym` probe name (unmangled) and any near-miss must never
        // match the mangled entry: the false negative is corrected by the
        // exact-name scan, never by fuzzy matching.
        let target = super::BRIDGED_DISPATCHER_SYMBOL;
        let mut str_bytes = vec![0u8];
        str_bytes.extend_from_slice(target);
        str_bytes.push(0);
        let sym_bytes = fixture_nlist(1, 0x1234);
        assert_eq!(
            fixture_scan(
                &sym_bytes,
                &str_bytes,
                0,
                b"SLSPerformAsynchronousBridgedWindowManagementOperation"
            ),
            None
        );
        let mut prefixed = target.to_vec();
        prefixed.push(b'X');
        assert_eq!(fixture_scan(&sym_bytes, &str_bytes, 0, &prefixed), None);
        let truncated = &target[..target.len() - 1];
        assert_eq!(fixture_scan(&sym_bytes, &str_bytes, 0, truncated), None);
    }

    #[test]
    fn bridged_parser_fails_closed_on_malformed_metadata() {
        let target = super::BRIDGED_DISPATCHER_SYMBOL;
        // Bad magic.
        let mut bad_magic = [0u8; 32];
        bad_magic[0] = 0xce;
        assert_eq!(super::macho_header_view(&bad_magic), None);
        // Short prefix.
        assert_eq!(super::macho_header_view(&[0u8; 31]), None);
        // Over-cap command counts.
        assert_eq!(
            super::macho_symtab_params(&[0u8; 64], super::MACHO_MAX_NCMDS + 1),
            None
        );
        // Truncated load command.
        let loads = fixture_loads_with(&[0u8; 16], b"\0");
        assert_eq!(
            super::macho_symtab_params(&loads[..loads.len() - 1], 2),
            None
        );
        // Short cmdsize.
        let mut short_cmd = vec![0x19u8, 0, 0, 0, 7, 0, 0, 0];
        short_cmd.extend_from_slice(&[0u8; 8]);
        assert_eq!(super::macho_symtab_params(&short_cmd, 1), None);
        // Missing symtab command (segment only).
        assert_eq!(
            super::macho_symtab_params(&fixture_segment_linkedit(0x1_0000, 0, 512), 1),
            None
        );
        // Out-of-range strx fails the whole scan closed.
        let mut sym_bytes = fixture_nlist(99, 0x1234);
        sym_bytes.extend_from_slice(&[0u8; 16]);
        assert_eq!(fixture_scan(&sym_bytes, b"\0", 0, target), None);
        // Ragged symbol table.
        assert_eq!(fixture_scan(&[0u8; 17], b"\0", 0, target), None);
        // Zero result address refused.
        let sym_zero = fixture_nlist(1, 0);
        let mut str_zero = vec![0u8];
        str_zero.extend_from_slice(target);
        str_zero.push(0);
        assert_eq!(fixture_scan(&sym_zero, &str_zero, 0, target), None);
        // Empty or NUL-bearing target refused.
        assert_eq!(fixture_scan(&sym_zero, &str_zero, 0, b""), None);
        assert_eq!(fixture_scan(&sym_zero, &str_zero, 0, b"a\0b"), None);
        // Slide overflow refused.
        let sym_overflow = fixture_nlist(1, 1);
        assert_eq!(
            fixture_scan(&sym_overflow, &str_zero, u64::MAX, target),
            None
        );
    }

    #[test]
    fn bridged_availability_is_conjunction_of_all_three_legs() {
        // `available` must never claim more than every leg resolves:
        // dispatcher symbol, operation class, and pinned init selector.
        let a = super::sls_bridged_availability();
        assert_eq!(
            a.available,
            a.fn_present && a.class_present && a.selector_present
        );
    }

    #[test]
    fn bridged_dispatch_refuses_empty_window_list_before_any_touch() {
        // The bounds gate fires before dispatcher/class/selector resolution
        // on every platform: no allocation, no dispatch, no live effect.
        assert!(super::sls_move_windows_bridged(1, &[]).is_err());
    }

    #[test]
    fn sls_probe_never_panics() {
        let _ = sls_connection_available();
        let _ = sls_main_connection_id();
        let _ = sls_space_type(1);
        let _ = sls_display_rows();
        let _ = cg_display_uuid(1);
        let _ = ns_separate_spaces();
    }

    #[test]
    fn cg_relative_order_is_global_across_pids() {
        // Cross-process verdict: the carrier (controller PID) and the target
        // (helper PID) compare by GLOBAL front-to-back index only. No owner
        // filtering exists: a same-app subsequence verdict cannot evidence
        // foreign-window ordering, so none is offered.
        let window = |wid: u32, pid: u32| CgWindow {
            wid,
            pid,
            layer: 0,
            onscreen: true,
            bounds: CgBounds {
                x: 0.0,
                y: 0.0,
                w: 1.0,
                h: 1.0,
            },
            title: None,
        };
        let controller = 4242;
        let helper = 4243;
        let foreign = 9999;
        // Carrier globally before the target despite foreign windows between
        // the pair: above.
        let list = vec![
            window(100, foreign),
            window(9, controller),
            window(101, foreign),
            window(102, foreign),
            window(7, helper),
        ];
        let (above, gc, gt) = cg_carrier_above_target(&list, 9, 7);
        assert!(above);
        assert_eq!((gc, gt), (1, 4));
        // Target globally before the carrier (helper foregrounded past the
        // carrier): not above, even though each PID's own subsequence is
        // trivially ordered.
        let list = vec![
            window(100, foreign),
            window(7, helper),
            window(101, foreign),
            window(102, foreign),
            window(103, foreign),
            window(104, foreign),
            window(105, foreign),
            window(106, foreign),
            window(9, controller),
        ];
        let (above, gc, gt) = cg_carrier_above_target(&list, 9, 7);
        assert!(!above);
        assert_eq!((gc, gt), (8, 1));
        // Missing carrier, missing target, and empty list fail closed.
        assert!(!cg_carrier_above_target(&[window(7, helper)], 9, 7).0);
        assert!(!cg_carrier_above_target(&[window(9, controller)], 9, 7).0);
        assert!(!cg_carrier_above_target(&[], 9, 7).0);
        // Non-positive window numbers never match.
        assert!(!cg_carrier_above_target(&list, -1, 7).0);
    }

    #[test]
    fn display_change_flag_coalesces_and_takes() {
        // Pure atomic semantics, all platforms: bursts collapse into one
        // dirty generation; take clears it.
        let flag = DisplayChangeFlag::new();
        assert!(!flag.take_changed());
        flag.mark_changed();
        flag.mark_changed();
        assert!(flag.take_changed());
        assert!(!flag.take_changed());
        // Cloned flags share the generation (controller handoff shape).
        let shared = flag.clone();
        shared.mark_changed();
        assert!(flag.take_changed());
    }
    #[cfg(target_os = "macos")]
    #[test]
    fn controller_notification_guard_registers_and_delivers_local_launch() {
        // Native registration without real effects and without any real
        // lock: the production install fails closed off the main thread;
        // the test install registers on the real centers, and one
        // process-local synthetic launch post (never a distributed
        // screen-lock name, which would broadcast system-wide) delivers
        // to the discovery take.
        if objc2::MainThreadMarker::new().is_none() {
            assert!(
                install_controller_notification_guard(&MainWakeSignal::detached()).is_err(),
                "production install requires the main thread"
            );
        }
        let (_guard, state) = super::macos::install_controller_notification_guard_for_test(
            &MainWakeSignal::detached(),
        )
        .expect("test install registers without a desktop");
        // Drain anything a parallel test may have posted process-locally.
        let _ = state.take_host_gate();
        let _ = state.take_discovery();
        assert_eq!(state.session_hint(), None);
        {
            use objc2_app_kit::{NSWorkspace, NSWorkspaceDidLaunchApplicationNotification};
            // SAFETY: process-local synthetic post with a nil object on
            // the workspace center only (never a distributed name, which
            // would broadcast system-wide); delivers to the observer
            // registered above and nothing else.
            unsafe {
                NSWorkspace::sharedWorkspace()
                    .notificationCenter()
                    .postNotificationName_object(NSWorkspaceDidLaunchApplicationNotification, None);
            }
        }
        assert!(
            state.take_discovery(),
            "registered observer delivers the local launch post"
        );
        assert!(!state.take_host_gate());
    }

    #[test]
    fn keyboard_layout_glyph_accepts_only_single_ascii_alphanumeric() {
        // Exactly one ASCII letter/digit qualifies, in either casing;
        // punctuation and everything else do not.
        assert_eq!(keyboard_layout_glyph(&[u16::from(b'a')]), Some(b'a'));
        assert_eq!(keyboard_layout_glyph(&[u16::from(b'A')]), Some(b'A'));
        assert_eq!(keyboard_layout_glyph(&[u16::from(b'7')]), Some(b'7'));
        assert_eq!(keyboard_layout_glyph(&[u16::from(b'!')]), None);
        assert_eq!(keyboard_layout_glyph(&[u16::from(b' ')]), None);
        assert_eq!(keyboard_layout_glyph(&[u16::from(b';')]), None);
        assert_eq!(keyboard_layout_glyph(&[u16::from(b'/')]), None);
        // Empty output, multi-character output (incl. a combining
        // sequence), surrogate pairs, and non-ASCII glyphs never qualify.
        assert_eq!(keyboard_layout_glyph(&[]), None);
        assert_eq!(
            keyboard_layout_glyph(&[u16::from(b'a'), u16::from(b'b')]),
            None
        );
        assert_eq!(keyboard_layout_glyph(&[0x0065, 0x0301]), None);
        assert_eq!(keyboard_layout_glyph(&[0xd83d, 0xde00]), None);
        assert_eq!(keyboard_layout_glyph(&[0x00e9]), None);
    }

    #[test]
    fn keyboard_layout_table_without_ascii_letter_is_rejected() {
        // Non-Latin 'uchr' outcome: no ASCII letters (digits may
        // remain), so the current-layout route is rejected for the
        // ASCII-capable fallback instead of resolving against US ANSI.
        assert!(!keyboard_layout_table_has_ascii_letter(&[None; 128]));
        let mut digit_only = [None; 128];
        digit_only[0x12] = Some(b'1');
        assert!(!keyboard_layout_table_has_ascii_letter(&digit_only));
        let mut latin = [None; 128];
        latin[0x04] = Some(b'h');
        assert!(keyboard_layout_table_has_ascii_letter(&latin));
    }

    #[test]
    fn keyboard_layout_change_state_coalesces_and_pokes_wake() {
        // Sticky protocol: marks coalesce into one take, every mark
        // pokes the shared wake exactly once, clones share both.
        let wake = MainWakeSignal::detached();
        let state = KeyboardLayoutChangeState::with_wake(wake.clone());
        assert!(!state.take_changed());
        state.mark_changed();
        state.mark_changed();
        state.mark_changed();
        assert!(state.take_changed());
        assert!(!state.take_changed());
        assert_eq!(wake.generation(), 3);
        let shared = state.clone();
        shared.mark_changed();
        assert!(state.take_changed());
        assert_eq!(wake.generation(), 4);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn keyboard_layout_change_guard_requires_main_thread() {
        // Install fails closed off the main thread (test threads are
        // never main); nothing is posted (the name broadcasts
        // system-wide).
        if objc2::MainThreadMarker::new().is_none() {
            let state = KeyboardLayoutChangeState::with_wake(MainWakeSignal::detached());
            assert!(
                install_keyboard_layout_change_guard(&state).is_err(),
                "install requires the main thread"
            );
            assert!(!state.take_changed());
        }
    }

    #[test]
    fn main_wake_signal_generation_coalesces() {
        // Portable protocol: the generation starts at zero, every signal
        // advances it by exactly one, and clones share it (production
        // publisher handoff shape). Bursts coalesce by construction: the
        // waiter compares generations, never counts signals.
        let signal = MainWakeSignal::detached();
        assert_eq!(signal.generation(), 0);
        signal.signal();
        assert_eq!(signal.generation(), 1);
        let shared = signal.clone();
        shared.signal();
        shared.signal();
        assert_eq!(signal.generation(), 3);
    }

    #[test]
    fn main_wake_wait_advances_and_times_out() {
        // Portable wait, causal (no sleeps, no elapsed asserts): a
        // pre-advanced generation returns true without waiting; a signal
        // from another thread — racing before or during the wait — always
        // reports true (the fast path covers before, the notify covers
        // during, so the interleaving needs no control); a wait against an
        // already-reached deadline reports false without blocking. The
        // bounded timeouts below are failure bounds only, never proof of
        // promptness.
        let signal = MainWakeSignal::detached();
        signal.signal();
        assert!(signal.wait_for_advance(0, std::time::Duration::from_secs(5)));
        let waiter = signal.clone();
        let from = signal.generation();
        let driver = std::thread::spawn(move || waiter.signal());
        assert!(signal.wait_for_advance(from, std::time::Duration::from_secs(10)));
        let _ = driver.join();
        assert!(!signal.wait_for_advance(signal.generation(), std::time::Duration::ZERO));
    }

    #[cfg(target_os = "macos")]
    fn test_wake() -> MainRunloopWake {
        // Test threads are never the main thread: install on the calling
        // thread's runloop (pure CF plus the pipe — headless-safe).
        MainRunloopWake::install_for_test().expect("wake installs without a desktop")
    }

    #[cfg(not(target_os = "macos"))]
    fn test_wake() -> MainRunloopWake {
        MainRunloopWake::install().expect("wake installs without a desktop")
    }

    #[test]
    fn main_wake_park_returns_signal_before_wait() {
        // Race closure, signal-before-park half (deterministic, no timing):
        // a signal that lands before the park snapshot never enters the
        // host wait — the park returns Signaled against a far-future
        // deadline (no tick, no deadline advance needed). A quiet park with
        // an already-reached deadline reports TimedOut without blocking.
        let wake = test_wake();
        let signal = wake.signal_handle();
        let seen = wake.generation();
        signal.signal();
        assert_eq!(
            wake.park_until(
                seen,
                std::time::Instant::now() + std::time::Duration::from_secs(30)
            ),
            MainPark::Signaled
        );
        assert_eq!(
            wake.park_until(signal.generation(), std::time::Instant::now()),
            MainPark::TimedOut
        );
    }

    #[test]
    fn main_wake_park_wakes_on_signal_during_wait() {
        // Host round trip, causal (no sleeps, no elapsed asserts): the
        // driver signals immediately from another thread — landing before
        // or during the park — and the park must report Signaled either
        // way (fast path covers before, the self-pipe source covers
        // during, so the interleaving needs no control). The deadline is a
        // failure bound only, never proof of promptness.
        let wake = test_wake();
        let signal = wake.signal_handle();
        let seen = signal.generation();
        let driver = std::thread::spawn(move || signal.signal());
        assert_eq!(
            wake.park_until(
                seen,
                std::time::Instant::now() + std::time::Duration::from_secs(10)
            ),
            MainPark::Signaled
        );
        let _ = driver.join();
        // The burst coalesces: servicing the wake leaves the generation
        // advanced exactly once per signal, so a quiet re-park with a
        // reached deadline reports TimedOut without blocking.
        assert_eq!(
            wake.park_until(wake.generation(), std::time::Instant::now()),
            MainPark::TimedOut
        );
    }

    #[cfg(target_os = "macos")]
    fn test_runloop_wake() -> RunloopWake {
        RunloopWake::install().expect("runloop wake installs without a desktop")
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn runloop_wake_park_returns_signal_before_wait() {
        // Race closure, signal-before-park half (deterministic, no timing):
        // a signal that lands before the park snapshot never enters the
        // host wait; an already-reached deadline reports TimedOut without
        // blocking.
        let wake = test_runloop_wake();
        let signal = wake.signal_handle();
        let seen = signal.generation();
        signal.signal();
        assert_eq!(
            wake.park_until(
                seen,
                std::time::Instant::now() + std::time::Duration::from_secs(30)
            ),
            RunloopPark::Signaled
        );
        assert_eq!(
            wake.park_until(signal.generation(), std::time::Instant::now()),
            RunloopPark::TimedOut
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn runloop_wake_park_wakes_on_signal_during_wait() {
        // Host round trip, causal (no sleeps): the driver signals
        // immediately from another thread — landing before or during the
        // park — and the park must report Signaled either way (fast path
        // covers before, the self-pipe source covers during, so the
        // interleaving needs no control). The deadline is a failure bound
        // only, never proof of promptness.
        let wake = test_runloop_wake();
        let signal = wake.signal_handle();
        let seen = signal.generation();
        let driver = std::thread::spawn(move || signal.signal());
        assert_eq!(
            wake.park_until(
                seen,
                std::time::Instant::now() + std::time::Duration::from_secs(10)
            ),
            RunloopPark::Signaled
        );
        let _ = driver.join();
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn runloop_wake_quiet_park_returns_at_the_deadline() {
        // A quiet park is bounded by the caller's actual deadline: no
        // periodic slice and no early TimedOut. 25 ms is the full slice;
        // the elapsed check is the semantic proof, not timing trivia.
        let wake = test_runloop_wake();
        let started = std::time::Instant::now();
        let deadline = started + std::time::Duration::from_millis(25);
        assert_eq!(
            wake.park_until(wake.generation(), deadline),
            RunloopPark::TimedOut
        );
        assert!(started.elapsed() >= std::time::Duration::from_millis(25));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn runloop_wake_park_returns_when_a_source_is_handled() {
        // A handled native source returns the park before the deadline
        // without reporting a timeout: the second descriptor is independent
        // of the wake generation, mirroring AX observer sources on the Dock
        // owner runloop.
        use objc2_core_foundation::{
            CFFileDescriptor, CFOptionFlags, CFRunLoop, kCFFileDescriptorReadCallBack,
            kCFRunLoopDefaultMode,
        };
        use std::os::unix::io::FromRawFd;

        unsafe extern "C-unwind" fn noop(
            _fd: *mut CFFileDescriptor,
            _flags: CFOptionFlags,
            _info: *mut std::ffi::c_void,
        ) {
        }

        let wake = test_runloop_wake();
        let mut fds = [0 as libc::c_int; 2];
        assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
        // SAFETY: `pipe` succeeded; both entries are fresh owned fds.
        let read_fd = unsafe { OwnedFd::from_raw_fd(fds[0]) };
        let write_fd = unsafe { OwnedFd::from_raw_fd(fds[1]) };
        // SAFETY: maintained wrapper over the borrowed read end
        // (`closeOnInvalidate=false`); no context pointer.
        let fd_ref = unsafe {
            CFFileDescriptor::new(
                None,
                read_fd.as_raw_fd(),
                false,
                Some(noop),
                std::ptr::null(),
            )
        }
        .expect("test descriptor");
        fd_ref.enable_call_backs(kCFFileDescriptorReadCallBack);
        let source =
            CFFileDescriptor::new_run_loop_source(None, Some(&fd_ref), 0).expect("test source");
        let rl = CFRunLoop::current().expect("test thread runloop");
        // SAFETY: extern-static default-mode read; source/runloop live.
        let mode = unsafe { kCFRunLoopDefaultMode };
        rl.add_source(Some(&source), mode);
        let writer = std::thread::spawn(move || {
            let byte = [1u8];
            // SAFETY: writes one byte to the live owned pipe end.
            unsafe {
                libc::write(write_fd.as_raw_fd(), byte.as_ptr().cast(), 1);
            }
        });
        let outcome = wake.park_until(
            wake.generation(),
            std::time::Instant::now() + std::time::Duration::from_secs(10),
        );
        let _ = writer.join();
        rl.remove_source(Some(&source), mode);
        fd_ref.invalidate();
        assert_eq!(outcome, RunloopPark::SourceHandled);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn runloop_wake_external_pump_cannot_deafen_the_park() {
        // Regression for the per-hop ~1 s delay: the loop-top external
        // pump (`pump_runloop_once(0)`, as in the tile main loop before
        // its generation snapshot and sticky takes) services the same
        // runloop OUTSIDE the park and handles the one-shot
        // `CFFileDescriptor` wake source. The callback is empty, so the
        // callback auto-disables and the poke byte stays queued —
        // `service_wake` (re-arm + drain) ran only after an actual
        // park — and the next park slept deaf until its deadline even
        // though a publisher signalled during it.
        //
        // Forced order, causal (no sleeps; the only time witness is
        // "returned strictly before the park bound", an exact
        // event-order fact, never an elapsed-duration threshold):
        // claim signal -> external pump -> claim take -> park entered
        // (runloop observer entry, i.e. past the park's generation
        // check) -> real select-ticket enqueue + signal.
        // The park must return `Signaled` strictly before its bound
        // and the signalled ticket must be pending for service; the
        // legacy deaf park returns only at the bound.
        use objc2_core_foundation::{
            CFRunLoop, CFRunLoopActivity, CFRunLoopObserver, CFRunLoopObserverContext,
            CFRunLoopRunResult, kCFRunLoopDefaultMode,
        };
        use std::sync::atomic::AtomicBool as TestAtomicBool;
        use std::time::Duration;

        unsafe extern "C-unwind" fn parked_observer(
            _observer: *mut CFRunLoopObserver,
            activity: CFRunLoopActivity,
            info: *mut std::ffi::c_void,
        ) {
            if (activity == CFRunLoopActivity::Entry
                || activity == CFRunLoopActivity::BeforeWaiting)
                && !info.is_null()
            {
                // SAFETY: `info` is the test's `Arc<AtomicBool>` payload,
                // kept alive and unmoved on this thread until the
                // observer is removed below; the callback only stores.
                unsafe {
                    (*(info as *const TestAtomicBool)).store(true, Ordering::SeqCst);
                }
            }
        }

        let wake = test_runloop_wake();
        let signal = wake.signal_handle();
        let channel = crate::select_main_request::SelectMainRequestChannel::new(signal.clone());

        // Observer on the default mode: sets `entered` only once the
        // park's runloop has entered — after its generation check.
        let entered = Arc::new(TestAtomicBool::new(false));
        let release = Arc::new(TestAtomicBool::new(false));
        let rl = CFRunLoop::current().expect("test thread runloop");
        // SAFETY: extern-static default-mode read (same pattern as the
        // descriptor source test above).
        let mode = unsafe { kCFRunLoopDefaultMode };
        let mut context = CFRunLoopObserverContext {
            version: 0,
            info: Arc::as_ptr(&entered).cast_mut().cast::<std::ffi::c_void>(),
            retain: None,
            release: None,
            copyDescription: None,
        };
        // SAFETY: the callback stores only through `info` into the live
        // `entered` payload, which outlives the observer (removed
        // below before the Arc drops); no retain/release hooks, so the
        // test owns the payload lifetime.
        let observer = unsafe {
            CFRunLoopObserver::new(
                None,
                (CFRunLoopActivity::Entry | CFRunLoopActivity::BeforeWaiting).bits(),
                true,
                0,
                Some(parked_observer),
                &mut context,
            )
        }
        .expect("test observer");
        rl.add_observer(Some(&observer), mode);

        // Claim first: sticky flag set, then signal (publisher protocol).
        let claim_pending = TestAtomicBool::new(false);
        claim_pending.store(true, Ordering::SeqCst);
        signal.signal();
        // External pump in the tile loop-top shape (production:
        // zero-time `pump_runloop_once(0)` servicing an already-ready
        // source). Descriptor readiness can queue asynchronously, so a
        // bounded run forces it and asserts the precondition exactly:
        // the sole wake source is handled outside any park.
        let pumped = CFRunLoop::run_in_mode(mode, 5.0, true);
        assert_eq!(
            pumped,
            CFRunLoopRunResult::HandledSource,
            "external pump must handle the wake source outside the park"
        );
        // Loop-top snapshot after the pump, then the claim take.
        let seen = signal.generation();
        assert!(
            claim_pending.swap(false, Ordering::SeqCst),
            "claim taken after the pump"
        );

        // The pump phase may already have fired the entry observer;
        // reset so only the park's own entry releases the publisher.
        // `release` is the escape hatch set after the park returns, so
        // the publisher can never spin forever if a broken park never
        // reaches its runloop wait.
        entered.store(false, Ordering::SeqCst);
        let publisher = {
            let channel = channel.clone();
            let entered = Arc::clone(&entered);
            let release = Arc::clone(&release);
            std::thread::spawn(move || {
                while !entered.load(Ordering::SeqCst) && !release.load(Ordering::SeqCst) {
                    std::thread::yield_now();
                }
                // Enqueue second, through the real channel (slot publish
                // first, wake signal second), only once the park is
                // inside the runloop.
                let latch = SpaceSelectLatch::detached();
                let cancel = Arc::new(TestAtomicBool::new(false));
                channel.request(
                    crate::select_main_request::SelectMainRequestKind::Frontmost,
                    crate::select_main_request::SelectMainRequestScope::Normal,
                    &latch,
                    &cancel,
                    std::time::Instant::now() + Duration::from_secs(10),
                )
            })
        };
        let bound = std::time::Instant::now() + Duration::from_secs(2);
        // Park like the production loop: a handled source without a
        // signal re-parks against the same bound; only the publisher's
        // signal (or the bound) ends the wait.
        let mut outcome = wake.park_until(seen, bound);
        while outcome == RunloopPark::SourceHandled {
            outcome = wake.park_until(seen, bound);
        }
        let prompt = outcome == RunloopPark::Signaled && std::time::Instant::now() < bound;
        release.store(true, Ordering::SeqCst);
        rl.remove_observer(Some(&observer), mode);
        drop(observer);
        // Service or release deterministically either way so the
        // publisher always terminates (on the legacy deaf path the
        // ticket is still pending after the bound, so service succeeds
        // and only the promptness witness fails).
        let serviced = if channel.has_pending() {
            channel.service(|kind| {
                assert_eq!(
                    kind,
                    crate::select_main_request::SelectMainRequestKind::Frontmost
                );
                crate::select_main_request::SelectMainResponse::Frontmost(None)
            })
        } else {
            channel.close();
            None
        };
        let reply = publisher.join().expect("publisher");
        assert!(
            prompt,
            "second signal during the park must wake it before the bound, \
             not leave it deaf until the bound (outcome: {outcome:?})"
        );
        assert_eq!(
            serviced,
            Some(crate::select_main_request::SelectMainServiceOutcome::Serviced)
        );
        assert_eq!(
            reply,
            Ok(crate::select_main_request::SelectMainResponse::Frontmost(
                None
            ))
        );
    }

    #[test]
    fn attached_latch_late_attach_pokes_only_pending_state() {
        // Space delivery alone must not poke the unrelated Dock wait.
        // Cancellation retained before attach does poke it.
        let fresh = SpaceSelectLatch::detached();
        fresh.notify();
        let fresh_wake = MainWakeSignal::detached();
        let fresh_seen = fresh_wake.generation();
        fresh.attach_cancel_wake(fresh_wake.clone());
        assert_eq!(
            fresh_wake.generation(),
            fresh_seen,
            "fresh attach does not poke"
        );

        let pending = SpaceSelectLatch::detached();
        pending.cancel();
        let late_wake = MainWakeSignal::detached();
        let late_seen = late_wake.generation();
        pending.attach_cancel_wake(late_wake.clone());
        assert_ne!(
            late_wake.generation(),
            late_seen,
            "pending state pokes on late attach"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn attached_latch_cancel_pokes_runloop_park() {
        // The job cancellation path is a latch cancel: the sticky
        // cancellation bit is set first, then the attached wake pokes the
        // parked runloop, so the wait returns without the deadline. The
        // generation stays untouched (never a fake Space notification).
        let wake = test_runloop_wake();
        let latch = SpaceSelectLatch::detached();
        latch.attach_cancel_wake(wake.signal_handle());
        let from = latch.generation();
        let seen = wake.generation();
        let driver = {
            let latch = latch.clone();
            std::thread::spawn(move || latch.cancel())
        };
        assert_eq!(
            wake.park_until(
                seen,
                std::time::Instant::now() + std::time::Duration::from_secs(10)
            ),
            RunloopPark::Signaled
        );
        let _ = driver.join();
        assert!(latch.cancelled());
        assert_eq!(latch.generation(), from, "cancel fakes no notification");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn display_guard_install_requires_main_thread() {
        // Test threads are never the main thread: install must fail closed
        // here without touching notification state. (If this ever ran on the
        // main thread, install would be a harmless read-only observer.)
        if objc2::MainThreadMarker::new().is_none() {
            assert!(install_display_change_guard(&MainWakeSignal::detached()).is_err());
        }
        // Off-main display reads fail closed too.
        assert!(ns_display_snapshot().is_err());
        assert!(ns_separate_spaces().is_none());
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn stub_fails_before_native_methods() {
        // Off-macOS stub: discovery is empty and element construction fails
        // fast, so owned gates refuse before any native AX path is reached.
        assert!(running_apps().is_empty());
        assert!(bundle_id_for_pid(4242).is_none());
        assert!(AxElement::application(4242).is_none());
        assert!(AxElement::system_wide().is_none());
        assert!(ax_is_process_trusted().is_none());
        assert!(sls_display_spaces().is_err());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn ax_elements_equal_is_exact_subject_identity() {
        // Headless-safe: application-element joins need no window, no
        // consent, no focus. Two separate joins of the SAME live subject
        // (own process) must compare equal — the anchor fence depends on
        // cross-join value equality, not pointer identity — while joins of
        // different subjects (own pid vs a reserved pid) must not.
        let own = std::process::id() as i32;
        let first = AxElement::application(own).expect("own application element joins");
        let second = AxElement::application(own).expect("own application element re-joins");
        assert!(ax_elements_equal(&first, &first));
        assert!(
            ax_elements_equal(&first, &second),
            "two joins of the same live subject must compare equal"
        );
        let other = AxElement::application(1).expect("reserved-pid element joins");
        assert!(!ax_elements_equal(&first, &other));
    }

    #[test]
    fn post_event_preflight_never_prompts_or_posts() {
        // Read-only preflight: returns the observed state or unknown, never
        // requests access and never posts an event. Calling it twice must
        // agree (no side effects).
        let first = cg_post_event_access_known();
        let second = cg_post_event_access_known();
        assert_eq!(first, second);
    }

    #[test]
    fn session_lock_verdict_needs_all_legs() {
        use ScreenLockRead::{Absent, Locked, Malformed, Unlocked as MarkerUnlocked};
        // Both documented legs true with the marker absent or unlocked: the
        // ordinary unlocked desktop.
        for screen in [Absent, MarkerUnlocked] {
            assert_eq!(
                lock_from_session_legs(Some(true), Some(true), screen),
                SessionLock::Unlocked
            );
        }
        assert!(
            SessionState {
                login_done: Some(true),
                on_console: Some(true),
                screen_lock: Absent,
                lock: SessionLock::Unlocked,
            }
            .unlocked()
        );
        // A locked screen marker is locked even under healthy documented
        // legs (screen-lock proof is the strongest leg).
        for legs in [
            (Some(true), Some(true)),
            (Some(true), None),
            (None, None),
            (Some(false), Some(false)),
        ] {
            assert_eq!(
                lock_from_session_legs(legs.0, legs.1, Locked),
                SessionLock::Locked
            );
        }
        // Any false documented leg: locked, never unlocked.
        for legs in [
            (Some(false), Some(true)),
            (Some(true), Some(false)),
            (Some(false), Some(false)),
            (Some(false), None),
            (None, Some(false)),
        ] {
            assert_eq!(
                lock_from_session_legs(legs.0, legs.1, Absent),
                SessionLock::Locked
            );
        }
        // A malformed marker is unknown even under healthy legs (fail
        // closed, never guessed).
        assert_eq!(
            lock_from_session_legs(Some(true), Some(true), Malformed),
            SessionLock::Unknown
        );
        // Any unreadable documented leg with no locked marker: unknown.
        for legs in [(None, None), (None, Some(true)), (Some(true), None)] {
            for screen in [Absent, MarkerUnlocked] {
                assert_eq!(
                    lock_from_session_legs(legs.0, legs.1, screen),
                    SessionLock::Unknown
                );
            }
        }
        assert!(!SessionState::unknown().unlocked());
        // Absence and malformation stay distinct on the raw leg.
        assert_ne!(Absent, Malformed);
    }

    #[test]
    fn session_state_read_is_repeatable() {
        // Read-only C call with no side effects: two reads agree. Off
        // platform this pins the fail-closed stub (`Unknown`).
        let first = session_state();
        let second = session_state();
        assert_eq!(first, second);
        #[cfg(not(target_os = "macos"))]
        assert_eq!(first.lock, SessionLock::Unknown);
    }

    #[test]
    fn audit_self_is_repeatable_own_process_only() {
        // Own-process getaudit_addr(2) read: two reads agree. Off
        // platform this pins the fail-closed stub error.
        #[cfg(target_os = "macos")]
        {
            let first = audit_self();
            let second = audit_self();
            assert_eq!(first, second);
        }
        #[cfg(not(target_os = "macos"))]
        assert!(audit_self().is_err());
    }

    #[test]
    fn launch_ref_bits_keeps_exact_finite_value() {
        // Exactness: a finite `timeIntervalSinceReferenceDate` value
        // round-trips bit-for-bit; no string formatting is involved.
        for secs in [0.0, 1.5, -123.456, 789_123.125] {
            let bits = launch_ref_bits_from_secs(secs);
            assert_eq!(bits, Some(secs.to_bits()));
            assert_eq!(bits.map(f64::from_bits), Some(secs));
        }
    }

    #[test]
    fn launch_ref_bits_rejects_non_finite_sentinels() {
        // Fail-closed sentinels: NaN/inf (never expected from NSDate)
        // map to None, exactly like an unreadable date.
        assert_eq!(launch_ref_bits_from_secs(f64::NAN), None);
        assert_eq!(launch_ref_bits_from_secs(f64::INFINITY), None);
        assert_eq!(launch_ref_bits_from_secs(f64::NEG_INFINITY), None);
    }

    #[test]
    fn host_ticks_to_ns_converts_scales_and_fails_closed() {
        // Pure conversion on every platform: identity and real-world
        // Apple-Silicon (125/3) scales convert exactly; a zero
        // denominator and a u64 overflow refuse as None, never a wrap.
        assert_eq!(host_ticks_to_ns(0, 125, 3), Some(0));
        assert_eq!(host_ticks_to_ns(3, 125, 3), Some(125));
        assert_eq!(host_ticks_to_ns(1_000_000, 1, 1), Some(1_000_000));
        assert_eq!(host_ticks_to_ns(1, 1, 1_000), Some(0));
        assert_eq!(host_ticks_to_ns(100, 1, 0), None);
        assert_eq!(host_ticks_to_ns(u64::MAX, u64::MAX as u32 - 1, 1), None);
    }

    #[test]
    fn ns_app_identity_refuses_reserved_pids_without_live_read() {
        // No live lookup, no session assumption: reserved pids return
        // the all-None identity (including the new bits field) on
        // every platform.
        for pid in [0, 1] {
            let identity = ns_app_identity_for_pid(pid);
            assert_eq!(identity.bundle, None);
            assert_eq!(identity.launch_date, None);
            assert_eq!(identity.launch_ref_bits, None);
            assert_eq!(identity.exe, None);
        }
    }

    #[test]
    fn ns_app_identity_bits_field_serde_round_trips() {
        // Additive `Eq` field: serializes and deserializes exactly;
        // bit pattern survives the JSON integer hop losslessly.
        let identity = NsAppIdentity {
            bundle: Some("com.example.app".to_owned()),
            launch_date: Some("debug-string-preserved".to_owned()),
            launch_ref_bits: launch_ref_bits_from_secs(123.456),
            exe: Some("/Applications/Example.app/Contents/MacOS/Example".to_owned()),
        };
        let value = serde_json::to_value(&identity).expect("identity serializes");
        assert_eq!(
            value.get("launch_ref_bits"),
            Some(&serde_json::Value::from(123.456f64.to_bits())),
            "bits ride as an exact JSON integer"
        );
        let parsed: NsAppIdentity = serde_json::from_value(value).expect("identity deserializes");
        assert_eq!(parsed, identity);
        assert_eq!(parsed.launch_ref_bits.map(f64::from_bits), Some(123.456f64));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn process_start_time_reads_own_pid_stably() {
        // Kernel read on this test process: exact-size buffer fill with
        // echoed PID (helper gates), plausible start shape, and stable
        // across reads for one incarnation.
        let pid = i32::try_from(std::process::id()).expect("own pid fits");
        let first = process_start_time(pid).expect("own process start readable");
        assert!(
            first.0 > 0 && first.1 < 1_000_000,
            "start time shape: {first:?}"
        );
        assert_eq!(
            process_start_time(pid),
            Some(first),
            "start time stable across reads"
        );
        assert_eq!(process_start_time(1), None);
        assert_eq!(process_start_time(0), None);
    }
}
