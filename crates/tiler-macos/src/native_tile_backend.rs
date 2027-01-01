#![forbid(unsafe_code)]

//! Scoped native tile backend: per-app AX owner with pre-effect fences and
//! honest partial-write truth.
//!
//! The [`ScopedAxFactory`] implements [`crate::runtime_backend::AxBackendFactory`]:
//! it binds one launch lifetime per observed PID (bundle plus executable
//! plus `launchDate` — a missing launch date refuses, never falls back) and
//! creates the [`ScopedAxBackend`] that runs on the owning per-app AX
//! thread. The backend reads with
//! [`crate::native_facts::read_app_window_facts_retaining`] (whole-snapshot
//! refusal on the first incomplete leg — an incomplete read never publishes
//! as a complete replacement; the exact retained handles from that same
//! enumeration anchor future captures, never a post-read re-join), publishes live rows with raw
//! nullable facts for every in-scope safely observed window (the core owns
//! classification; the producer never pre-omits accessory/prohibited,
//! nonordinary-layer, or unknown-role shapes — the one exception is a
//! positively read `AXWindow`/`AXUnknown` non-standard auxiliary, which can
//! never be a tile or recognized float member and is therefore never
//! published nor allowed to refuse the snapshot), attaches per-window Space
//! membership, and actuates through fenced setters. Observer notifications
//! trigger rereads (same [`crate::ffi::Phase1Observer`] shape as the Phase 1
//! backend).
//!
//! Safety contract (every AX setter and every focus dispatch):
//! 1. Revalidate the bound [`crate::scope::ProcessIdentity`] (bundle plus
//!    executable plus launch date: PID reuse cannot authorize a new
//!    process; a missing launch date refuses outright).
//! 2. Revalidate the product selection at the effect boundary (scoped:
//!    Ghostty and the own bundle never authorize, even when listed;
//!    unscoped: both own bundles and exact exclusions never authorize while
//!    Ghostty authorizes as an ordinary candidate; unknown bundles never
//!    authorize in either mode). Direct-spawn probe-target helpers carry no LaunchServices
//!    bundle entry and therefore cannot bind here; the signed bundled helper
//!    (stable helper bundle ID, LaunchServices entry plus launch date) binds
//!    under an explicit helper-bundle scope.
//! 3. Revalidate the CG owner join (`wid` still owned by exactly `pid`).
//! 4. Revalidate exact current-USER membership (`spaces == [current]` and the
//!    current Space reads user type 0): sticky, other-Space, unknown, and
//!    non-user currents refuse with no writes to any Space. Membership is
//!    always read live — never inferred from geometry.
//! 5. Revalidate the current display topology revision: a mid-plan display
//!    or Space change supersedes the batch (stop-fenced, never applied).
//! 6. Recheck fullscreen/minimized/hidden immediately before effects:
//!    minimized, hidden-app, and fullscreen-overlay windows take no geometry
//!    writes (omission, never destruction; no hides, no restyling, no Space
//!    writes, no geometry restoration on stop/crash).
//!
//! TOCTOU cannot be atomic: these are honest narrow checks at each boundary,
//! never a guarantee that races are impossible.
//!
//! Frame order is SIZE→POSITION→SIZE (Silica `SIAccessibilityElement`
//! `setFrame`: "we set the size before and after setting the position
//! because the accessibility APIs are really finicky with setting size"):
//! https://github.com/ianyh/Silica/blob/ebead82a28486e7719b7ed69633ecfed8a4fe2d2/Silica/Sources/SIAccessibilityElement.m
//! Each leg is fenced separately (identity/CG/membership/revision/scope
//! rechecked between legs) and read back separately, so per-leg truth
//! survives: an ordinary AX failure on one leg still attempts the
//! independent remaining legs (a provably redundant setter is skipped
//! without an AX write, on fresh-read evidence), and exactly one bounded
//! readback per leg reports what actually landed. No infinite retry, no
//! fighting loops: a single pass, then the completion (`Applied`, `Failed`,
//! `Timeout`, or the extended `PartialApplied`) tells the worker what
//! actually happened.

#[cfg(target_os = "macos")]
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use serde::{Deserialize, Serialize};

use crate::dev_selection::TileScope;
use crate::ffi::AxFrame;
#[cfg(target_os = "macos")]
use crate::ffi::{AxElement, ax_elements_equal};
use crate::focus_route::FocusRoute;
use crate::native_facts::{NativeAppFacts, NativeReadOutcome};
use crate::runtime_backend::{AxBackend, AxBackendFactory};
use crate::runtime_log::{NativeWriteKind, NativeWriteOutcome, emit_native_window_write};
#[cfg(target_os = "macos")]
use crate::runtime_types::NativeContext;
use crate::runtime_types::{
    AxCompletion, FocusCommand, FrameCommand, ObservedWindow, ScopedBackendSnapshot,
    ScopedWindowMeta,
};
use crate::scope::{AppScope, ProcessIdentity, is_ghostty_bundle};

/// Window show state rechecked immediately before effects.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowShowState {
    pub fullscreen: bool,
    pub minimized: bool,
    pub hidden_app: bool,
}

impl WindowShowState {
    #[must_use]
    pub fn visible_tilable(self) -> bool {
        !self.fullscreen && !self.minimized && !self.hidden_app
    }
}

/// Read-side fences for one scoped effect. All methods are bounded; any
/// `Err` fails the effect with no writes. Reasons carry OS status names or
/// static tokens only — never titles, content, bundle strings, or paths.
pub trait TileGates {
    /// Revalidate the bound process identity (PID reuse fence: exact live
    /// bundle/executable/launch-date equality; anything unreadable refuses).
    fn revalidate_identity(&self) -> Result<(), String>;
    /// Live scope bundle for the owner PID (`None` when unreadable).
    fn scope_bundle(&self) -> Option<String>;
    /// CG owner join: `wid` still owned by exactly `pid`.
    fn cg_owner(&self, pid: u32, wid: u32) -> Result<(), String>;
    /// Live Space membership for `wid` (exact list, empty = unknown).
    fn membership(&self, wid: u32) -> Result<Vec<u64>, String>;
    /// The current user Space homing this operation (re-homed live: the
    /// target display's row must still report it current and user-typed).
    fn current_user_space(&self) -> Result<u64, String>;
    /// Live display topology revision, read from the shared cell on every
    /// call (never a bound snapshot): a topology update mid-plan fences the
    /// very next leg. Cleared cell refuses outright.
    fn topology_revision(&self) -> Result<u64, String>;
    /// Fullscreen/minimized/hidden recheck immediately before effects.
    /// Precondition: called only immediately after a successful
    /// `current_user_space` in the same fence pass (which proved the exact
    /// singleton, current, user-typed Space membership) and after
    /// `cg_owner`. Implementations may consume that proof as their
    /// documented precondition instead of repeating SLS membership/type
    /// reads; they must still re-read the fresh AX show state.
    fn show_state(&self, wid: u32) -> Result<WindowShowState, String>;
    /// Worker-liveness fence rechecked between setter legs: a set worker
    /// stop flag or a superseding desired set withholds the remaining legs
    /// (the in-flight call always finishes). Scripted gates without
    /// lifetimes stay alive.
    fn effect_alive(&self) -> Result<(), String>;
    /// Session-safety fence: the last-known session must be a readable
    /// ordinary unlocked desktop. A loginwindow frontmost (lock screen) or
    /// an unknown/unreadable session denies narrowly — frames and focus
    /// never write the lock screen. Scripted gates model the verdict.
    fn session_safe(&self) -> Result<(), String>;
}

/// Write-side setters for one scoped effect. Size and position are
/// independent legs (applied SIZE→POSITION→SIZE per Silica); focus is the
/// same-owner SLPS/public-seam dispatch.
pub trait AxSetter {
    fn set_position(&mut self, wid: u32, frame: &AxFrame) -> Result<(), String>;
    fn set_size(&mut self, wid: u32, frame: &AxFrame) -> Result<(), String>;
    fn set_focus(&mut self, wid: u32, route: FocusRoute) -> Result<(), String>;
    /// One bounded readback after an attempted leg (`Ok(None)` =
    /// unreadable, never guessed). No retry loops.
    fn readback(&mut self, wid: u32) -> Result<Option<AxFrame>, String>;
}

/// Sequenced SLPS focus legs (yabai `window_manager_focus_window_with_raise`
/// parity: SLPS front plus key-window posts, then `AXRaise` on the exact
/// joined window). Dispatch runs first; a dispatch refusal never reaches the
/// raise leg, and a raise refusal after a sent dispatch reports both — the
/// fronting side effect already happened, so a bare raise reason would hide
/// it. Pure sequencing seam so the order and error precedence stay
/// unit-pinned without live AX.
pub fn slps_focus_sequence(
    dispatch: impl FnOnce() -> Result<(), String>,
    raise: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    dispatch()?;
    raise().map_err(|reason| format!("dispatch sent but {reason}"))
}

/// One leg's outcome in a scoped frame transaction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum LegOutcome {
    Applied,
    Refused(String),
    SkippedSafety(String),
    /// The setter was provably redundant: a fresh read already named the
    /// requested geometry under the product's own truncation-exactness, so
    /// no AX write was issued. Fences and readbacks still ran; the geometry
    /// counts as applied in the completion below.
    SkippedRedundant,
}

/// Actual partial truth for one scoped frame transaction: per-leg outcomes
/// in Silica order (size-first, position, size) plus one bounded readback
/// per attempted leg. `readback` aliases the final leg's readback.
/// Re-observation consumes this; nothing here retries.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PartialWriteReport {
    pub pid: u32,
    pub wid: u32,
    pub size_first: LegOutcome,
    pub position: LegOutcome,
    pub size: LegOutcome,
    pub leg_readbacks: [Option<AxFrame>; 3],
    pub readback: Option<AxFrame>,
    pub readback_unreadable: bool,
}

/// Pure session-safety verdict for one scoped effect: Secure Input active,
/// a loginwindow frontmost (lock screen), an unknown/unreadable frontmost,
/// a locked window-server session, or an unknown session each refuse with a
/// static token. Unknown Secure Input proceeds (existing contract); every
/// other unknown refuses. No titles, no content — IDs and tokens only.
pub fn session_safe_verdict(
    secure_active: Option<bool>,
    frontmost: Option<(u32, Option<String>)>,
    lock: crate::ffi::SessionLock,
) -> Result<(), String> {
    if secure_active == Some(true) {
        return Err("Secure Input active; refusing".to_owned());
    }
    match &frontmost {
        Some((_, bundle))
            if crate::focus::is_loginwindow_bundle(bundle.as_deref().unwrap_or_default()) =>
        {
            return Err("locked session (loginwindow frontmost); refusing".to_owned());
        }
        Some(_) => {}
        None => {
            return Err("session unknown; refusing without a readable unlocked desktop".to_owned());
        }
    }
    match lock {
        crate::ffi::SessionLock::Unlocked => Ok(()),
        crate::ffi::SessionLock::Locked => {
            Err("locked session (window server); refusing".to_owned())
        }
        crate::ffi::SessionLock::Unknown => {
            Err("session unknown; refusing without a readable unlocked desktop".to_owned())
        }
    }
}

/// Shared membership fence for scoped effects: liveness, session safety,
/// identity, scope, CG join, exact current-user membership, and topology
/// revision. Returns the current Space on success. No writes happen inside
/// this function; show state is NOT consulted here (geometry and focus add
/// their own gates below).
fn fence_membership(
    scope: &TileScope,
    identity: &ProcessIdentity,
    gates: &dyn TileGates,
    pid: u32,
    wid: u32,
    expect_revision: u64,
) -> Result<u64, String> {
    if wid == 0 {
        return Err("refusing window id 0".to_owned());
    }
    // Liveness and session safety first: a dead worker or a locked/unknown
    // session refuses before any live read, so teardown and the lock screen
    // never pay for (or observe) AX traffic.
    gates.effect_alive()?;
    gates.session_safe()?;
    gates.revalidate_identity()?;
    // Identity carries the PID binding; the effect target must be the bound
    // process, otherwise this is a stale/foreign command.
    if identity.pid != pid {
        return Err(format!(
            "stale command pid {pid} != bound pid {}; refusing",
            identity.pid
        ));
    }
    let bundle = gates.scope_bundle();
    if !scope.allows_effect(bundle.as_deref()) {
        return Err(match bundle {
            Some(id) if is_ghostty_bundle(&id) => {
                "refusing Ghostty at the effect boundary".to_owned()
            }
            Some(id) if id == crate::BUNDLE_ID => {
                "refusing own bundle at the effect boundary".to_owned()
            }
            Some(id) if TileScope::is_product_bundle(&id) => {
                "refusing own helper bundle at the effect boundary".to_owned()
            }
            Some(_) => "out of scope: refusing write".to_owned(),
            None => "unknown bundle: refusing write".to_owned(),
        });
    }
    gates.cg_owner(pid, wid)?;
    let live_revision = gates.topology_revision()?;
    if live_revision != expect_revision {
        return Err(format!(
            "topology revision drift (want {expect_revision}, live {live_revision}); superseded"
        ));
    }
    let current = gates.current_user_space()?;
    let membership = gates.membership(wid)?;
    if membership.len() != 1 || membership[0] != current {
        return Err("window not exactly on the current user Space; refusing".to_owned());
    }
    Ok(current)
}

/// Fence a scoped frame effect: membership plus the show-state recheck.
/// Minimized, hidden-app, and fullscreen-overlay windows take no geometry
/// writes (omission, never destruction; no hides, no restyling, no Space
/// writes, no geometry restoration on stop/crash).
pub fn fence_scoped_effect(
    scope: &TileScope,
    identity: &ProcessIdentity,
    gates: &dyn TileGates,
    pid: u32,
    wid: u32,
    expect_revision: u64,
) -> Result<u64, String> {
    let current = fence_membership(scope, identity, gates, pid, wid, expect_revision)?;
    // `fence_membership` just proved the exact current user-Space
    // membership and CG join; `show_state` consumes that proof and re-reads
    // only the fresh AX show state (and, for a raw-false candidate, the
    // fresh frame/caption probe).
    let state = gates.show_state(wid)?;
    if state.minimized {
        return Err("minimized: withholding geometry write".to_owned());
    }
    if state.hidden_app {
        return Err("hidden app: withholding geometry write".to_owned());
    }
    if state.fullscreen {
        return Err("fullscreen overlay: withholding geometry write".to_owned());
    }
    Ok(current)
}

/// Apply one scoped frame SIZE→POSITION→SIZE (Silica order) with one bounded
/// readback per leg. An ordinary AX failure on one leg never
/// blocks the independent remaining legs; only a safety fence refusal
/// (identity/CG/membership/revision/scope/show-state, rechecked between
/// every leg) skips what follows. Single pass: no retry, no fighting loops.
/// Per-leg readbacks preserve exactly what landed for re-observation.
///
/// A setter leg is skipped without an AX write only when a fresh
/// in-transaction readback already names the requested geometry under the
/// product's own truncation-exactness (the same predicate the frame-set
/// line reports as `exact`): the position leg when the size-first readback
/// already matches, the final size leg when the position-leg readback
/// already matches. A skip can never hide a mismatch that proof would
/// report. Fences and readbacks still run on skipped legs. The size-first
/// leg always attempts: there is no fresh pre-write read, and threading
/// the worker's cached observation into the backend needs trait or command
/// plumbing beyond this change.
#[allow(clippy::too_many_arguments)]
pub fn apply_scoped_frame(
    scope: &TileScope,
    identity: &ProcessIdentity,
    gates: &dyn TileGates,
    setter: &mut dyn AxSetter,
    pid: u32,
    wid: u32,
    frame: &AxFrame,
    expect_revision: u64,
    started_ms: u64,
) -> (AxCompletion, PartialWriteReport) {
    let transaction_start = std::time::Instant::now();
    let report_of = |size_first, position, size, leg_readbacks: [Option<AxFrame>; 3]| {
        let readback = leg_readbacks[2].or(leg_readbacks[1]).or(leg_readbacks[0]);
        let unreadable = leg_readbacks.iter().all(|r| r.is_none());
        PartialWriteReport {
            pid,
            wid,
            size_first,
            position,
            size,
            leg_readbacks,
            readback,
            readback_unreadable: unreadable,
        }
    };
    if !frame.valid_for_set() {
        // No setter has run: a degenerate request is a pre-call refusal,
        // never attempt evidence (typed, see [`AxCompletion::FencedNoCall`]).
        // Still one write-audit record: the engine planned a frame but no
        // native call could be made.
        emit_native_window_write(
            pid,
            wid,
            NativeWriteKind::Frame,
            NativeWriteOutcome::FencedNoCall,
        );
        let refused = LegOutcome::Refused("degenerate frame".to_owned());
        let report = report_of(
            refused.clone(),
            refused.clone(),
            refused,
            [None, None, None],
        );
        crate::diag_cause::emit_frame_diag(
            pid,
            wid,
            expect_revision,
            crate::diag_cause::ENTRY_DEGENERATE,
            "fenced",
            &report,
        );
        return (
            AxCompletion::FencedNoCall {
                reason: "degenerate frame".to_owned(),
            },
            report,
        );
    }
    if let Err(reason) = fence_scoped_effect(scope, identity, gates, pid, wid, expect_revision) {
        // The entry fence runs before any setter, so this refusal is a
        // pre-call outcome (keep the honest diagnostic token; the typed
        // completion records that no native call happened).
        emit_native_window_write(
            pid,
            wid,
            NativeWriteKind::Frame,
            NativeWriteOutcome::FencedNoCall,
        );
        let completion_token = if reason.contains("timeout") {
            "timeout"
        } else {
            "failed"
        };
        let leg = LegOutcome::Refused(reason.clone());
        let report = report_of(leg.clone(), leg.clone(), leg, [None, None, None]);
        crate::diag_cause::emit_frame_diag(
            pid,
            wid,
            expect_revision,
            crate::diag_cause::ENTRY_FENCE,
            completion_token,
            &report,
        );
        return (AxCompletion::FencedNoCall { reason }, report);
    }
    // Leg 1 (size-first): an ordinary refusal still attempts the rest.
    // Each setter/readback leg clocks one honest instrumented call. A
    // skipped redundant setter issues no AX write and clocks nothing.
    let want_xy = (frame.x as i32, frame.y as i32);
    let want_wh = (frame.w as i32, frame.h as i32);
    let read_xy = |readback: &Option<AxFrame>| readback.map(|f| (f.x as i32, f.y as i32));
    let read_wh = |readback: &Option<AxFrame>| readback.map(|f| (f.w as i32, f.h as i32));
    let size_first = {
        let set_clock = crate::stage_timing::PhaseClock::start();
        let outcome = match setter.set_size(wid, frame) {
            Ok(()) => LegOutcome::Applied,
            Err(reason) => LegOutcome::Refused(reason),
        };
        crate::stage_timing::add_ax_set(set_clock.elapsed(), 1);
        outcome
    };
    let read_clock = crate::stage_timing::PhaseClock::start();
    let readback_0 = setter.readback(wid).ok().flatten();
    crate::stage_timing::add_ax_read(read_clock.elapsed(), 1);
    // Narrow safety recheck before the position leg.
    let position = match fence_scoped_effect(scope, identity, gates, pid, wid, expect_revision) {
        Err(reason) => {
            emit_native_window_write(
                pid,
                wid,
                NativeWriteKind::FramePosition,
                NativeWriteOutcome::FencedNoCall,
            );
            LegOutcome::SkippedSafety(reason)
        }
        Ok(_) if read_xy(&readback_0).is_some_and(|xy| xy == want_xy) => {
            LegOutcome::SkippedRedundant
        }
        Ok(_) => {
            let set_clock = crate::stage_timing::PhaseClock::start();
            let outcome = match setter.set_position(wid, frame) {
                Ok(()) => LegOutcome::Applied,
                Err(reason) => LegOutcome::Refused(reason),
            };
            crate::stage_timing::add_ax_set(set_clock.elapsed(), 1);
            outcome
        }
    };
    let readback_1 = match &position {
        LegOutcome::SkippedSafety(_) => None,
        _ => {
            let read_clock = crate::stage_timing::PhaseClock::start();
            let readback = setter.readback(wid).ok().flatten();
            crate::stage_timing::add_ax_read(read_clock.elapsed(), 1);
            readback
        }
    };
    // Narrow safety recheck before the final size leg.
    let size = match fence_scoped_effect(scope, identity, gates, pid, wid, expect_revision) {
        Err(reason) => {
            emit_native_window_write(
                pid,
                wid,
                NativeWriteKind::FrameSize,
                NativeWriteOutcome::FencedNoCall,
            );
            LegOutcome::SkippedSafety(reason)
        }
        Ok(_) if read_wh(&readback_1).is_some_and(|wh| wh == want_wh) => {
            LegOutcome::SkippedRedundant
        }
        Ok(_) => {
            let set_clock = crate::stage_timing::PhaseClock::start();
            let outcome = match setter.set_size(wid, frame) {
                Ok(()) => LegOutcome::Applied,
                Err(reason) => LegOutcome::Refused(reason),
            };
            crate::stage_timing::add_ax_set(set_clock.elapsed(), 1);
            outcome
        }
    };
    let readback_2 = match &size {
        LegOutcome::SkippedSafety(_) => None,
        _ => {
            let read_clock = crate::stage_timing::PhaseClock::start();
            let readback = setter.readback(wid).ok().flatten();
            crate::stage_timing::add_ax_read(read_clock.elapsed(), 1);
            readback
        }
    };
    let report = report_of(
        size_first.clone(),
        position.clone(),
        size.clone(),
        [readback_0, readback_1, readback_2],
    );
    let readback_xywh = report
        .readback
        .map(|f| (f.x as i32, f.y as i32, f.w as i32, f.h as i32));
    let elapsed_ms = started_ms.saturating_add(
        transaction_start
            .elapsed()
            .as_millis()
            .min(u128::from(u64::MAX)) as u64,
    );
    let leg_settled =
        |leg: &LegOutcome| matches!(leg, LegOutcome::Applied | LegOutcome::SkippedRedundant);
    // A later-leg safety skip always follows the size-first setter (the
    // entry fence already ran above), so a native call did happen: it is
    // ambiguous partial truth with its bounded post-write readback, never
    // the pre-call `FencedNoCall` shape. All legs settled (applied or
    // provably redundant) is the only accepted completion.
    let completion = if leg_settled(&size_first) && leg_settled(&position) && leg_settled(&size) {
        AxCompletion::Applied {
            elapsed_ms,
            readback_xywh,
        }
    } else {
        AxCompletion::PartialApplied {
            elapsed_ms,
            size_first_applied: leg_settled(&size_first),
            position_applied: leg_settled(&position),
            size_applied: leg_settled(&size),
            readback_xywh,
            readback_unreadable: report.readback_unreadable,
        }
    };
    let completion_token = match &completion {
        AxCompletion::Applied { .. } => "applied",
        AxCompletion::PartialApplied { .. } => "partial",
        AxCompletion::Failed { .. } => "failed",
        AxCompletion::FencedNoCall { .. } => "fenced",
        AxCompletion::Timeout { .. } => "timeout",
    };
    crate::diag_cause::emit_frame_diag(
        pid,
        wid,
        expect_revision,
        "none",
        completion_token,
        &report,
    );
    (completion, report)
}

/// Fence a scoped focus dispatch: the full membership fence plus the
/// show-state recheck. Minimized and hidden-app windows take no focus
/// dispatch for any cause (the compositor hides them, so no arrival is
/// verifiable and the fence withholds rather than dispatching blind). A
/// visible fullscreen window dispatches only for a proven
/// `ExplicitCommand` cause: the focus came from a user command, which
/// may still select the target indirectly. All other causes, including
/// a missing cause, refuse fullscreen focus. Unknown/out-of-scope never
/// dispatches.
pub fn fence_scoped_focus(
    scope: &TileScope,
    identity: &ProcessIdentity,
    gates: &dyn TileGates,
    pid: u32,
    wid: u32,
    expect_revision: u64,
    cause: Option<tiler_core::world_report::FocusRequestCause>,
) -> Result<(), String> {
    fence_membership(scope, identity, gates, pid, wid, expect_revision)?;
    let state = gates.show_state(wid)?;
    if state.minimized {
        return Err("minimized: withholding focus dispatch".to_owned());
    }
    if state.hidden_app {
        return Err("hidden app: withholding focus dispatch".to_owned());
    }
    if state.fullscreen
        && cause != Some(tiler_core::world_report::FocusRequestCause::ExplicitCommand)
    {
        return Err("fullscreen overlay: withholding focus dispatch".to_owned());
    }
    Ok(())
}

/// Route classified window IDs into their scoped tile domain for one
/// display. Thin wrapper over [`crate::topology::select_domain`] so the
/// main-thread controller has one safe-API entry:
/// snapshot in, domain out, with per-window exclusion evidence for the
/// current-Space omission rule (other-Space windows are never written).
pub fn route_display_domain(
    snapshot: &crate::topology::TopologySnapshot,
    cg_id: u32,
    memberships: &[crate::topology::WindowMembership],
    space_type: &dyn Fn(u64) -> Option<crate::ffi::SlsSpaceType>,
) -> Result<crate::topology::TileDomain, crate::topology::SelectError> {
    crate::topology::select_domain(snapshot, cg_id, memberships, space_type)
}

/// Bounded reason one live identity triple is refused at backend binding.
/// Tokens are fixed diagnostic vocabulary: no bundle id, executable path,
/// launch token, or free-form error text ever appears in a tally row or the
/// per-failure line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdentityRefusalReason {
    PidOutOfRange,
    OwnProcess,
    GhosttyScoped,
    OwnBundleScoped,
    OwnHelperBundleScoped,
    OutOfScope,
    UnknownBundle,
    MissingExecutable,
    MissingLaunchDate,
    /// Bounded fallback for a [`ProcessIdentity`] bind refusal (the shared
    /// bind predicates are prechecked above, so this is unreachable in the
    /// current validation order; it still never forwards error text).
    BindRefused,
}

impl IdentityRefusalReason {
    /// Every reason in terminal-tally order.
    pub const ALL: [Self; 10] = [
        Self::PidOutOfRange,
        Self::OwnProcess,
        Self::GhosttyScoped,
        Self::OwnBundleScoped,
        Self::OwnHelperBundleScoped,
        Self::OutOfScope,
        Self::UnknownBundle,
        Self::MissingExecutable,
        Self::MissingLaunchDate,
        Self::BindRefused,
    ];

    const fn index(self) -> usize {
        self as usize
    }

    /// Fixed sanitized token for the per-failure line and the terminal
    /// per-reason tally.
    #[must_use]
    pub const fn token(self) -> &'static str {
        match self {
            Self::PidOutOfRange => "pid-out-of-range",
            Self::OwnProcess => "identity-own-process",
            Self::GhosttyScoped => "identity-ghostty",
            Self::OwnBundleScoped => "identity-own-bundle",
            Self::OwnHelperBundleScoped => "identity-helper-bundle",
            Self::OutOfScope => "identity-out-of-scope",
            Self::UnknownBundle => "identity-unknown-bundle",
            Self::MissingExecutable => "identity-no-exe",
            Self::MissingLaunchDate => "identity-no-launch-date",
            Self::BindRefused => "identity-bind-refused",
        }
    }

    /// Legacy free-form message kept only for the string-returning wrapper
    /// (worker readiness carries it unchanged). Never emitted as a
    /// sanitized diagnostic line.
    fn message(self, pid: u32) -> String {
        match self {
            Self::PidOutOfRange => format!("refusing out-of-range pid {pid}"),
            Self::OwnProcess => "refusing own-process identity".to_owned(),
            Self::GhosttyScoped => "refusing Ghostty identity".to_owned(),
            Self::OwnBundleScoped => "refusing own-bundle identity".to_owned(),
            Self::OwnHelperBundleScoped => {
                "refusing own helper-bundle identity (unscoped product run; scoped fixtures list it explicitly)"
                    .to_owned()
            }
            Self::OutOfScope => "out of scope: refusing owner".to_owned(),
            Self::UnknownBundle => "unknown bundle: refusing owner".to_owned(),
            Self::MissingExecutable => "refusing identity without an executable path".to_owned(),
            Self::MissingLaunchDate => {
                "refusing identity without a launch date (no PID-reuse protection)".to_owned()
            }
            Self::BindRefused => "refusing identity bind".to_owned(),
        }
    }

    /// Temporary iff this refusal is one of the independent-read gaps
    /// discovery may replace once: unknown bundle (discovery only
    /// launches with a non-empty bundle, so the worker's absent bundle
    /// is a race), missing executable, or missing launch date. Every
    /// other identity refusal, including out-of-scope, is permanent.
    pub(crate) const fn startup_failure_kind(
        self,
    ) -> crate::runtime_types::WorkerStartupFailureKind {
        use crate::runtime_types::WorkerStartupFailureKind;
        match self {
            Self::UnknownBundle | Self::MissingExecutable | Self::MissingLaunchDate => {
                WorkerStartupFailureKind::Temporary
            }
            _ => WorkerStartupFailureKind::Permanent,
        }
    }
}

/// Validate one live identity triple for backend admission (pure): PID
/// range, selection at the boundary, and launch currency. Scoped mode
/// refuses Ghostty, the own bundle, protected terminals, and unknown
/// bundles even when listed; unscoped mode refuses both own bundles, exact
/// exclusions, and unknown bundles while admitting Ghostty as an ordinary
/// candidate. A missing launch date refuses outright — an executable-only
/// fallback cannot distinguish PID reuse (same binary, new process), so it
/// must never authorize. Returns the bound lifetime (bundle plus
/// executable plus start token) that every effect revalidates exactly.
pub fn validate_identity_triple(
    scope: &TileScope,
    pid: u32,
    bundle: Option<&str>,
    exe: Option<&str>,
    launch_date: Option<&str>,
) -> Result<ProcessIdentity, String> {
    classify_identity_triple(scope, pid, bundle, exe, launch_date)
        .map_err(|reason| reason.message(pid))
}

/// Typed twin of [`validate_identity_triple`] for production diagnostics:
/// the exact refusing predicate arrives as a bounded
/// [`IdentityRefusalReason`], so callers can tally and emit a sanitized
/// token without formatting or matching error text. Binds exactly like the
/// string wrapper.
pub fn classify_identity_triple(
    scope: &TileScope,
    pid: u32,
    bundle: Option<&str>,
    exe: Option<&str>,
    launch_date: Option<&str>,
) -> Result<ProcessIdentity, IdentityRefusalReason> {
    if pid <= 1 || pid > i32::MAX as u32 {
        return Err(IdentityRefusalReason::PidOutOfRange);
    }
    // M1 own-process-only suppression: the current process never binds,
    // even unscoped. Same bundle in a different process stays eligible.
    if pid == std::process::id() {
        return Err(IdentityRefusalReason::OwnProcess);
    }
    match bundle {
        Some(id) if scope.allows_effect(Some(id)) => {}
        Some(id) if is_ghostty_bundle(id) && !scope.is_unscoped() => {
            return Err(IdentityRefusalReason::GhosttyScoped);
        }
        Some(id) if id == crate::BUNDLE_ID && !scope.is_unscoped() => {
            return Err(IdentityRefusalReason::OwnBundleScoped);
        }
        Some(id) if TileScope::is_product_bundle(id) && !scope.is_unscoped() => {
            return Err(IdentityRefusalReason::OwnHelperBundleScoped);
        }
        Some(_) => return Err(IdentityRefusalReason::OutOfScope),
        None => return Err(IdentityRefusalReason::UnknownBundle),
    }
    let exe = exe.unwrap_or_default();
    if exe.is_empty() {
        return Err(IdentityRefusalReason::MissingExecutable);
    }
    let Some(start) = launch_date.filter(|s| !s.is_empty()) else {
        return Err(IdentityRefusalReason::MissingLaunchDate);
    };
    // Unscoped product mode binds Ghostty as an ordinary candidate (only
    // the scoped mode refuses it); every other lifetime check
    // is identical, and scoped keeps the refusing bind.
    if scope.is_unscoped() {
        ProcessIdentity::bind_unscoped(pid, bundle, exe, start)
            .map_err(|_| IdentityRefusalReason::BindRefused)
    } else {
        ProcessIdentity::bind(pid, bundle, exe, start)
            .map_err(|_| IdentityRefusalReason::BindRefused)
    }
}

/// One fixed-reason row in the terminal identity-refusal tally.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdentityRefusalCount {
    pub reason: String,
    pub count: u64,
}

/// Fixed-width per-run tally of actual backend identity-binding refusals.
/// Production attaches one observer to its [`ScopedAxFactory`]: every
/// failed worker generation records exactly once inside `create`, so
/// exited or replaced PIDs neither disappear nor double count. Nothing
/// polls it; the terminal report takes one settled snapshot.
#[derive(Debug)]
pub struct IdentityRefusalTally {
    counts: [std::sync::atomic::AtomicU64; IdentityRefusalReason::ALL.len()],
}

impl Default for IdentityRefusalTally {
    fn default() -> Self {
        Self {
            counts: std::array::from_fn(|_| std::sync::atomic::AtomicU64::new(0)),
        }
    }
}

impl IdentityRefusalTally {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Count one actual factory refusal; repeated attempts count separately.
    pub(crate) fn record(&self, reason: IdentityRefusalReason) {
        self.counts[reason.index()].fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }

    /// Settled snapshot in fixed reason order, zero classes omitted.
    #[must_use]
    pub fn snapshot(&self) -> Vec<IdentityRefusalCount> {
        IdentityRefusalReason::ALL
            .iter()
            .filter_map(|reason| {
                let count = self.counts[reason.index()].load(std::sync::atomic::Ordering::SeqCst);
                (count > 0).then(|| IdentityRefusalCount {
                    reason: reason.token().to_owned(),
                    count,
                })
            })
            .collect()
    }
}

/// Attest one capture row's owner as the bound process (pure over the
/// injected live identity triple, so headless tests pin the fail-closed
/// PID-reuse behavior): `Some(bound pid)` only when the same-element AX
/// re-verify AND the window-server owner join both attest this `(pid, wid)`
/// AND the live process identity still revalidates exactly
/// (bundle/executable/start token, mirroring [`NativeGates`] mode for mode:
/// scoped refuses Ghostty, unscoped admits it as an ordinary candidate).
/// Anything else — join disagreement, unreadable start token, or any
/// identity drift (possible PID reuse) — returns `None` and the caller
/// omits the member, never a reused wid.
#[allow(clippy::too_many_arguments)]
pub fn attest_capture_owner(
    identity: &ProcessIdentity,
    unscoped: bool,
    live_pid: u32,
    live_bundle: Option<&str>,
    live_exe: &str,
    live_start: &str,
    ax_after: bool,
    cg_owned: bool,
) -> Option<u32> {
    if !ax_after || !cg_owned {
        return None;
    }
    if live_start.is_empty() {
        return None;
    }
    let revalidated = if unscoped {
        identity.revalidate_unscoped(live_pid, live_bundle, live_exe, live_start)
    } else {
        identity.revalidate(live_pid, live_bundle, live_exe, live_start)
    };
    match revalidated {
        Ok(()) => Some(identity.pid),
        Err(_) => None,
    }
}

/// Raw facts read from the exact anchor retained for one member on its
/// owning thread. `wid`/`fullscreen`/minimized are `None` when the
/// corresponding AX read failed; any one of those gaps refuses the whole
/// proof (never guessed from the request's numeric wid).
#[cfg(target_os = "macos")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RetainedAnchorFacts {
    pub(crate) wid: Option<u32>,
    pub(crate) fullscreen: Option<bool>,
    pub(crate) before_minimized: Option<bool>,
    pub(crate) after_minimized: Option<bool>,
}

/// Pure inputs for one detached owner-membership proof. `cg` is the fresh
/// title-free CG window list (all owners; `None` = unreadable), `spaces` the
/// fresh live SLS membership (empty = unreadable/unknown), and `anchor` the
/// exact retained AX element facts (`None` = no live, non-tombstoned anchor).
#[cfg(target_os = "macos")]
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct RetainedMembershipFacts<'a> {
    pub(crate) identity_current: bool,
    pub(crate) anchor: Option<RetainedAnchorFacts>,
    pub(crate) cg: Option<&'a [crate::ffi::CgWindowBasic]>,
    pub(crate) spaces: Vec<u64>,
    pub(crate) frame: Option<(i32, i32, i32, i32)>,
    pub(crate) before_hidden: Option<bool>,
    pub(crate) after_hidden: Option<bool>,
}

/// Classify one owner-side retained-anchor read as a detached-member proof.
/// Every leg is fail-closed: the fresh process identity must still be the
/// bound lifetime owner, the exact retained anchor must name `wid` and read
/// `fullscreen == true` and `AXMinimized == false` both before and after,
/// the fresh CG list must name exactly one `(pid, wid)` row at layer 0 with
/// finite nondegenerate bounds (on-screen is deliberately irrelevant), and
/// the fresh SLS membership must be readable. The requester still applies
/// the exact frozen-surface comparison over `spaces`; a readable different
/// or multi-Space membership stays `Some` so that comparison can return a
/// definite "not here" rather than an unknown.
#[cfg(target_os = "macos")]
pub(crate) fn classify_retained_membership(
    pid: u32,
    wid: u32,
    facts: &RetainedMembershipFacts<'_>,
) -> Option<crate::runtime_types::BracketRead> {
    if !facts.identity_current {
        return None;
    }
    let anchor = facts.anchor.as_ref()?;
    if anchor.wid != Some(wid) || anchor.fullscreen != Some(true) {
        return None;
    }
    if anchor.before_minimized != Some(false) || anchor.after_minimized != Some(false) {
        return None;
    }
    let cg = facts.cg?;
    let mut rows = cg.iter().filter(|row| row.wid == wid);
    let row = rows.next()?;
    if rows.next().is_some() {
        // The same numeric wid under two owners (or a duplicate row) is
        // not an exact unique `(pid, wid)` join; never guess which is real.
        return None;
    }
    if row.pid != pid || row.layer != 0 {
        return None;
    }
    let bounds = row.bounds;
    if !(bounds.x.is_finite()
        && bounds.y.is_finite()
        && bounds.w.is_finite()
        && bounds.h.is_finite())
        || bounds.w <= 0.0
        || bounds.h <= 0.0
    {
        return None;
    }
    // Never require `row.onscreen`: the true fullscreen member is offscreen
    // on the Away Space (capture3 Away) and must still prove.
    if facts.spaces.is_empty() {
        return None;
    }
    Some(crate::runtime_types::BracketRead {
        wid,
        owner_pid: Some(pid),
        before_minimized: anchor.before_minimized,
        before_hidden: facts.before_hidden,
        spaces: facts.spaces.clone(),
        frame: facts.frame,
        after_minimized: anchor.after_minimized,
        after_hidden: facts.after_hidden,
    })
}

/// Build one scoped snapshot from a complete native read (pure over
/// injected readers, so offline tests drive the exact admission shape):
/// whole-snapshot refusal on the first incomplete leg, per-window Space
/// membership, and raw nullable facts for every in-scope safely observed
/// window (the core classifies; the producer never pre-omits
/// accessory/prohibited/nonordinary-layer/unknown-role shapes — except a
/// positively read `AXWindow`/`AXUnknown` non-standard auxiliary, which is
/// never a tile or recognized float member and is neither published nor
/// allowed to refuse the snapshot). Only
/// genuinely incomplete captures refuse whole, own-process rows omit, and
/// minimized/hidden-app rows omit into the retained minimized path.
/// `spaces_of` is read ONCE per live window and published in
/// [`ScopedWindowMeta::spaces`]; the derived borderless rule consumes that
/// SAME evidence against the retained `domains` (full display rects plus
/// readable user-Space rows), so the candidate and the published membership
/// can never disagree. `caption_present` probes the exact retained element;
/// it is paid only for an exact rounded full-display candidate on an exact
/// readable user home. `focused_wid` plus `focus_cg_owned` ride for the
/// worker-stamped evidence gate.
#[allow(clippy::too_many_arguments)]
pub fn build_scoped_snapshot(
    pid: u32,
    revision: u64,
    outcome: &NativeReadOutcome,
    app_facts: &NativeAppFacts,
    spaces_of: &dyn Fn(u32) -> Result<Vec<u64>, String>,
    domains: &[crate::runtime_types::NativeDomain],
    caption_present: &dyn Fn(u32) -> Option<bool>,
    focused_wid: Option<u32>,
    focus_cg_owned: bool,
    _modal_fallback: bool,
) -> Result<ScopedBackendSnapshot, String> {
    use crate::classifier::ExcludeReason;

    // Positively read non-standard auxiliaries (`AXWindow` + `AXUnknown`,
    // e.g. capture3's fullscreen presentation proxy) are never snapshot
    // members: the classifier excludes the shape (`UnknownRole`) and the v4
    // core holds it (never a tile, never a recognized float). They are
    // therefore omitted here without a policy echo and, crucially, their
    // own unread legs never refuse the whole snapshot. Everything else
    // (recognized dialog/sheet/floating shapes, unknown reads, ordinary
    // windows) keeps the existing fail-closed fence and publication.
    let mut auxiliary_wids: Vec<u32> = Vec::new();

    // Whole-snapshot completeness fence (no classifier policy here): an
    // incomplete native read never publishes as a complete replacement
    // (which would invent destruction). Frame, fullscreen, minimized, and
    // the CG layer/onscreen join must all read; a missing CG join never
    // defaults to layer 0.
    for facts in &outcome.windows {
        if facts.is_nonstandard_auxiliary() {
            auxiliary_wids.push(facts.wid);
            continue;
        }
        let missing = if facts.frame.is_none() {
            Some("frame")
        } else if facts.fullscreen.is_none() {
            Some("fullscreen")
        } else if facts.minimized.is_none() {
            Some("minimized")
        } else if facts.cg_layer.is_none() || facts.cg_onscreen.is_none() {
            Some("cg-layer/onscreen")
        } else {
            None
        };
        if let Some(missing) = missing {
            return Err(format!(
                "pid {pid}: refusing whole snapshot (wid {}: {} unknown)",
                facts.wid, missing
            ));
        }
    }
    let mut windows = Vec::with_capacity(outcome.windows.len());
    let mut meta = Vec::with_capacity(outcome.windows.len());
    let mut excluded_reasons =
        Vec::<crate::runtime_types::ExcludedOmission>::with_capacity(outcome.windows.len());
    for facts in &outcome.windows {
        // Never published to the roster or meta (see the fence above).
        if facts.is_nonstandard_auxiliary() {
            continue;
        }
        // Own-process-only suppression stays at the producer: the current
        // process never binds, even under its own bundle in another process.
        if app_facts.is_own_bundle {
            excluded_reasons.push(crate::runtime_types::ExcludedOmission {
                wid: facts.wid,
                reason: ExcludeReason::OwnBundle,
            });
            continue;
        }
        // Minimized / hidden-app windows stay omitted here and mint
        // retained minimized lifetimes downstream (never live facts, never
        // an inferred close). The omission still carries a metadata row
        // with truthful neutral raw facts (never policy echoes, null when
        // unknown): the roster retains them for the minimized report so a
        // hidden-app row never reads as minimized and no available leg is
        // dropped. All other shapes publish live with raw nullable facts;
        // the core excludes/holds (accessory/prohibited policy, nonordinary
        // layers, unknown roles are core-owned now, never pre-core policy
        // omissions).
        if facts.minimized == Some(true) {
            excluded_reasons.push(crate::runtime_types::ExcludedOmission {
                wid: facts.wid,
                reason: ExcludeReason::Minimized,
            });
            meta.push(ScopedWindowMeta {
                wid: facts.wid,
                // Unknown home by construction here: minimized homing
                // reuses the last-known retained home downstream, never a
                // fresh guess from this snapshot.
                spaces: Vec::new(),
                fullscreen: facts.fullscreen == Some(true),
                minimized: true,
                hidden: app_facts.hidden,
                role: facts.role.clone(),
                subrole: facts.subrole.clone(),
                modal: facts.modal,
                resizable: facts.size_settable,
                layer: facts.cg_layer,
                app_id: app_facts.app_id.clone(),
                activation_policy: app_facts.core_activation_policy(),
            });
            continue;
        }
        if app_facts.hidden {
            excluded_reasons.push(crate::runtime_types::ExcludedOmission {
                wid: facts.wid,
                reason: ExcludeReason::HiddenApp,
            });
            meta.push(ScopedWindowMeta {
                wid: facts.wid,
                spaces: Vec::new(),
                fullscreen: facts.fullscreen == Some(true),
                minimized: false,
                hidden: true,
                role: facts.role.clone(),
                subrole: facts.subrole.clone(),
                modal: facts.modal,
                resizable: facts.size_settable,
                layer: facts.cg_layer,
                app_id: app_facts.app_id.clone(),
                activation_policy: app_facts.core_activation_policy(),
            });
            continue;
        }
        let frame = facts.frame.expect("frame proven above");
        let observed = ObservedWindow {
            wid: facts.wid,
            x: frame.x as i32,
            y: frame.y as i32,
            w: frame.w as i32,
            h: frame.h as i32,
            // Legacy v1 float flag: unused on the v4 fact path (the core
            // derives float from window type / modal / transient). Always
            // neutral false, never a classifier echo.
            floating: false,
            // RAW AX fullscreen only: derived borderless protection rides
            // the meta/raw presentation leg (never native Space or exit
            // authority).
            fullscreen: facts.fullscreen.unwrap_or(false),
            hints: facts.size_hints(),
        };
        // Membership is homing evidence: a failed membership read still
        // refuses the whole snapshot (transient read error, never a
        // partial publish). Known, multi-Space, and empty (unknown-home)
        // lists admit with metadata: the roster retains every observed
        // window and the engine surfaces unknown membership explicitly
        // (native workspace None) instead of omission-as-close.
        let spaces = spaces_of(observed.wid).map_err(|_| {
            format!(
                "pid {pid}: refusing whole snapshot (wid {}: membership unreadable)",
                observed.wid
            )
        })?;
        // Derived borderless protection shares this ONE membership read
        // with the published meta row. Local legs (raw false, CG identity
        // join, exact full-display AX frame) gate the caption probe; only an
        // exact readable user home pays it. Unknown membership never claims
        // derived protection: the raw fact stays false and the existing
        // membership holds plus the pre-write exact-membership fence guard
        // the window without guessing authority.
        let home = crate::native_facts::borderless_home(
            &spaces,
            domains.iter().map(|domain| (domain.space, domain.readable)),
        );
        let borderless = crate::native_facts::borderless_fullscreen_protected(
            facts.fullscreen,
            facts.cg_layer.is_some() && facts.cg_onscreen.is_some(),
            crate::native_facts::frame_matches_any_full_display(
                &frame,
                domains.iter().map(|domain| domain.bounds),
            ),
            home,
            || caption_present(observed.wid),
        );
        meta.push(ScopedWindowMeta {
            wid: observed.wid,
            spaces,
            fullscreen: facts.fullscreen == Some(true) || borderless,
            minimized: facts.minimized.unwrap_or(false),
            hidden: app_facts.hidden,
            // Raw neutral facts for core classification (never policy
            // echoes, never inferred from a disposition).
            role: facts.role.clone(),
            subrole: facts.subrole.clone(),
            modal: facts.modal,
            resizable: facts.size_settable,
            layer: facts.cg_layer,
            app_id: app_facts.app_id.clone(),
            activation_policy: app_facts.core_activation_policy(),
        });
        windows.push(observed);
    }
    // Fresh CG-alive evidence for AX-absent CG-owner wids (owning worker
    // only, alongside the AX legs): a fresh live SLS membership read plus
    // the fresh CG entry (layer, on-screen, integer bounds) for the same
    // wid and PID. AX-observed and excluded wids never ride
    // here. A failed membership read records empty (unknown, never a
    // refused snapshot: the roster holds unknown instead). Sorted by wid.
    let live_wids: std::collections::BTreeSet<u32> = windows
        .iter()
        .map(|w| w.wid)
        .chain(excluded_reasons.iter().map(|o| o.wid))
        // An AX-enumerated auxiliary is not AX-absent: it never mints
        // CG-alive evidence (it is not a retained lifetime).
        .chain(auxiliary_wids.iter().copied())
        .collect();
    let cg_entry_of = |wid: u32| outcome.cg_entries.iter().find(|e| e.wid == wid);
    let mut cg_alive = Vec::new();
    for wid in &outcome.cg_owner_wids {
        if live_wids.contains(wid) {
            continue;
        }
        if cg_alive
            .iter()
            .any(|d: &crate::runtime_types::CgAliveDetail| d.wid == *wid)
        {
            continue;
        }
        let spaces = spaces_of(*wid).unwrap_or_default();
        let (layer, onscreen, bounds) = match cg_entry_of(*wid) {
            Some(entry) => (
                entry.layer,
                entry.onscreen,
                Some((
                    entry.bounds.x as i32,
                    entry.bounds.y as i32,
                    entry.bounds.w as i32,
                    entry.bounds.h as i32,
                )),
            ),
            None => (0, false, None),
        };
        cg_alive.push(crate::runtime_types::CgAliveDetail {
            wid: *wid,
            spaces,
            layer,
            onscreen,
            bounds,
            // The pure builder never reads a retained anchor; the native
            // owner stamps the exact proof after the snapshot (capability
            // gated), so every other caller keeps the old semantics.
            retained: crate::runtime_types::RetainedFullscreenRead::NotAttempted,
        });
    }
    cg_alive.sort_by_key(|d| d.wid);
    Ok(ScopedBackendSnapshot {
        windows,
        focused_wid,
        focus_cg_owned,
        focus_evidence: None,
        sys_focus: None,
        global_focus: None,
        meta,
        excluded: excluded_reasons.len(),
        excluded_reasons,
        cg_complete: outcome.cg_complete,
        cg_owner_wids: outcome.cg_owner_wids.clone(),
        cg_alive,
        revision,
    })
}

/// Scoped-reread trigger token for one bounded metadata-only reread line:
/// `notification` (an observer event woke the owner), `topology` (a
/// revision-changing publication landed since the owner's last consumed
/// generation), `arrival` (a verified native arrival requested a reread at
/// an unchanged revision), `backstop` (silence past one interval forced the
/// reread for a lost/unsupported notification), `initial` (first
/// snapshot through the poll path with no observer yet), or
/// `cg-close-recovery` (a due bounded CG recheck proved an exact held
/// WID gone, so this ordinary complete snapshot reconciles it).
/// `now_ms` is the
/// process-common clock (comparable across owner threads); the owner-local
/// backstop clock never reaches this line. Pure.
#[must_use]
pub fn format_scoped_reread_line(pid: u32, trigger: &str, now_ms: u64) -> String {
    format!("tiler-macos tile reread pid={pid} trigger={trigger} now_ms={now_ms}")
}

/// One bounded metadata-only native frame-set line: the requested rect,
/// the actual exact AX readback rect (`None` when unreadable, never
/// guessed), and whether the readback names the request exactly. A posted
/// dispatch is never read as arrival: `outcome` is the dispatch truth
/// (`applied` only when every leg reported success) while `exact` is the
/// observed truth (readback equals request). The three leg fence fields
/// carry fixed diagnostic cause tokens, or `none` when that leg wasn't
/// fenced. No titles, content, paths, or raw error text. Pure.
/// `legs` pairs each outcome with whether the setter's own AX rejoin
/// refused before making the native call. `fence_witness` is the bounded
/// static authority-change token for the first mid-plan fence of this
/// transaction (`None` when none): it names only fixed categories, never
/// window names, titles, bundle text, paths, or formatted ids.
// The attribution join needs request, readback, outcome, exact, clocks,
// identity, and fence cause together; callers pass literals, never user
// text.
#[allow(clippy::too_many_arguments)]
#[must_use]
pub fn format_frame_set_line(
    pid: u32,
    wid: u32,
    revision: u64,
    requested_xywh: (i32, i32, i32, i32),
    readback_xywh: Option<(i32, i32, i32, i32)>,
    outcome: &str,
    exact: bool,
    elapsed_ms: u64,
    now_ms: u64,
    legs: [(&LegOutcome, bool); 3],
    fence_witness: Option<&str>,
) -> String {
    let [size_first_fence, position_fence, size_fence] =
        legs.map(|(leg, rejoin_fenced)| match leg {
            LegOutcome::SkippedSafety(reason) => crate::diag_cause::diag_cause(reason),
            LegOutcome::Refused(reason) if rejoin_fenced => crate::diag_cause::diag_cause(reason),
            _ => "none",
        });
    let (witness_key, witness) = fence_witness.map_or(("", ""), |token| (" fence_witness=", token));
    format!(
        "tiler-macos tile frame-set pid={pid} wid={wid} revision={revision} requested={requested_xywh:?} readback={readback_xywh:?} outcome={outcome} exact={exact} elapsed_ms={elapsed_ms} now_ms={now_ms} size_first_fence={size_first_fence} position_fence={position_fence} size_fence={size_fence}{witness_key}{witness}"
    )
}

/// Consume one owner-side invalidation generation (pure over explicit
/// inputs; the live side pairs both reads under one cell lock via
/// [`crate::runtime::NativeContextCell::load_versioned`]). Returns the
/// pending mark plus the generation to retain: a bump since the last
/// consumed generation requests exactly one whole-owner reread (`true`),
/// and the caller adopts the current generation even when the reread then
/// fails - so bursts coalesce into one reread, a failed reread never
/// replays, and only a new bump rereads again. `None` (never consumed)
/// adopts without requesting: startup already published, so the first pump
/// must not manufacture a reread.
#[must_use]
pub fn consume_reread_generation(seen: Option<u64>, current: u64) -> (bool, u64) {
    match seen {
        None => (false, current),
        Some(last) => (last != current, current),
    }
}

/// Select one scoped-reread trigger for the next owner pump (pure):
/// a delivered notification rereads immediately; otherwise a consumed
/// invalidation bump rereads immediately - attributed `topology` when the
/// publication revision moved since the owner's last reread, `arrival`
/// when a verified arrival requested the reread at an unchanged revision.
/// Silence past the interval rereads on the backstop; a never-read owner
/// reads immediately (`initial`). Returns `None` when nothing is due, so
/// the owner stays quiet. Stop withholds everything (checked by the
/// caller; a stopped owner never reaches this selection).
#[must_use]
pub fn select_scoped_reread_trigger(
    notified: bool,
    generation_changed: bool,
    revision_changed: bool,
    backstop_due: bool,
    never_read: bool,
) -> Option<&'static str> {
    if notified {
        return Some("notification");
    }
    if generation_changed {
        return Some(if revision_changed {
            "topology"
        } else {
            "arrival"
        });
    }
    if never_read {
        return Some("initial");
    }
    if backstop_due {
        return Some("backstop");
    }
    None
}

/// Interval between autonomous complete re-reads when no observer
/// notification arrived (missed/lost/unsupported-notification backstop).
/// Native observer events stay primary: a delivered notification rereads
/// immediately. The backstop only covers silence — a minimize/close the
/// observer never reported still surfaces within about one interval. Reads
/// stay on the owning per-app AX thread (never the main thread, which
/// performs no AX reads); no extra threads, no new dependencies. Unchanged
/// rereads never republish: the worker stages against the last sent state
/// (`stage_scoped`/`scoped_snapshots_equal`) and drops equal snapshots, so
/// the backstop cannot manufacture a reassertion storm. Incomplete reads
/// refuse whole (`build_scoped_snapshot`) and preserve retained state, so
/// the backstop never publishes a partial replacement. Failure backoff uses
/// the same cadence (a failed reread never retries faster than this).
///
/// D1: 2 s halves idle backstop rereads versus the old 1 s cadence without
/// delaying notifications; only silent-source recovery waits. This passed
/// the single-window idle budget. Coalesce onto `HostRecoveryGrid` if
/// multi-app idle or G3 exceeds the process-wide budget.
pub const SCOPED_BACKSTOP_INTERVAL: std::time::Duration = std::time::Duration::from_secs(2);

/// Registration failure keeps its own retry interval.
#[cfg(any(target_os = "macos", test))]
pub(crate) const OBSERVER_REGISTRATION_RETRY_INTERVAL: std::time::Duration =
    std::time::Duration::from_secs(1);

/// First registration is immediate; retries respect backoff and game pause.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn observer_registration_attempt_due(
    retry_at: Option<std::time::Instant>,
    now: std::time::Instant,
    paused: bool,
) -> bool {
    match retry_at {
        None => true,
        Some(retry_at) => !paused && now >= retry_at,
    }
}

/// Park without a deadline if paused or unable to register: polling an
/// expired retry without a context spins without making an attempt. A
/// context publication or pause edge wakes the owner for the real retry.
#[cfg(any(target_os = "macos", test))]
#[must_use]
pub(crate) fn observer_retry_poll_deadline(
    paused: bool,
    has_native_context: bool,
    retry_at: Option<std::time::Instant>,
) -> Option<std::time::Instant> {
    if paused || !has_native_context {
        return None;
    }
    retry_at
}

/// Pure backstop decision over millisecond timestamps (fake-clock seam for
/// the missed-notification regression: callers pass a monotonic clock, tests
/// pass scripted values). `now_ms`/`last_read_ms`/`last_failure_ms` share one
/// arbitrary epoch (e.g. millis since backend creation); `None` last-read
/// means never read (due — a read is always safe), `None` last-failure means
/// no backoff constraint. `stop` withholds everything; a delivered
/// notification rereads immediately; otherwise a full interval of read
/// silence (and, after a failure, of failure silence) must elapse.
#[must_use]
pub fn scoped_backstop_due(
    stop: bool,
    notified: bool,
    now_ms: u64,
    last_read_ms: Option<u64>,
    last_failure_ms: Option<u64>,
    interval_ms: u64,
) -> bool {
    if stop {
        return false;
    }
    if notified {
        return true;
    }
    // Never read at all: due immediately (a read is always safe).
    let Some(last_read) = last_read_ms else {
        return true;
    };
    if now_ms.saturating_sub(last_read) < interval_ms {
        return false;
    }
    match last_failure_ms {
        Some(failed_at) => now_ms.saturating_sub(failed_at) >= interval_ms,
        None => true,
    }
}

/// Exponential close-recovery waits (milliseconds BETWEEN attempts):
/// a held lifetime is rechecked against the CG oracle after 50 ms,
/// then 100 ms more, then 200 ms more — ideal deadlines at arm+50,
/// arm+150, arm+350 — three attempts total, never a cadence. Each
/// wait runs from the actual fire time of the previous attempt (see
/// [`CloseRecoveryScheduler::record_cg_query`]), so a
/// paused-then-resumed overdue attempt never bursts the remaining
/// attempts back-to-back.
pub const CLOSE_RECOVERY_WAITS_MS: [u64; 3] = [50, 100, 200];

/// What one bounded close-recovery check decided this pump (pure).
/// `Wait` folds every non-query outcome (event turn won, game pause
/// active, nothing due): the caller falls through to the ordinary
/// event path (or quiet) and spends nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CloseRecoveryAction {
    /// No CG query this pump.
    Wait,
    /// Due: perform the existing complete CG owned-ID query for these
    /// exact held WIDs (and nothing else).
    QueryCg(Vec<u32>),
}

/// Outcome of one complete CG query over due held WIDs (pure).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CloseRecoveryOutcome {
    /// Every due WID still owned, or the oracle unreadable: each due
    /// attempt is spent; no AX read and no snapshot decision follows.
    StillOwned,
    /// At least one due WID is definitively absent from a complete
    /// oracle: the caller performs ONE normal complete scoped snapshot
    /// (CG alone never closes anything).
    Disappeared(Vec<u32>),
}

/// Bounded close-recovery scheduler for exact accepted CG-alive held
/// WIDs (owner-thread state; pure over explicit millisecond inputs so
/// tests drive a fake clock). Per-WID episodes: a WID arms at the
/// first sync that publishes it held (+50 ms) and keeps its own spent
/// count across re-syncs of the same continuing hold — unrelated
/// events and unchanged re-reads re-sync the same set and never refill
/// it. A WID leaving the held set (accepted reappearance or definitive
/// disappearance) ends its episode. Exhaustion — including a WID
/// whose disappearance already triggered its one follow-up snapshot —
/// leaves the arm terminal (`next_due: None`) until it leaves the
/// held set, so a failed follow-up snapshot cannot re-arm it into a
/// spin, while the ordinary backstop/event paths remain the only
/// recovery. Suspension freezes (never spends or refills) via the
/// `suspended` inputs — game pause, or a stale-fenced held entry (a
/// present entry whose generation/revision no longer matches the
/// owner's): while suspended nothing is due and no periodic CG
/// deadline exists, but arms and spent counts are RETAINED; on
/// resume an overdue WID is due exactly once and the next wait runs
/// from the actual fire time.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CloseRecoveryScheduler {
    arms: std::collections::BTreeMap<u32, CloseRecoveryArm>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CloseRecoveryArm {
    attempts_spent: u8,
    next_due_ms: Option<u64>,
}

impl CloseRecoveryScheduler {
    /// Sync arms to the currently published exact held set at `now_ms`:
    /// newly held WIDs arm at +50 ms; continuing WIDs keep attempts and
    /// deadlines untouched; WIDs no longer held (and their tombstones)
    /// drop, ending their episodes.
    pub fn sync(&mut self, held_wids: &[u32], now_ms: u64) {
        // Precondition: `held_wids` sorted/unique (the published
        // entry's slice). Membership is `binary_search` over that
        // borrowed slice — no set is rebuilt on any sync.
        self.arms
            .retain(|wid, _| held_wids.binary_search(wid).is_ok());
        for wid in held_wids {
            if !self.arms.contains_key(wid) {
                self.arms.insert(
                    *wid,
                    CloseRecoveryArm {
                        attempts_spent: 0,
                        next_due_ms: Some(now_ms.saturating_add(CLOSE_RECOVERY_WAITS_MS[0])),
                    },
                );
            }
        }
    }

    /// Full disarm (invalidated context/lifetime): every episode
    /// ends, so a later republication arms fresh.
    pub fn clear(&mut self) {
        self.arms.clear();
    }

    /// Earliest recovery deadline (ms on the caller's clock), or
    /// `None` when nothing is armed/due-pending or while suspended
    /// (game pause or stale held fence; arms retained either way).
    #[must_use]
    pub fn next_deadline_ms(&self, suspended: bool) -> Option<u64> {
        if suspended {
            return None;
        }
        self.arms.values().filter_map(|arm| arm.next_due_ms).min()
    }

    /// Decide this pump: event turns win outright (no CG attempt is
    /// spent), suspension (game pause or stale held fence) suppresses
    /// every periodic CG query, otherwise due WIDs query the oracle.
    #[must_use]
    pub fn due_action(
        &self,
        now_ms: u64,
        suspended: bool,
        event_triggered: bool,
    ) -> CloseRecoveryAction {
        if event_triggered || suspended {
            return CloseRecoveryAction::Wait;
        }
        let due: Vec<u32> = self
            .arms
            .iter()
            .filter(|(_, arm)| arm.next_due_ms.is_some_and(|due| now_ms >= due))
            .map(|(wid, _)| *wid)
            .collect();
        if due.is_empty() {
            CloseRecoveryAction::Wait
        } else {
            CloseRecoveryAction::QueryCg(due)
        }
    }

    /// Spend one CG query over `due` WIDs at `now_ms`. A complete
    /// oracle (`cg_complete`) missing a due WID makes exactly that
    /// WID disappeared (terminal arm here); still-owned and
    /// unreadable answers spend each remaining due attempt
    /// identically and reschedule by the next exponential wait from
    /// the actual fire time, or exhaust at the cap — a mixed result
    /// spends every queried WID. Arms for WIDs not in `due` never spend.
    pub fn record_cg_query(
        &mut self,
        now_ms: u64,
        due: &[u32],
        cg_complete: bool,
        cg_owned_wids: &[u32],
    ) -> CloseRecoveryOutcome {
        let disappeared: Vec<u32> = if cg_complete {
            due.iter()
                .copied()
                .filter(|wid| !cg_owned_wids.contains(wid))
                .collect()
        } else {
            Vec::new()
        };
        // Every queried WID spends its attempt on THIS answer, mixed
        // results included: disappeared WIDs go terminal (their one
        // follow-up snapshot is the caller's), every other due WID
        // reschedules by its next exponential wait from `now_ms` (or
        // exhausts). No queried WID can retry immediately.
        for wid in due {
            let Some(arm) = self.arms.get_mut(wid) else {
                continue;
            };
            if disappeared.contains(wid) {
                arm.attempts_spent = CLOSE_RECOVERY_WAITS_MS.len() as u8;
                arm.next_due_ms = None;
                continue;
            }
            arm.attempts_spent = arm.attempts_spent.saturating_add(1);
            let spent = usize::from(arm.attempts_spent);
            arm.next_due_ms = if spent >= CLOSE_RECOVERY_WAITS_MS.len() {
                None
            } else {
                Some(now_ms.saturating_add(CLOSE_RECOVERY_WAITS_MS[spent]))
            };
        }
        if disappeared.is_empty() {
            CloseRecoveryOutcome::StillOwned
        } else {
            CloseRecoveryOutcome::Disappeared(disappeared)
        }
    }
}

/// Fence state of one owner's published CG-held entry (pure): the
/// three cases the poll and park paths must not conflate.
#[cfg(any(target_os = "macos", test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CgHeldGate<'a> {
    /// No entry stored: the authoritative no-hold state (never
    /// published, emptied, terminated, or context-cleared). The
    /// owner CLEARS its scheduler — nothing may stay armed.
    Missing,
    /// Entry present but its launch generation or context revision
    /// no longer matches the owner's: arms and spent counts are
    /// retained, but EVERY periodic CG due/deadline is suppressed
    /// until a fresh acceptance republishes a current entry (an
    /// ordinary AX/event reread still runs and produces it).
    Stale,
    /// Entry matches both fences: sync the scheduler to exactly
    /// these held WIDs (borrowed slice of the published Arc).
    Current(&'a [u32]),
}

/// Fence one published CG-held entry for this owner (pure). See
/// [`CgHeldGate`] for the three-way contract; in particular a stale
/// entry never leaves old arms active (the caller suspends), and a
/// missing entry after a same-revision clear/republication cannot
/// re-arm a pre-clear hold (the cell drops entries on clear).
#[cfg(any(target_os = "macos", test))]
#[must_use]
pub(crate) fn cg_held_gate<'a>(
    published: Option<&'a crate::runtime_shared::PublishedCgHeld>,
    owner_generation: u64,
    ctx_revision: u64,
) -> CgHeldGate<'a> {
    let Some(entry) = published else {
        return CgHeldGate::Missing;
    };
    if entry.generation != owner_generation || entry.revision != ctx_revision {
        return CgHeldGate::Stale;
    }
    CgHeldGate::Current(&entry.wids)
}

/// Periodic (silence) backstop due, suspended while the focused-
/// fullscreen game pause is active: the periodic scoped AX read
/// never runs under pause. Notification-driven due is computed by the
/// caller (`scoped_backstop_due` with `notified`) and stays intact —
/// only the periodic leg suspends here. Pure.
#[must_use]
pub fn periodic_backstop_due(
    paused: bool,
    stop: bool,
    now_ms: u64,
    last_read_ms: Option<u64>,
    last_failure_ms: Option<u64>,
    interval_ms: u64,
) -> bool {
    !paused
        && scoped_backstop_due(
            stop,
            false,
            now_ms,
            last_read_ms,
            last_failure_ms,
            interval_ms,
        )
}

/// Merge the absolute poll deadlines (millisecond legs) into the one
/// deadline the owner parks until: game pause suspends every periodic
/// leg (backstop, observer retry, close recovery) at once; otherwise
/// the earliest leg wins. Pure.
#[must_use]
pub fn poll_deadline_ms(
    paused: bool,
    backstop_due_ms: Option<u64>,
    recovery_due_ms: Option<u64>,
) -> Option<u64> {
    if paused {
        return None;
    }
    match (backstop_due_ms, recovery_due_ms) {
        (Some(backstop), Some(recovery)) => Some(backstop.min(recovery)),
        (Some(backstop), None) => Some(backstop),
        (None, recovery) => recovery,
    }
}

/// Bound for the per-owner exact-subject anchor memory: TOTAL remembered
/// live plus tombstoned identities, same ceiling as the window inventory
/// (`crate::config::MAX_WINDOWS`). A full memory withholds newly observed
/// wids (their captures withhold; availability only, never a silent guessed
/// identity) rather than evicting anything. Tombstones are never evicted:
/// evicting a retired id would re-enable a rebind the fence must refuse.
#[cfg(target_os = "macos")]
const AX_ANCHOR_CAP: usize = crate::config::MAX_WINDOWS;

/// Exact-subject anchors for one owning per-app backend (macOS only,
/// owner-thread only, same thread-affine retention shape as
/// [`crate::ffi::Phase1Observer`): the EXACT AX element enumerated and read
/// during the same genuine successful native snapshot/admission, per wid.
/// A fresh capture attests its owner only when its freshly joined element
/// is `CFEqual` to the anchor — a reused `(pid, wid)` pair naming a new
/// subject withholds instead of inheriting the old attestation. The
/// capture path never writes here (no capture-bind, no replacement on
/// `(pid, wid)` match); only [`Self::note_genuine_snapshot`] admits.
/// Admission binds only the exact retained handles from that same snapshot
/// (never a post-read re-join, which could bind a replacement subject
/// observed after the admitted facts). Eviction drops the old element and
/// leaves an inert tombstone for the backend lifetime (never removed,
/// never rebound, even for a fresh AX subject — a global remint token is
/// out of scope and no tombstone removal may stand in for one). A gapless
/// subject replacement (mismatch with no proven close) keeps the old anchor
/// so captures withhold fail-closed. All handles stay on the owner thread,
/// never sent to another thread (never via `EngineJob`).
#[cfg(target_os = "macos")]
pub(crate) struct AxSubjectAnchors {
    live: BTreeMap<u32, AxElement>,
    tombstones: BTreeSet<u32>,
}

#[cfg(target_os = "macos")]
impl AxSubjectAnchors {
    fn new() -> Self {
        Self {
            live: BTreeMap::new(),
            tombstones: BTreeSet::new(),
        }
    }

    /// Total remembered identities (live anchors plus inert tombstones):
    /// never exceeds [`AX_ANCHOR_CAP`].
    fn remembered_len(&self) -> usize {
        self.live.len().saturating_add(self.tombstones.len())
    }

    /// Record one genuine successful snapshot/admission: `retained` are the
    /// EXACT `(wid, element)` handles enumerated and read in the complete
    /// read just published (same genuine snapshot, owner thread only),
    /// `cg_complete` plus `cg_owner_wids` the fresh window-server oracle
    /// read alongside it. Evicts only proven closes (anchored wid absent
    /// from the genuine AX set while the complete CG oracle no longer names
    /// it); retains on AX omission, off-Space absence, and unreadable CG
    /// (all unknown, never absence). Never overwrites a live anchor: a wid
    /// whose retained handle names a different subject without a proven
    /// close keeps the old anchor and its captures withhold (the replacement
    /// handle drops here). Never rebinds a tombstoned wid: the wid stays
    /// inert and its retained handle drops, even when the fresh subject
    /// differs. A full memory (live plus tombstones at cap) withholds newly
    /// observed wids without failing the admission; nothing is evicted to
    /// make room.
    fn note_genuine_snapshot(
        &mut self,
        retained: Vec<(u32, AxElement)>,
        cg_complete: bool,
        cg_owner_wids: &BTreeSet<u32>,
    ) {
        let present: BTreeSet<u32> = retained.iter().map(|(wid, _)| *wid).collect();
        let anchored: Vec<u32> = self.live.keys().copied().collect();
        for wid in anchored {
            if present.contains(&wid) {
                continue;
            }
            if cg_complete && !cg_owner_wids.contains(&wid) {
                self.live.remove(&wid);
                // Total cannot grow here: one live slot converts to one
                // tombstone slot, so the bound holds without eviction.
                self.tombstones.insert(wid);
            }
        }
        debug_assert!(self.remembered_len() <= AX_ANCHOR_CAP);
        for (wid, element) in retained {
            if self.live.contains_key(&wid) {
                // Gapless replacement: keep the old anchor, drop the
                // replacement handle. Captures for the new subject
                // withhold fail-closed.
                continue;
            }
            if self.tombstones.contains(&wid) {
                // Proved-close wid: never rebind for this backend lifetime.
                // The inert tombstone persists; the fresh handle drops.
                continue;
            }
            if self.remembered_len() >= AX_ANCHOR_CAP {
                // Full memory withholds the new wid (availability only,
                // never a guessed identity); nothing is evicted.
                continue;
            }
            self.live.insert(wid, element);
        }
    }

    /// The live, non-tombstoned anchor retained for `wid` from a genuine
    /// snapshot. `None` means absent or proved-close (never rebindable).
    /// Pure read: never binds or replaces.
    fn retained(&self, wid: u32) -> Option<&AxElement> {
        if self.tombstones.contains(&wid) {
            return None;
        }
        self.live.get(&wid)
    }

    /// Capture gate for one freshly joined element: true only when a live
    /// anchor exists for `wid`, the wid is not tombstoned, and the fresh
    /// element is `CFEqual` to the anchor. `None` (unjoined/unreadable)
    /// never passes. Pure read: never binds or replaces.
    fn allows(&self, wid: u32, fresh: Option<&AxElement>) -> bool {
        let Some(fresh) = fresh else {
            return false;
        };
        self.retained(wid)
            .is_some_and(|anchor| ax_elements_equal(anchor, fresh))
    }
}

/// Per-app AX backend factory over one product selection: validates the
/// selection at construction AND binds the launch lifetime at backend
/// creation. Unknown, out-of-selection, launch-date-less owners, and (in
/// scoped mode) Ghostty never construct a writer; unscoped mode additionally
/// refuses both own bundles plus exact exclusions while admitting Ghostty as
/// an ordinary candidate. Created backends run on the owning per-app AX
/// thread (see [`crate::runtime`]); every `AxElement` is constructed, used,
/// and dropped there, except the exact anchor handles retained in
/// `AxSubjectAnchors` (owner thread only, never sent elsewhere).
#[derive(Debug, Clone)]
pub struct ScopedAxFactory {
    scope: TileScope,
    /// Shared per-PID border facts: focused-window facts (frame plus
    /// AX/CG/app facts plus Space membership) from already-read snapshots.
    /// `None` disables border publishing.
    border: Option<Arc<crate::border_runtime::BorderFactsStore>>,
    /// Production-only identity-refusal observer: each failed `create`
    /// records once here (and emits one bounded line). `None` keeps other
    /// factory uses silent.
    identity_refusals: Option<Arc<IdentityRefusalTally>>,
}

impl ScopedAxFactory {
    pub fn new(scope: AppScope) -> Result<Self, String> {
        let selection = TileScope::Scoped(scope);
        selection.validate()?;
        Ok(Self {
            scope: selection,
            border: None,
            identity_refusals: None,
        })
    }

    /// Unscoped product factory: all ordinary apps minus own bundles and
    /// the exact exclusions (Ghostty stays an ordinary candidate; only the
    /// scoped constructor refuses it).
    pub fn unscoped(excluded: Vec<String>) -> Result<Self, String> {
        let selection = TileScope::Unscoped { excluded };
        selection.validate()?;
        Ok(Self {
            scope: selection,
            border: None,
            identity_refusals: None,
        })
    }

    /// Share the border facts store: created backends publish their own
    /// PID's focused-window facts from already-read snapshots (never new
    /// AX for the publisher; never any AX for the main-thread consumer).
    #[must_use]
    pub fn with_border_store(
        mut self,
        store: Arc<crate::border_runtime::BorderFactsStore>,
    ) -> Self {
        self.border = Some(store);
        self
    }

    /// Attach the production per-run identity-refusal tally. Each actual
    /// factory refusal records exactly once and emits one bounded line
    /// (numeric PID plus the fixed reason token); without it the factory
    /// stays silent. Never polled.
    #[must_use]
    pub fn with_identity_refusal_tally(mut self, tally: Arc<IdentityRefusalTally>) -> Self {
        self.identity_refusals = Some(tally);
        self
    }

    #[must_use]
    pub fn scope(&self) -> &TileScope {
        &self.scope
    }
}

impl AxBackendFactory for ScopedAxFactory {
    fn create(&self, pid: u32) -> Result<Box<dyn AxBackend>, String> {
        self.create_for_worker(pid)
            .map_err(|failure| failure.reason)
    }

    fn create_for_worker(
        &self,
        pid: u32,
    ) -> Result<Box<dyn AxBackend>, crate::runtime_types::WorkerStartupFailure> {
        // Live identity triple on the owning thread (`NSRunningApplication`
        // model reads plus `proc_pidpath`: the one justified off-main
        // AppKit exception — no view, window, runloop, or notification
        // state; every other AppKit/UI read stays main-thread-only).
        // Failure fails closed before any AX element exists.
        let live = crate::ffi::ns_app_identity_for_pid(pid as i32);
        let identity = match classify_identity_triple(
            &self.scope,
            pid,
            live.bundle.as_deref(),
            live.exe.as_deref(),
            live.launch_date.as_deref(),
        ) {
            Ok(identity) => identity,
            Err(reason) => {
                // Record at the actual refusal, never by rereading a
                // tracked PID later: exited/replaced attempts stay counted,
                // and each generation records exactly once.
                if let Some(tally) = self.identity_refusals.as_ref() {
                    tally.record(reason);
                    eprintln!(
                        "tiler-macos: identity binding refused pid={pid} reason={}",
                        reason.token(),
                    );
                }
                return Err(crate::runtime_types::WorkerStartupFailure {
                    kind: reason.startup_failure_kind(),
                    reason: reason.message(pid),
                });
            }
        };
        Ok(Box::new(ScopedAxBackend::bind(
            pid,
            self.scope.clone(),
            identity,
            self.border.clone(),
        )))
    }
}

/// Scoped per-app AX backend over the existing safe FFI wrappers plus the
/// native fact readers. Constructed with bound plain-data identity only;
/// every `AxElement` is created, used, and dropped inside the owning worker
/// thread on each call, except the exact anchor handles retained in
/// `AxSubjectAnchors` (same owner thread, never sent elsewhere). The live effect hook (revision cell, stop flag,
/// frame slot, freshest frontmost) binds via
/// [`AxBackend::bind_effect_hook`] every worker iteration; unhooked
/// backends fail every scoped call closed instead of actuating blind.
pub struct ScopedAxBackend {
    pid: u32,
    // Portable construction retains these for the macOS effect path; offmac
    // they are write-only (no live reads), so silence dead_code there only.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    scope: TileScope,
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    identity: ProcessIdentity,
    hook: Option<crate::runtime_backend::EffectHook>,
    /// Shared border facts: this owner publishes ONLY `pid`'s focused
    /// window from snapshot data already read below. `None` disables
    /// border publishing.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    border: Option<Arc<crate::border_runtime::BorderFactsStore>>,
    #[cfg(target_os = "macos")]
    observer: Option<crate::ffi::Phase1Observer>,
    /// Owning worker's runloop signal, attached before the first poll. The
    /// observer callback pokes it after its sticky notification bump, so a
    /// parked owner services the source without a pump slice.
    #[cfg(target_os = "macos")]
    worker_wake: Option<crate::ffi::MainWakeSignal>,
    /// Absolute retry instant after a failed observer registration; the
    /// worker parks until it (or an explicit wake) instead of sampling a
    /// slice. Cleared on successful registration.
    #[cfg(target_os = "macos")]
    observer_retry_at: Option<std::time::Instant>,
    /// Monotonic origin for the missed-notification backstop clock (set on
    /// first poll entry; millisecond offsets stay on this owner thread).
    #[cfg(target_os = "macos")]
    backstop_origin: Option<std::time::Instant>,
    /// Millis-since-origin of the last completed poll reread (success or
    /// startup snapshot through the poll path).
    #[cfg(target_os = "macos")]
    backstop_last_read_ms: Option<u64>,
    /// Millis-since-origin of the last failed poll reread (same-cadence
    /// backoff; cleared on success).
    #[cfg(target_os = "macos")]
    backstop_last_failure_ms: Option<u64>,
    /// Last consumed owner invalidation generation (`None` until the first
    /// pump adopts without requesting; startup already published).
    #[cfg(target_os = "macos")]
    reread_seen_generation: Option<u64>,
    /// Revision of the owner's last performed poll reread (`None` until
    /// the first one): attributes a consumed generation bump as `topology`
    /// (revision moved) or `arrival` (same revision, verified arrival).
    #[cfg(target_os = "macos")]
    last_poll_revision: Option<u64>,
    /// Bounded close-recovery arms for exact engine-accepted held
    /// WIDs of this PID (owner thread only; macOS native path). Synced
    /// from the cell's published held set on every poll; deadlines are
    /// absolute instants derived from the backstop clock origin below.
    #[cfg(target_os = "macos")]
    close_recovery: CloseRecoveryScheduler,
    /// Exact-subject anchors for arrival capture continuity (macOS only,
    /// owner-thread only): the EXACT retained handles from the same genuine
    /// successful snapshot enumeration, gated with `CFEqual` before any
    /// capture attests an owner. Never written on the capture path; a
    /// tombstoned wid never rebinds for the backend lifetime.
    #[cfg(target_os = "macos")]
    ax_anchors: AxSubjectAnchors,
}

impl ScopedAxBackend {
    fn bind(
        pid: u32,
        scope: TileScope,
        identity: ProcessIdentity,
        border: Option<Arc<crate::border_runtime::BorderFactsStore>>,
    ) -> Self {
        Self {
            pid,
            scope,
            identity,
            border,
            hook: None,
            #[cfg(target_os = "macos")]
            observer: None,
            #[cfg(target_os = "macos")]
            worker_wake: None,
            #[cfg(target_os = "macos")]
            observer_retry_at: None,
            #[cfg(target_os = "macos")]
            backstop_origin: None,
            #[cfg(target_os = "macos")]
            backstop_last_read_ms: None,
            #[cfg(target_os = "macos")]
            backstop_last_failure_ms: None,
            #[cfg(target_os = "macos")]
            reread_seen_generation: None,
            #[cfg(target_os = "macos")]
            last_poll_revision: None,
            #[cfg(target_os = "macos")]
            close_recovery: CloseRecoveryScheduler::default(),
            #[cfg(target_os = "macos")]
            ax_anchors: AxSubjectAnchors::new(),
        }
    }

    fn hook(&self) -> Result<crate::runtime_backend::EffectHook, String> {
        self.hook.clone().ok_or_else(|| {
            format!(
                "pid {}: no effect hook bound; refusing without a live revision source",
                self.pid
            )
        })
    }
}

impl AxBackend for ScopedAxBackend {
    fn apply_frame(&mut self, _cmd: &FrameCommand) -> AxCompletion {
        AxCompletion::FencedNoCall {
            reason: "scoped frame requires bound authority; refusing".to_owned(),
        }
    }

    /// Worker path: `ticket` names the slot's single bound in-flight
    /// transaction, checked between legs and before a setter rejoin. The
    /// worker binds it immediately before this call and retires it when the
    /// call returns, so no publication can land between the check and the
    /// native transaction without latching a fence cause.
    fn apply_frame_bound(&mut self, cmd: &FrameCommand, ticket: u64) -> AxCompletion {
        // SIZE → POSITION → SIZE, with the complete native fences and
        // fresh readback for each leg. A refusal before any AX setter
        // contributes no attempt evidence.
        use std::time::Instant;
        let start = Instant::now();
        let elapsed_ms = || start.elapsed().as_millis().min(u128::from(u64::MAX)) as u64;
        if cmd.pid != self.pid {
            // A stale command never reaches a setter: typed pre-call
            // refusal, never attempt evidence for core policy.
            return AxCompletion::FencedNoCall {
                reason: "pid mismatch (stale command)".to_owned(),
            };
        }
        let frame = AxFrame {
            x: f64::from(cmd.x),
            y: f64::from(cmd.y),
            w: f64::from(cmd.w),
            h: f64::from(cmd.h),
        };
        #[cfg(target_os = "macos")]
        {
            let hook = match self.hook() {
                Ok(hook) => hook,
                Err(reason) => {
                    return AxCompletion::FencedNoCall { reason };
                }
            };
            let Some(ctx) = hook.cell.load() else {
                return AxCompletion::FencedNoCall {
                    reason: "native context cleared; refusing".to_owned(),
                };
            };
            // The worker bound this transaction's ticket immediately before
            // the call; the gates re-read its latched cause between legs.
            // An unbound caller cannot enter this native actuation path.
            let gates = native::NativeGates::for_op(
                self.pid,
                cmd.wid,
                &self.identity,
                &hook,
                cmd.domain.clone(),
                Some(ticket),
                self.scope.is_unscoped(),
            );
            let mut setter = native::NativeSetter::new(self.pid, cmd.wid);
            let (completion, report) = apply_scoped_frame(
                &self.scope,
                &self.identity,
                &gates,
                &mut setter,
                self.pid,
                cmd.wid,
                &frame,
                cmd.topology_revision,
                elapsed_ms(),
            );
            let _ = ctx;
            // Frame-set boundary: the log carries the ACTUAL exact AX
            // readback, never the request alone. `outcome` is dispatch
            // truth (each leg succeeded or was provably redundant); `exact`
            // is observed truth (readback equals the request). A dispatch success with
            // `exact=false` (or an unreadable readback) is not arrival -
            // arrival is proven only by a later owned-snapshot join.
            // Token-only: IDs, revision, geometry, outcome and fence causes.
            let requested_xywh = (cmd.x, cmd.y, cmd.w, cmd.h);
            let readback_xywh = report
                .readback
                .map(|f| (f.x as i32, f.y as i32, f.w as i32, f.h as i32));
            let outcome = match &completion {
                AxCompletion::Applied { .. } => "applied",
                AxCompletion::PartialApplied { .. } => "partial-applied",
                AxCompletion::Failed { .. } => "failed",
                AxCompletion::FencedNoCall { .. } => "fenced",
                AxCompletion::Timeout { .. } => "timeout",
            };
            eprintln!(
                "{}",
                format_frame_set_line(
                    self.pid,
                    cmd.wid,
                    cmd.topology_revision,
                    requested_xywh,
                    readback_xywh,
                    outcome,
                    readback_xywh == Some(requested_xywh),
                    elapsed_ms(),
                    crate::input_eligibility::now_ms(),
                    setter.legs(&report),
                    gates.fence_witness(),
                )
            );
            completion
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = frame;
            let _ = elapsed_ms();
            let _ = ticket;
            AxCompletion::FencedNoCall {
                reason: "frame actuation is macOS-only".to_owned(),
            }
        }
    }

    fn snapshot(&mut self) -> Result<Vec<ObservedWindow>, String> {
        Err(format!(
            "pid {}: scoped backend requires snapshot_scoped (metadataless reads cannot home)",
            self.pid
        ))
    }

    fn bind_effect_hook(&mut self, hook: &crate::runtime_backend::EffectHook) {
        self.hook = Some(hook.clone());
    }

    fn snapshot_scoped(&mut self) -> Result<crate::runtime_types::ScopedBackendSnapshot, String> {
        let hook = self.hook()?;
        let Some(ctx) = hook.cell.load() else {
            return Err(format!(
                "pid {}: native context cleared; refusing snapshot",
                self.pid
            ));
        };
        #[cfg(target_os = "macos")]
        {
            self.snapshot_scoped_native(&ctx)
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = ctx;
            Err(format!(
                "pid {}: scoped snapshots are macOS-only; use offline fakes",
                self.pid
            ))
        }
    }

    fn poll_scoped(
        &mut self,
        stop: &AtomicBool,
    ) -> Option<Result<crate::runtime_types::ScopedBackendSnapshot, String>> {
        #[cfg(target_os = "macos")]
        {
            self.poll_scoped_native(stop)
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = stop;
            None
        }
    }

    fn attach_worker_wake(&mut self, wake: crate::ffi::MainWakeSignal) {
        #[cfg(target_os = "macos")]
        {
            self.worker_wake = Some(wake);
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = wake;
        }
    }

    fn next_poll_deadline(&self) -> Option<std::time::Instant> {
        #[cfg(target_os = "macos")]
        {
            self.next_poll_deadline_native()
        }
        #[cfg(not(target_os = "macos"))]
        {
            None
        }
    }

    fn dispatch_focus(&mut self, cmd: &FocusCommand) -> AxCompletion {
        #[cfg(target_os = "macos")]
        {
            self.dispatch_focus_native(cmd)
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = cmd;
            AxCompletion::Failed {
                reason: "focus dispatch is macOS-only".to_owned(),
            }
        }
    }

    fn selected_focus_evidence(&mut self) -> Option<(u32, Option<u32>)> {
        #[cfg(target_os = "macos")]
        {
            crate::ffi::ax_selected_focus_evidence()
                .ok()
                .and_then(|evidence| match evidence.route {
                    crate::ffi::PreimageRoute::SlpsFrontDirectMain => None,
                    _ => u32::try_from(evidence.pid)
                        .ok()
                        .map(|pid| (pid, evidence.wid)),
                })
        }
        #[cfg(not(target_os = "macos"))]
        {
            None
        }
    }

    /// Ordered bracket reads for arrival capture on THIS owning thread (one
    /// [`crate::runtime_types::BracketRead`] per requested window: the
    /// identity join, before legs, Space membership, frame, after legs — in
    /// that order). Only the requested `wids` are read (bounded by the frozen
    /// member set, never a whole-inventory scan). Facts only, never a
    /// readiness verdict: unreadable legs stay `None`/empty and unattested
    /// owners stay `None` (the caller omits those members, never a guessed
    /// home or frame).
    fn capture_brackets(&mut self, wids: &[u32]) -> Vec<crate::runtime_types::BracketRead> {
        #[cfg(target_os = "macos")]
        {
            self.capture_brackets_native(wids)
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = wids;
            Vec::new()
        }
    }

    /// Read-only detached-membership proof from the exact anchor retained for
    /// this member (macOS). This path never enumerates `AXWindows`, so an
    /// off-Space fullscreen member that the current listing omits still
    /// proves against its retained anchor, a fresh identity check, fresh CG
    /// geometry, and fresh SLS membership.
    fn read_retained_membership(&mut self, wid: u32) -> Option<crate::runtime_types::BracketRead> {
        #[cfg(target_os = "macos")]
        {
            self.read_retained_membership_native(wid)
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = wid;
            None
        }
    }
}

/// Native scoped owner reads over live FFI (macOS only): the [`TileGates`]
/// plus [`AxSetter`] implementation behind [`ScopedAxBackend`]. Constructed
/// fresh per operation on the owning thread; no per-leg element outlives
/// one fence check plus its legs except the exact anchor handles retained in
/// `AxSubjectAnchors` (same owner thread, never sent elsewhere).
/// Title-free throughout; reasons name OS statuses only.
#[cfg(target_os = "macos")]
mod native {
    use super::*;
    use crate::ffi::{
        AxElement, ax_fullscreen_state, ax_get_frame, ax_raise, ax_set_focused_window,
        ax_set_messaging_timeout, ax_set_position, ax_set_size, ax_window_id,
    };
    use crate::runtime_types::AX_CALL_TIMEOUT;

    fn messaging_secs() -> f32 {
        AX_CALL_TIMEOUT.as_secs_f32().max(0.5)
    }

    impl super::ScopedAxBackend {
        pub(super) fn snapshot_scoped_native(
            &mut self,
            ctx: &Arc<NativeContext>,
        ) -> Result<ScopedBackendSnapshot, String> {
            use crate::native_facts::{read_app_facts, read_app_window_facts_retaining};

            // Whole-read refusal on the first gap (classification or
            // per-read legs): an incomplete read never publishes as a
            // complete replacement (which would invent destruction). The
            // retaining read returns the EXACT handles from this same
            // enumeration for the snapshot caption probe and anchor
            // admission below (no second join).
            let (outcome, retained) = read_app_window_facts_retaining(self.pid)?;
            // Owner-thread app facts: the same `NSRunningApplication`
            // model reads as the main-thread supplier (justified
            // off-main exception); hide/policy dynamics need fresh reads.
            let app_facts = read_app_facts(self.pid)?;
            // Per-window subscription sync on the facts just read (same
            // shape as the Phase 1 backend's `read_observed`): newly
            // observed windows join (minimize/deminimize/destroyed/move/
            // resize watches), gone windows leave. Without this the
            // window-level set is never installed in the tile path, so
            // minimize/close deliver zero observations. A failed sync
            // reports honestly and publishes nothing (retained state
            // preserved) — a failed subscription is never assumed success.
            if let Some(observer) = self.observer.as_mut() {
                // A positively read non-standard auxiliary is not a
                // snapshot member (see `build_scoped_snapshot`), so it
                // never joins the window-level watch set either.
                let wids: Vec<u32> = outcome
                    .windows
                    .iter()
                    .filter(|w| !w.is_nonstandard_auxiliary())
                    .map(|w| w.wid)
                    .collect();
                observer
                    .sync_windows(&wids, messaging_secs())
                    .map_err(|reason| format!("subscription sync pid {}: {reason}", self.pid))?;
            }
            // Observer focus (app-local; global gating happens engine-side
            // on worker-stamped evidence) plus its CG ownership join.
            let (focused_wid, focus_cg_owned) = match self.observer.as_ref() {
                Some(observer) => {
                    let wid = observer.focused_wid(messaging_secs());
                    let owned = wid
                        .map(|w| {
                            crate::ffi::cg_window_list_basic()
                                .map(|list| {
                                    list.iter()
                                        .any(|entry| entry.wid == w && entry.pid == self.pid)
                                })
                                .unwrap_or(false)
                        })
                        .unwrap_or(false);
                    (wid, owned)
                }
                None => (None, false),
            };
            // One membership read per live window, shared by the published
            // meta row and the derived borderless rule. The caption probe
            // reuses the EXACT retained handles from the same enumeration
            // and is paid only for an exact full-display candidate on an
            // exact readable user home.
            let spaces_of = |wid: u32| crate::ffi::sls_spaces_for_window(wid);
            let caption_present = |wid: u32| {
                retained
                    .iter()
                    .find(|(retained_wid, _)| *retained_wid == wid)
                    .map(|(_, window)| crate::native_facts::live_caption_controls_present(window))
            };
            let mut snapshot = build_scoped_snapshot(
                self.pid,
                ctx.revision,
                &outcome,
                &app_facts,
                &spaces_of,
                &ctx.domains,
                &caption_present,
                focused_wid,
                focus_cg_owned,
                false,
            )?;
            // Exact-subject anchor admission (owner thread only): this read
            // is genuine (complete AX legs plus a successful build), so its
            // EXACT retained handles anchor future captures. Never
            // overwrites, never rebinds tombstones, evicts only proven
            // closes (complete CG oracle minus the wid), and withholds when
            // the total live-plus-tombstone memory is full: a wid with no
            // anchor withholds its captures, never a guessed owner. Handles
            // stay on this owner thread, never sent elsewhere.
            {
                let cg_owned: BTreeSet<u32> = outcome.cg_owner_wids.iter().copied().collect();
                self.ax_anchors
                    .note_genuine_snapshot(retained, outcome.cg_complete, &cg_owned);
            }
            // Exact retained-anchor proof for AX-omitted, typed detached
            // singletons. `cg_alive` already names only AX-absent CG-owned
            // wids; this reuses the selection-side owner read (bound
            // identity, exact anchor WID, positive AX fullscreen and
            // not-minimized, fresh unique layer-0 CG row, fresh singleton
            // SLS) without a write. The production capability constant
            // keeps every extra read off; without it (or without a typed
            // singleton/anchor) the detail keeps the old same-SID refresh
            // semantics. An attempted read that fails stays `Refused`
            // (fail closed), never silently downgraded to `NotAttempted`.
            if crate::world_connection::DETACHED_FULLSCREEN_VIEW
                && snapshot.revision == ctx.revision
                && snapshot.cg_complete
            {
                for detail in &mut snapshot.cg_alive {
                    let Some(sid) = detail.singleton() else {
                        continue;
                    };
                    if ctx.detached_owner(sid).is_none()
                        || detail.layer != 0
                        || !detail.frame_live()
                        || self.ax_anchors.retained(detail.wid).is_none()
                    {
                        continue;
                    }
                    let proved = self
                        .read_retained_membership_native(detail.wid)
                        .is_some_and(|read| {
                            read.wid == detail.wid
                                && read.owner_pid == Some(self.pid)
                                && read.spaces.len() == 1
                                && read.spaces[0] == sid
                        });
                    detail.retained = if proved {
                        crate::runtime_types::RetainedFullscreenRead::Proved
                    } else {
                        crate::runtime_types::RetainedFullscreenRead::Refused
                    };
                }
            }
            // Bounded selected-oracle focus leg on THIS owning thread (never
            // the main thread, which performs no AX reads): the worker
            // stamps it over the evidence `ax_focus` slot at send time. The
            // selected SLPS+direct read only — production never consults
            // the raw system-wide leg (`ffi::ax_focused_preimage_detailed`,
            // diagnostic-only) nor the experimental diagnostic fallback
            // (`ffi::ax_focused_preimage_evidence`, behind
            // `focus-diagnose --fallback`, unproven and lacking acceptance),
            // and `AXFrontmost` never gates. `None` is honest unknown
            // (withholds promotion, never a claim). The main-fallback route
            // never proves foreground: it maps to unknown, never to bound
            // and never to windowless none. Only the focused route with a
            // wid promotes, and only genuine NoValue on both legs (Ok with
            // `wid: None`) proves windowless.
            snapshot.sys_focus =
                crate::ffi::ax_selected_focus_evidence()
                    .ok()
                    .and_then(|evidence| match evidence.route {
                        crate::ffi::PreimageRoute::SlpsFrontDirectMain => None,
                        _ => Some((evidence.pid as u32, evidence.wid)),
                    });
            // Border publish (best-effort side channel, never fails the
            // observation): ONLY this owner's bound PID, focused-window
            // facts from the outcome just read above (frame, AX/CG/app
            // facts, Space membership). A missing join anywhere publishes
            // `window: None` (unknown hides tick-side) rather than a
            // guessed target; classifier-excluded shapes keep their facts
            // here (the tick-side mapper hides them with a reason) while
            // Space membership falls back to one direct read. Placement
            // truth (engine plan membership, including ToggleFloat) is a
            // tick-side join in `tile` — never a second classifier call
            // here: disposition is eligibility, not placement.
            if let Some(store) = self.border.as_ref() {
                let window = snapshot.focused_wid.and_then(|wid| {
                    let facts = outcome.windows.iter().find(|w| w.wid == wid)?;
                    let frame = facts.frame?;
                    let ax = facts.to_ax_facts(false)?;
                    let cg = facts.to_cg_facts()?;
                    let app = app_facts.to_app_facts();
                    let spaces = snapshot
                        .meta
                        .iter()
                        .find(|m| m.wid == wid)
                        .map(|m| m.spaces.clone())
                        .or_else(|| {
                            #[cfg(target_os = "macos")]
                            {
                                crate::ffi::sls_spaces_for_window(wid).ok()
                            }
                            #[cfg(not(target_os = "macos"))]
                            {
                                None
                            }
                        })?;
                    Some(crate::border_runtime::BorderWindowFacts {
                        wid,
                        frame,
                        ax,
                        cg,
                        app,
                        spaces,
                    })
                });
                store.publish_app(crate::border_runtime::BorderAppRecord {
                    pid: self.pid,
                    bundle: self.identity.bundle.clone(),
                    focused_wid: snapshot.focused_wid,
                    selected: snapshot.sys_focus,
                    window,
                    revision: ctx.revision,
                    updated_ms: store.now_ms(),
                });
            }
            Ok(snapshot)
        }

        pub(super) fn poll_scoped_native(
            &mut self,
            stop: &AtomicBool,
        ) -> Option<Result<ScopedBackendSnapshot, String>> {
            use std::sync::atomic::Ordering;
            if stop.load(Ordering::SeqCst) {
                return None;
            }
            let hook = match self.hook() {
                Ok(hook) => hook,
                Err(reason) => return Some(Err(reason)),
            };
            // Pair the context with its invalidation generation under one
            // cell lock (brief; no AX): a revision-changing publication or
            // a verified arrival since the last consumed generation
            // requests one whole-owner reread on this pump, even when the
            // backstop is silent and the revision is unchanged.
            let (ctx, generation) = hook.cell.load_versioned();
            let (generation_changed, seen) =
                super::consume_reread_generation(self.reread_seen_generation, generation);
            let Some(ctx) = ctx else {
                // A cleared cell refuses (existing fence); the loss is
                // still consumed once so it never re-requests on retry.
                // Invalidated context also disarms bounded close
                // recovery fully (no stale arm survives a clear).
                self.close_recovery.clear();
                self.reread_seen_generation = Some(seen);
                return Some(Err(format!(
                    "pid {}: native context cleared; refusing poll",
                    self.pid
                )));
            };
            // Backstop clock origin: first poll entry pins the epoch;
            // millisecond offsets stay on this owner thread.
            let origin = *self
                .backstop_origin
                .get_or_insert_with(std::time::Instant::now);
            let now_ms = origin.elapsed().as_millis().min(u128::from(u64::MAX)) as u64;
            // Lazy observer creation inside the owner thread
            // (thread-affine). Creation failure reports honestly (fail
            // closed) rather than claiming an empty stream.
            if self.observer.is_none() {
                if !super::observer_registration_attempt_due(
                    self.observer_retry_at,
                    std::time::Instant::now(),
                    hook.cell.game_paused(),
                ) {
                    return None;
                }
                match crate::ffi::Phase1Observer::create(
                    self.pid as i32,
                    messaging_secs(),
                    self.worker_wake.clone(),
                ) {
                    Ok(observer) => {
                        self.observer = Some(observer);
                        self.observer_retry_at = None;
                        // Initial sync regardless of notification: static
                        // window sets need subscriptions now, not on the
                        // next app-level event (which may never come). The
                        // snapshot path syncs the window-level watches.
                        eprintln!(
                            "{}",
                            super::format_scoped_reread_line(
                                self.pid,
                                "initial",
                                crate::input_eligibility::now_ms()
                            )
                        );
                        // The initial read settles both marks: the
                        // generation is adopted (startup already published)
                        // and the revision anchors arrival attribution.
                        self.reread_seen_generation = Some(seen);
                        self.last_poll_revision = Some(ctx.revision);
                        let snap = crate::diag_cause::enabled().then(crate::diag_cause::next_snap);
                        if let Some(snap) = snap {
                            crate::diag_cause::emit_close_trigger(
                                self.pid,
                                "initial",
                                ctx.revision,
                                false,
                            );
                            crate::diag_cause::emit_snap_start(
                                snap,
                                self.pid,
                                ctx.revision,
                                "initial",
                            );
                        }
                        let result = self.snapshot_scoped_native(&ctx);
                        if let Some(snap) = snap {
                            crate::diag_cause::emit_snap_end(
                                snap,
                                self.pid,
                                if result.is_err() { "err" } else { "ok" },
                                result
                                    .as_ref()
                                    .err()
                                    .map_or("-", |reason| crate::diag_cause::diag_cause(reason)),
                            );
                        }
                        self.note_backstop_read(now_ms, result.is_err());
                        return Some(result);
                    }
                    Err(reason) => {
                        // Fail closed and consume the bump; unrelated
                        // wakes must not advance this retry deadline.
                        self.reread_seen_generation = Some(seen);
                        self.observer_retry_at = Some(
                            std::time::Instant::now() + super::OBSERVER_REGISTRATION_RETRY_INTERVAL,
                        );
                        return Some(Err(reason));
                    }
                }
            }
            let observer = self.observer.as_mut().expect("created above");
            // Notifications are delivered while this owner parks in its
            // runloop; the callback poked that wake after bumping the
            // sticky count. No source pump happens here.
            let notified = observer.take_notified() > 0;
            if stop.load(Ordering::SeqCst) {
                return None;
            }
            // Observer notifications trigger rereads (the notification
            // itself carries no window data, only the wake to re-read); a
            // consumed invalidation bump rereads too - a changed topology
            // revision immediately, or a verified arrival even at an
            // unchanged revision. Silence past one interval rereads anyway
            // (bounded backstop for lost/unsupported notifications), with
            // the same cadence of backoff after a failed reread. Unchanged
            // rereads never republish: the worker drops equal snapshots, so
            // this cannot storm. Stop withholds everything.
            // Game pause suspends only the periodic leg: the periodic
            // scoped AX backstop never runs while paused; notification and
            // generation/topology event truths below stay intact.
            let game_paused = hook.cell.game_paused();
            let periodic_due = super::periodic_backstop_due(
                game_paused,
                stop.load(Ordering::SeqCst),
                now_ms,
                self.backstop_last_read_ms,
                self.backstop_last_failure_ms,
                super::SCOPED_BACKSTOP_INTERVAL
                    .as_millis()
                    .min(u128::from(u64::MAX)) as u64,
            );
            let never_read =
                self.backstop_last_read_ms.is_none() && self.backstop_last_failure_ms.is_none();
            let revision_changed = self
                .last_poll_revision
                .is_none_or(|last| last != ctx.revision);
            let event_trigger = super::select_scoped_reread_trigger(
                notified,
                generation_changed,
                revision_changed,
                periodic_due,
                never_read,
            );
            // Bounded close recovery gated on the exact held entry
            // the engine published for this PID (fenced to THIS launch
            // generation + current context revision):
            // - Current: sync arms to the held set (continuing holds
            //   keep spent attempts; no refill).
            // - Missing (authoritative no-hold: never published,
            //   emptied, terminated, or context-cleared): CLEAR the
            //   scheduler — a same-revision clear/republication can
            //   never resurrect a pre-clear arm.
            // - Stale (entry fenced to an older generation/revision):
            //   arms and budgets are retained but ALL periodic CG
            //   due/deadline activity is suspended until a fresh
            //   acceptance republishes a current entry.
            // Event/generation truths win outright: an event turn
            // never spends a CG attempt. Only a due, event-free,
            // unsuspended turn performs the existing complete CG
            // owned-ID query — still-owned or unreadable spends the
            // attempt and stops here (no AX read, no snapshot, no
            // close claimed); first actual disappearance falls through
            // to the ONE normal complete snapshot below.
            let held = hook.cell.cg_held(self.pid);
            let held_stale =
                match super::cg_held_gate(held.as_deref(), hook.generation, ctx.revision) {
                    super::CgHeldGate::Missing => {
                        self.close_recovery.clear();
                        false
                    }
                    super::CgHeldGate::Current(wids) => {
                        self.close_recovery.sync(wids, now_ms);
                        false
                    }
                    super::CgHeldGate::Stale => true,
                };
            let recovery_suspended = game_paused || held_stale;
            let trigger = match self.close_recovery.due_action(
                now_ms,
                recovery_suspended,
                event_trigger.is_some(),
            ) {
                super::CloseRecoveryAction::Wait => event_trigger,
                super::CloseRecoveryAction::QueryCg(due) => {
                    if stop.load(Ordering::SeqCst) {
                        return None;
                    }
                    let cg_result = crate::ffi::cg_window_list_basic();
                    let (cg_complete, cg_owned) =
                        crate::native_facts::cg_owner_inventory(self.pid, &cg_result);
                    match self
                        .close_recovery
                        .record_cg_query(now_ms, &due, cg_complete, &cg_owned)
                    {
                        super::CloseRecoveryOutcome::StillOwned => return None,
                        super::CloseRecoveryOutcome::Disappeared(_) => Some("cg-close-recovery"),
                    }
                }
            }?;
            // Scoped reread boundary: name the trigger so a baseline can
            // tell a notification-driven reread from the silence backstop,
            // a topology publication, or a verified arrival.
            // Token-only (pid plus trigger plus the process-common clock,
            // comparable across the send-effect owner lines; the owner-local
            // backstop clock stays on the backstop arithmetic above, never
            // on this line).
            eprintln!(
                "{}",
                super::format_scoped_reread_line(
                    self.pid,
                    trigger,
                    crate::input_eligibility::now_ms()
                )
            );
            // Consume the bump with the reread: a burst rereads once and a
            // failed reread never replays - the backstop recovers and only
            // a new bump rereads again.
            self.reread_seen_generation = Some(seen);
            self.last_poll_revision = Some(ctx.revision);
            let snap = crate::diag_cause::enabled().then(crate::diag_cause::next_snap);
            if let Some(snap) = snap {
                crate::diag_cause::emit_close_trigger(self.pid, trigger, ctx.revision, notified);
                crate::diag_cause::emit_snap_start(snap, self.pid, ctx.revision, trigger);
            }
            let result = self.snapshot_scoped_native(&ctx);
            if let Some(snap) = snap {
                crate::diag_cause::emit_snap_end(
                    snap,
                    self.pid,
                    if result.is_err() { "err" } else { "ok" },
                    result
                        .as_ref()
                        .err()
                        .map_or("-", |reason| crate::diag_cause::diag_cause(reason)),
                );
            }
            self.note_backstop_read(now_ms, result.is_err());
            Some(result)
        }

        /// Absolute instant of the next poll this backend needs without any
        /// external event. Observer-registration failure parks until its
        /// honest recovery instant; a registered observer parks until the
        /// earliest of the genuine silent-source backstop deadline (last
        /// completed read or failure plus one interval) and any armed
        /// bounded close-recovery deadline (+50/+100/+200 ms CG rechecks
        /// for exact held WIDs). While the focused-fullscreen game pause
        /// is active no periodic deadline exists at all (backstop,
        /// observer retry, and recovery all suspend until an event or
        /// the pause edge wakes the owner). No context or no completed
        /// attempt means nothing to backstop: the next poll is
        /// event-driven only.
        pub(super) fn next_poll_deadline_native(&self) -> Option<std::time::Instant> {
            if self.observer.is_none() {
                let hook = self.hook.as_ref()?;
                let paused = hook.cell.game_paused();
                let has_native_context = !paused && hook.cell.load().is_some();
                return super::observer_retry_poll_deadline(
                    paused,
                    has_native_context,
                    self.observer_retry_at,
                );
            }
            let hook = self.hook.as_ref()?;
            let paused = hook.cell.game_paused();
            let ctx = hook.cell.load()?;
            let origin = self.backstop_origin?;
            let interval_ms = super::SCOPED_BACKSTOP_INTERVAL
                .as_millis()
                .min(u128::from(u64::MAX)) as u64;
            let backstop_ms = match (self.backstop_last_read_ms, self.backstop_last_failure_ms) {
                (None, None) => None,
                (Some(read), None) => Some(read.saturating_add(interval_ms)),
                (None, Some(failed)) | (Some(_), Some(failed)) => {
                    Some(failed.saturating_add(interval_ms))
                }
            };
            // Periodic CG recovery deadline exists only behind a
            // CURRENT held entry: stale-fenced arms retain their
            // budget but park deadline-free (the ordinary backstop/
            // event wake produces the fresh acceptance), and a
            // missing entry means no hold (the next poll clears any
            // retained arms before anything could fire).
            let held = hook.cell.cg_held(self.pid);
            let held_current = matches!(
                super::cg_held_gate(held.as_deref(), hook.generation, ctx.revision),
                super::CgHeldGate::Current(_)
            );
            let recovery_ms = self
                .close_recovery
                .next_deadline_ms(paused || !held_current);
            super::poll_deadline_ms(paused, backstop_ms, recovery_ms)
                .map(|due_ms| origin + std::time::Duration::from_millis(due_ms))
        }

        /// Record one completed poll reread for the backstop clock: success
        /// advances the read mark and clears failure backoff; failure marks
        /// backoff at the same cadence (never a fast retry).
        fn note_backstop_read(&mut self, now_ms: u64, failed: bool) {
            if failed {
                self.backstop_last_failure_ms = Some(now_ms);
            } else {
                self.backstop_last_read_ms = Some(now_ms);
                self.backstop_last_failure_ms = None;
            }
        }

        pub(super) fn dispatch_focus_native(&mut self, cmd: &FocusCommand) -> AxCompletion {
            use std::time::Instant;
            let start = Instant::now();
            let elapsed_ms = || start.elapsed().as_millis().min(u128::from(u64::MAX)) as u64;
            if cmd.pid != self.pid {
                return AxCompletion::Failed {
                    reason: "pid mismatch (stale command)".to_owned(),
                };
            }
            if cmd.wid == 0 {
                return AxCompletion::Failed {
                    reason: "refusing window id 0".to_owned(),
                };
            }
            let hook = match self.hook() {
                Ok(hook) => hook,
                Err(reason) => {
                    return AxCompletion::Failed { reason };
                }
            };
            let Some(ctx) = hook.cell.load() else {
                return AxCompletion::Failed {
                    reason: "no native context published; refusing".to_owned(),
                };
            };
            if cmd.revision != ctx.revision {
                return AxCompletion::Failed {
                    reason: "topology revision drift; superseded".to_owned(),
                };
            }
            let target = cmd.close.as_ref().map(|c| c.domain.clone());
            let gates = NativeGates::for_op(
                self.pid,
                cmd.wid,
                &self.identity,
                &hook,
                target,
                None,
                self.scope.is_unscoped(),
            );
            if let Err(reason) = fence_scoped_focus(
                &self.scope,
                &self.identity,
                &gates,
                self.pid,
                cmd.wid,
                cmd.revision,
                cmd.cause(),
            ) {
                emit_native_window_write(
                    self.pid,
                    cmd.wid,
                    NativeWriteKind::Focus,
                    NativeWriteOutcome::FencedNoCall,
                );
                return AxCompletion::FencedNoCall { reason };
            }
            let mut setter = NativeSetter::new(self.pid, cmd.wid);
            let focus_clock = crate::stage_timing::PhaseClock::start();
            let outcome = match setter.set_focus(cmd.wid, cmd.route) {
                Ok(()) => AxCompletion::Applied {
                    elapsed_ms: elapsed_ms(),
                    // Focus writes carry no frame readback.
                    readback_xywh: None,
                },
                Err(reason) => AxCompletion::Failed { reason },
            };
            crate::stage_timing::add_ax_focus(focus_clock.elapsed(), 1);
            outcome
        }

        /// Ordered bracket reads for arrival capture on the owning thread
        /// (one [`crate::runtime_types::BracketRead`] per requested wid, in
        /// request order, never truncated): per window, the AX application
        /// enumeration plus window-id join (lifetime BEFORE), the first
        /// `AXMinimized`/owner-hidden legs, a fresh SLS Space-membership
        /// read, a fresh AX frame read, the final `AXMinimized`/owner-hidden
        /// legs on the SAME joined element, then the window-server owner
        /// join (lifetime AFTER). Facts only, never a verdict: every leg is
        /// attempted in order and unreadable legs stay `None`/empty (never
        /// guessed), no window is omitted (the caller omits unattested
        /// members), and `owner_pid` is `Some(pid)` only when the AX join
        /// AND the same-element re-verify AND the CG owner join all attest
        /// exactly this `(pid, wid)` AND the bound process identity still
        /// revalidates live (bundle/executable/launch-date, sampled once per
        /// batch before any AX join, mirroring the effect gates; refusal
        /// leaves every row unattested and the caller omits those members).
        /// Visibility-before/after alone can never attest a reused wid, and
        /// one post-hoc CG match alone never suffices either. A finite messaging timeout is set before every
        /// AX join/read; a refused timeout fails that leg, never an
        /// unbounded read.
        pub(super) fn capture_brackets_native(
            &self,
            wids: &[u32],
        ) -> Vec<crate::runtime_types::BracketRead> {
            use crate::ffi::{
                app_hidden_for_pid, ax_bool_attribute, ax_get_frame, ax_window_id,
                cg_window_list_basic, sls_spaces_for_window,
            };
            use crate::runtime_types::BracketRead;

            let pid_i32 = i32::try_from(self.pid).ok();
            // Process-identity fence ONCE per batch BEFORE any AX join
            // (PID-reuse fence: the numeric pid may have been recycled for
            // a new process since bind; bundle/executable/launch-date must
            // still match exactly). Refusal fails the whole batch closed:
            // every row below rides unattested and the caller omits those
            // members. A reuse racing the batch is TOCTOU, same as every
            // other fence.
            let live = (self.pid > 1 && self.pid <= i32::MAX as u32)
                .then(|| crate::ffi::ns_app_identity_for_pid(self.pid as i32));
            let (live_bundle, live_exe, live_start) = match &live {
                Some(id) => (
                    id.bundle.as_deref(),
                    id.exe.as_deref().unwrap_or_default(),
                    id.launch_date.as_deref().unwrap_or_default(),
                ),
                None => (None, "", ""),
            };
            let unscoped = self.scope.is_unscoped();
            let mut out = Vec::with_capacity(wids.len());
            for &wid in wids {
                // Lifetime BEFORE: fresh AX enumeration plus window-id join
                // with a finite messaging timeout before every leg. `None`
                // (identity refusal, out-of-range pid, no element, unset
                // timeout, unjoined wid) degrades every AX leg below to
                // `None` without skipping the row.
                let window = if live.is_some() {
                    pid_i32.and_then(|_| join_window_element(self.pid, wid).ok())
                } else {
                    None
                };
                let before_minimized = window
                    .as_ref()
                    .and_then(|joined| ax_bool_attribute(joined, "AXMinimized").ok());
                let before_hidden = live
                    .as_ref()
                    .and_then(|_| pid_i32.and_then(|pid| app_hidden_for_pid(pid).ok()));
                // Fresh live SLS membership between the visibility legs
                // (empty = unreadable/unknown, never "no Space").
                let spaces = sls_spaces_for_window(wid).unwrap_or_default();
                // Fresh native frame between the visibility legs (`None`
                // when unreadable or degenerate — never a guessed rect).
                let frame = window
                    .as_ref()
                    .and_then(|joined| ax_get_frame(joined).ok())
                    .and_then(|read| {
                        let rect = (read.x as i32, read.y as i32, read.w as i32, read.h as i32);
                        if rect.2 > 0 && rect.3 > 0 {
                            Some(rect)
                        } else {
                            None
                        }
                    });
                // After legs on the SAME joined element (each a fresh read).
                let after_minimized = window
                    .as_ref()
                    .and_then(|joined| ax_bool_attribute(joined, "AXMinimized").ok());
                let after_hidden = live
                    .as_ref()
                    .and_then(|_| pid_i32.and_then(|pid| app_hidden_for_pid(pid).ok()));
                // Lifetime AFTER: the same-element window-id re-verify plus
                // the window-server owner join (`wid` still owned by exactly
                // `pid`), plus the batch-sampled process-identity
                // revalidation above. All three must attest alongside the
                // BEFORE join; anything else leaves `owner_pid` unattested.
                let ax_after = window.as_ref().and_then(ax_window_id) == Some(wid);
                let cg_owned = live.is_some()
                    && cg_window_list_basic()
                        .map(|list| {
                            list.iter()
                                .any(|entry| entry.wid == wid && entry.pid == self.pid)
                        })
                        .unwrap_or(false);
                // Exact-subject anchor fence BEFORE the owner join: the
                // freshly joined element must be `CFEqual` to the anchor
                // retained from a genuine snapshot/admission. No anchor, a
                // tombstoned wid, or a different subject (reused `(pid, wid)`)
                // leaves the row unattested and the caller omits the member.
                // The capture path never binds or replaces anchors.
                let anchor_ok = window
                    .as_ref()
                    .is_some_and(|fresh| self.ax_anchors.allows(wid, Some(fresh)));
                out.push(BracketRead {
                    wid,
                    owner_pid: if anchor_ok {
                        super::attest_capture_owner(
                            &self.identity,
                            unscoped,
                            self.pid,
                            live_bundle,
                            live_exe,
                            live_start,
                            ax_after,
                            cg_owned,
                        )
                    } else {
                        None
                    },
                    before_minimized,
                    before_hidden,
                    spaces,
                    frame,
                    after_minimized,
                    after_hidden,
                });
            }
            out
        }

        /// Read-only detached-membership proof on the owning thread for one
        /// member retained by a genuine snapshot/admission. Deliberately NOT
        /// `capture_brackets`: that path re-enumerates `AXWindows`, which
        /// omits a true fullscreen member once it is off the current Space
        /// (capture3 Away listed only the windowed sibling). Here the exact
        /// retained anchor supplies the subject identity; the proof also
        /// requires the fresh process identity to still match the bound
        /// lifetime, fresh unique layer-0 CG geometry (on-screen is never
        /// required), and fresh readable SLS membership. Any read gap, a
        /// tombstoned/missing anchor, a replaced subject, `fullscreen !=
        /// true`, or `AXMinimized != false` refuses (`None`), and the
        /// requester turns that into an error rather than a guessed home.
        pub(super) fn read_retained_membership_native(
            &self,
            wid: u32,
        ) -> Option<crate::runtime_types::BracketRead> {
            use crate::ffi::{
                app_hidden_for_pid, ax_bool_attribute, ax_fullscreen_state, ax_get_frame,
                ax_window_id, cg_window_list_basic, ns_app_identity_for_pid, sls_spaces_for_window,
            };

            if self.pid <= 1 || self.pid > i32::MAX as u32 {
                return None;
            }
            // Only an anchor admitted by a genuine snapshot can prove this
            // member: never a bare `(pid, wid)` request, never a tombstone.
            let anchor = self.ax_anchors.retained(wid)?;
            // The anchor is retained across Space changes, so its lifetime
            // owner must still be the same live process. A recycle refuses
            // before any anchor read.
            let live = ns_app_identity_for_pid(self.pid as i32);
            let live_exe = live.exe.as_deref().unwrap_or_default();
            let live_start = live.launch_date.as_deref().unwrap_or_default();
            let revalidated = if self.scope.is_unscoped() {
                self.identity.revalidate_unscoped(
                    self.pid,
                    live.bundle.as_deref(),
                    live_exe,
                    live_start,
                )
            } else {
                self.identity
                    .revalidate(self.pid, live.bundle.as_deref(), live_exe, live_start)
            };
            if revalidated.is_err() {
                return None;
            }
            if ax_set_messaging_timeout(anchor, messaging_secs()) != 0 {
                return None;
            }

            let anchor_wid = ax_window_id(anchor);
            let fullscreen = ax_fullscreen_state(anchor).ok();
            let before_minimized = ax_bool_attribute(anchor, "AXMinimized").ok();
            let frame = ax_get_frame(anchor).ok().and_then(|read| {
                let rect = (read.x as i32, read.y as i32, read.w as i32, read.h as i32);
                (rect.2 > 0 && rect.3 > 0).then_some(rect)
            });
            let before_hidden = app_hidden_for_pid(self.pid as i32).ok();
            let cg = cg_window_list_basic().ok();
            let spaces = sls_spaces_for_window(wid).unwrap_or_default();
            // Final visibility legs on the SAME retained element.
            let after_minimized = ax_bool_attribute(anchor, "AXMinimized").ok();
            let after_hidden = app_hidden_for_pid(self.pid as i32).ok();

            let facts = super::RetainedMembershipFacts {
                // The identity fence above already refused on drift.
                identity_current: true,
                anchor: Some(super::RetainedAnchorFacts {
                    wid: anchor_wid,
                    fullscreen,
                    before_minimized,
                    after_minimized,
                }),
                cg: cg.as_deref(),
                spaces,
                frame,
                before_hidden,
                after_hidden,
            };
            super::classify_retained_membership(self.pid, wid, &facts)
        }
    }

    /// Join the exact window element (fresh per call): finite messaging
    /// timeout before the app join, the window list, and every candidate
    /// join; a refused timeout fails the join, never an unbounded read.
    /// The owned handle never escapes the calling operation.
    fn join_window_element(pid: u32, wid: u32) -> Result<AxElement, String> {
        if pid <= 1 || pid > i32::MAX as u32 {
            return Err(format!("refusing out-of-range pid {pid}"));
        }
        let Some(app) = AxElement::application(pid as i32) else {
            return Err(format!("pid {pid}: no AX element for pid"));
        };
        if ax_set_messaging_timeout(&app, messaging_secs()) != 0 {
            return Err(format!("pid {pid}: messaging timeout unset"));
        }
        let windows = app
            .windows()
            .map_err(|code| format!("pid {pid}: windows: {}", crate::ffi::ax_error_name(code)))?;
        let total = windows.len();
        let mut refused = 0usize;
        for window in windows.into_iter() {
            if ax_set_messaging_timeout(&window, messaging_secs()) != 0 {
                refused += 1;
                continue;
            }
            if ax_window_id(&window) == Some(wid) {
                if ax_set_messaging_timeout(&window, messaging_secs()) != 0 {
                    return Err(format!("pid {pid} wid {wid}: messaging timeout unset"));
                }
                return Ok(window);
            }
        }
        if refused > 0 && refused == total {
            return Err(format!(
                "pid {pid} wid {wid}: messaging timeout unset for all candidates"
            ));
        }
        Err(format!("pid {pid} wid {wid}: not joined to owned pid"))
    }

    /// Live gates for one scoped operation on the owning thread. The
    /// allowlist itself rides the fence call (shared with the effect
    /// boundary); the gates only supply fresh live reads. Every fence read
    /// goes to the live source — revision from the shared cell, stop and
    /// supersession from the worker hook, frontmost from the freshest
    /// main-thread evidence — so a topology update, terminate, or lock
    /// mid-plan fences the very next leg. `target` pins the engine-planned
    /// domain (`None` derives live instead); `inflight` names the slot's
    /// single bound transaction so every leg re-reads its latched
    /// authority-loss cause (`None` checks stop only, e.g. focus dispatch).
    pub struct NativeGates {
        pid: u32,
        wid: u32,
        identity: ProcessIdentity,
        hook: crate::runtime_backend::EffectHook,
        target: Option<tiler_core::session::DomainKey>,
        inflight: Option<u64>,
        /// First mid-plan authority-loss witness for the frame-set line:
        /// a bounded static token (`None` when no fence latched).
        fence_witness: std::cell::Cell<Option<&'static str>>,
        /// Product mode for identity revalidation: unscoped admits
        /// Ghostty as an ordinary candidate (scoped keeps refusing).
        unscoped: bool,
    }

    impl NativeGates {
        pub fn for_op(
            pid: u32,
            wid: u32,
            identity: &ProcessIdentity,
            hook: &crate::runtime_backend::EffectHook,
            target: Option<tiler_core::session::DomainKey>,
            inflight: Option<u64>,
            unscoped: bool,
        ) -> Self {
            Self {
                pid,
                wid,
                identity: identity.clone(),
                hook: hook.clone(),
                target,
                inflight,
                fence_witness: std::cell::Cell::new(None),
                unscoped,
            }
        }

        /// Bounded static token for the first authority fence of this
        /// transaction, if any. Never contains window names, titles, bundle
        /// text, paths, or formatted ids.
        pub fn fence_witness(&self) -> Option<&'static str> {
            self.fence_witness.get()
        }

        fn live_identity(&self) -> Result<crate::ffi::NsAppIdentity, String> {
            if self.pid <= 1 || self.pid > i32::MAX as u32 {
                return Err(format!("refusing out-of-range pid {}", self.pid));
            }
            Ok(crate::ffi::ns_app_identity_for_pid(self.pid as i32))
        }

        fn live_context(&self) -> Result<Arc<NativeContext>, String> {
            self.hook.cell.load().ok_or_else(|| {
                format!(
                    "pid {}: native context cleared mid-plan; refusing",
                    self.pid
                )
            })
        }

        /// Fresh borderless full-display protection for the exact joined
        /// window. This consumes the evidence the SAME fence just proved:
        /// `cg_owner` validated the CG join and `current_user_space`
        /// validated the exact singleton user-typed current-Space membership
        /// (documented `show_state` precondition), so no SLS membership/type
        /// read is repeated. Only the fresh AX frame is re-read, and only an
        /// exact rounded full-display match pays the lazy caption probe. A
        /// fresh frame mismatch clears; absent (`kAXErrorNoValue`) and
        /// indeterminate caption reads protect.
        fn borderless_fullscreen_fresh(&self, window: &AxElement) -> Result<bool, String> {
            let frame = ax_get_frame(window)
                .map_err(|_| "frame unreadable; refusing borderless check".to_owned())?;
            let ctx = self.live_context()?;
            if !crate::native_facts::borderless_identity_geometry_match(
                Some(false),
                true,
                crate::native_facts::frame_matches_any_full_display(
                    &frame,
                    ctx.domains.iter().map(|domain| domain.bounds),
                ),
            ) {
                return Ok(false);
            }
            // Lazy caption probe: stops at the first present control, never
            // collects presence rows.
            Ok(!crate::native_facts::live_caption_controls_present(window))
        }
    }

    impl TileGates for NativeGates {
        fn revalidate_identity(&self) -> Result<(), String> {
            let live = self.live_identity()?;
            let bundle = live.bundle.as_deref();
            let exe = live.exe.as_deref().unwrap_or_default();
            let start = live.launch_date.as_deref().unwrap_or_default();
            if live.launch_date.as_deref().is_none_or(|s| s.is_empty()) {
                return Err("identity launch date unreadable; refusing".to_owned());
            }
            // No bundle/exe/path values cross into the reason: PID numbers
            // and static tokens only. Unscoped product gates admit Ghostty
            // as an ordinary candidate; scoped gates keep refusing it.
            if self.unscoped {
                self.identity
                    .revalidate_unscoped(self.pid, bundle, exe, start)
                    .map_err(|_| "identity drift (possible PID reuse); refusing".to_owned())
            } else {
                self.identity
                    .revalidate(self.pid, bundle, exe, start)
                    .map_err(|_| "identity drift (possible PID reuse); refusing".to_owned())
            }
        }

        fn scope_bundle(&self) -> Option<String> {
            // Fresh live read per fence (never the bound copy): a bundle
            // change mid-lifetime must refuse here, not ride stale state.
            self.live_identity().ok().and_then(|live| live.bundle)
        }

        fn effect_alive(&self) -> Result<(), String> {
            use std::sync::atomic::Ordering;
            if self.hook.stop.load(Ordering::SeqCst) {
                return Err("worker stopped mid-plan; withholding".to_owned());
            }
            if let Some(ticket) = self.inflight {
                // Re-read the bound transaction's latched first cause. A
                // retired ticket means the worker already returned or the
                // slot stopped: fail closed rather than write a lifetime
                // nobody owns.
                match self.hook.frames.inflight_state(ticket) {
                    crate::runtime_thread::InFlightState::Current => {}
                    crate::runtime_thread::InFlightState::Lost(cause) => {
                        self.fence_witness.set(Some(cause.witness()));
                        return Err(
                            "superseded by a newer desired set mid-plan; withholding".to_owned()
                        );
                    }
                    crate::runtime_thread::InFlightState::Retired => {
                        self.fence_witness.set(Some("retired"));
                        return Err("frame transaction retired mid-plan; withholding".to_owned());
                    }
                }
            }
            Ok(())
        }

        fn session_safe(&self) -> Result<(), String> {
            // Last-known session from the freshest main-thread evidence
            // (never read off-main here) plus live Secure Input and the
            // actual window-server verdict (both live C reads, callable
            // off-main). Frames and focus never write the lock screen, an
            // unknown session, or Secure Input.
            super::session_safe_verdict(
                crate::ffi::secure_input_known(),
                self.hook.frontmost.clone(),
                crate::ffi::session_state().lock,
            )
        }

        fn cg_owner(&self, pid: u32, wid: u32) -> Result<(), String> {
            if pid != self.pid || wid != self.wid {
                return Err("fence target mismatch; refusing".to_owned());
            }
            let list = crate::ffi::cg_window_list_basic()
                .map_err(|_| "CG window list unreadable; refusing".to_owned())?;
            match list.into_iter().find(|w| w.wid == wid) {
                None => Err("wid absent from CG list; refusing".to_owned()),
                Some(entry) if entry.pid == pid => Ok(()),
                Some(_) => Err("wid owned by another pid; refusing".to_owned()),
            }
        }

        fn membership(&self, wid: u32) -> Result<Vec<u64>, String> {
            if wid != self.wid {
                return Err("fence target mismatch; refusing".to_owned());
            }
            crate::ffi::sls_spaces_for_window(wid)
                .map_err(|_| "Space membership unreadable; refusing".to_owned())
        }

        fn current_user_space(&self) -> Result<u64, String> {
            // Re-home live: the window's exact membership must equal some
            // domain's current Space, that display's row must still report
            // it current, and it must still read user-typed. Anything else
            // refuses (mid-transition duplicates included).
            let spaces = self.membership(self.wid)?;
            if spaces.len() != 1 {
                return Err("window not exactly on one Space; refusing".to_owned());
            }
            let current = spaces[0];
            let ctx = self.live_context()?;
            let domains: Vec<_> = ctx
                .domains
                .iter()
                .filter(|d| d.current && d.space == current)
                .collect();
            if domains.len() != 1 {
                return Err("current Space homed by != 1 domain; refusing".to_owned());
            }
            // Engine-planned domain pin: a window that crosses displays
            // mid-plan refuses the remaining legs instead of actuating
            // outside its planned domain (`None` derives live instead).
            if let Some(target) = &self.target
                && (domains[0].output != target.output || domains[0].workspace != target.workspace)
            {
                return Err("planned domain drifted mid-plan; refusing".to_owned());
            }
            let rows = crate::ffi::sls_display_rows()
                .map_err(|_| "display rows unreadable; refusing".to_owned())?;
            // Exact-UUID re-home (never positional): the domain's display
            // UUID must still map a row reporting this Space current. A
            // display without a UUID cannot re-home and refuses.
            let uuid = domains[0]
                .uuid
                .as_deref()
                .ok_or_else(|| "display UUID unknown; refusing positional home".to_owned())?;
            let home = rows
                .iter()
                .find(|row| row.identifier.as_deref() == Some(uuid));
            match home {
                Some(row) if row.current == Some(current) => {}
                _ => return Err("current Space drifted mid-plan; refusing".to_owned()),
            }
            match crate::ffi::sls_space_type(current) {
                Ok(crate::ffi::SlsSpaceType::User) => Ok(current),
                _ => Err("current Space no longer user-typed; refusing".to_owned()),
            }
        }

        fn topology_revision(&self) -> Result<u64, String> {
            Ok(self.live_context()?.revision)
        }

        /// Precondition: called only immediately after
        /// [`Self::current_user_space`] returned successfully in the SAME
        /// fence pass, which proved the window's exact singleton membership,
        /// the current display row, and its live user type; the caller's
        /// `cg_owner` leg proved the CG identity join. The derived
        /// borderless recheck therefore consumes that proof and re-reads
        /// only the fresh AX frame and caption probe.
        fn show_state(&self, wid: u32) -> Result<WindowShowState, String> {
            if wid != self.wid {
                return Err("fence target mismatch; refusing".to_owned());
            }
            // Failure-closed AX legs: an unreadable fullscreen/minimized
            // state refuses the fence (never assumed clear), and an
            // unreadable hidden flag reads as hidden (withholds).
            let window = join_window_element(self.pid, self.wid)?;
            let fullscreen = ax_fullscreen_state(&window)
                .map_err(|_| "fullscreen unreadable; refusing".to_owned())?;
            let minimized = crate::ffi::ax_bool_attribute(&window, "AXMinimized")
                .map_err(|_| "minimized unreadable; refusing".to_owned())?;
            let hidden = crate::ffi::app_hidden_for_pid(self.pid as i32).unwrap_or(true);
            // Minimized and hidden windows never dispatch. Native fullscreen
            // always fences geometry and needs no borderless probe for focus:
            // only a visible raw-false window can be a derived cover.
            if minimized || hidden || fullscreen {
                return Ok(WindowShowState {
                    fullscreen,
                    minimized,
                    hidden_app: hidden,
                });
            }
            let borderless = self.borderless_fullscreen_fresh(&window)?;
            Ok(WindowShowState {
                fullscreen: borderless,
                minimized,
                hidden_app: hidden,
            })
        }
    }

    /// Live setters for one scoped operation on the owning thread. Each leg
    /// re-joins its element (bounded); nothing is retained across legs, so
    /// a mid-pass teardown cannot strand a stale handle.
    pub struct NativeSetter {
        pid: u32,
        wid: u32,
        position_rejoin_fenced: bool,
        size_rejoin_fenced: [bool; 2],
        size_first_called: bool,
    }

    impl NativeSetter {
        pub fn new(pid: u32, wid: u32) -> Self {
            Self {
                pid,
                wid,
                position_rejoin_fenced: false,
                size_rejoin_fenced: [false; 2],
                size_first_called: false,
            }
        }

        pub fn legs<'a>(
            &self,
            report: &'a super::PartialWriteReport,
        ) -> [(&'a LegOutcome, bool); 3] {
            [
                (&report.size_first, self.size_rejoin_fenced[0]),
                (&report.position, self.position_rejoin_fenced),
                (&report.size, self.size_rejoin_fenced[1]),
            ]
        }

        fn join(&self) -> Result<AxElement, String> {
            join_window_element(self.pid, self.wid)
        }
    }

    impl AxSetter for NativeSetter {
        fn set_position(&mut self, wid: u32, frame: &AxFrame) -> Result<(), String> {
            if wid != self.wid {
                return Err("setter target mismatch; refusing".to_owned());
            }
            let window = match self.join() {
                Ok(window) => window,
                Err(reason) => {
                    self.position_rejoin_fenced = true;
                    emit_native_window_write(
                        self.pid,
                        self.wid,
                        NativeWriteKind::FramePosition,
                        NativeWriteOutcome::FencedNoCall,
                    );
                    return Err(reason);
                }
            };
            // Announce before the native call: a crash inside the setter
            // must still leave the attempt on stderr.
            emit_native_window_write(
                self.pid,
                self.wid,
                NativeWriteKind::FramePosition,
                NativeWriteOutcome::Called,
            );
            ax_set_position(&window, frame)
                .map_err(|code| format!("position: {}", crate::ffi::ax_error_name(code)))
        }

        fn set_size(&mut self, wid: u32, frame: &AxFrame) -> Result<(), String> {
            if wid != self.wid {
                return Err("setter target mismatch; refusing".to_owned());
            }
            // The final size leg can skip the setter entirely. Keep each
            // call's rejoin result in its own slot.
            let leg = usize::from(self.size_first_called);
            self.size_first_called = true;
            let window = match self.join() {
                Ok(window) => window,
                Err(reason) => {
                    self.size_rejoin_fenced[leg] = true;
                    emit_native_window_write(
                        self.pid,
                        self.wid,
                        NativeWriteKind::FrameSize,
                        NativeWriteOutcome::FencedNoCall,
                    );
                    return Err(reason);
                }
            };
            // Announce before the native call: a crash inside the setter
            // must still leave the attempt on stderr.
            emit_native_window_write(
                self.pid,
                self.wid,
                NativeWriteKind::FrameSize,
                NativeWriteOutcome::Called,
            );
            ax_set_size(&window, frame)
                .map_err(|code| format!("size: {}", crate::ffi::ax_error_name(code)))
        }

        fn set_focus(&mut self, wid: u32, route: FocusRoute) -> Result<(), String> {
            if wid != self.wid {
                return Err("setter target mismatch; refusing".to_owned());
            }
            match route {
                FocusRoute::Slps => {
                    // yabai `window_manager_focus_window_with_raise` parity:
                    // `_SLPSSetFrontProcessWithOptions` + the two key-window
                    // posts only front the app; the same-app key window moves
                    // via the `AXRaise` leg (`AXUIElementPerformAction`
                    // `kAXRaiseAction` on the exact joined window). SLPS-only
                    // dispatch can succeed without same-PID arrival; earlier
                    // cross-PID proofs did not exercise this missing leg.
                    // Dispatch is send-only: arrival needs the agreement
                    // oracle on a later observation, never this completion.
                    super::slps_focus_sequence(
                        || {
                            crate::focus::dispatch_focus(self.pid, wid)
                                .map(|_| ())
                                .map_err(|e| e.to_string())
                        },
                        || {
                            let window = match self.join() {
                                Ok(window) => window,
                                Err(reason) => {
                                    emit_native_window_write(
                                        self.pid,
                                        wid,
                                        NativeWriteKind::FocusRaise,
                                        NativeWriteOutcome::FencedNoCall,
                                    );
                                    return Err(reason);
                                }
                            };
                            emit_native_window_write(
                                self.pid,
                                wid,
                                NativeWriteKind::FocusRaise,
                                NativeWriteOutcome::Called,
                            );
                            ax_raise(&window).map_err(|code| {
                                format!("raise: {}", crate::ffi::ax_error_name(code))
                            })
                        },
                    )
                }
                FocusRoute::PublicApiSeam => {
                    // Exact public seam only: set the app's focused window
                    // to exactly this window, raise exactly this window,
                    // then activate exactly this PID. All three legs attempt
                    // regardless of individual failure (independent); the
                    // first failure cause reports. Nothing broader runs —
                    // bare activation alone is not target focus.
                    let window = match self.join() {
                        Ok(window) => window,
                        Err(reason) => {
                            emit_native_window_write(
                                self.pid,
                                wid,
                                NativeWriteKind::FocusPublic,
                                NativeWriteOutcome::FencedNoCall,
                            );
                            return Err(reason);
                        }
                    };
                    let app = match AxElement::application(self.pid as i32) {
                        Some(app) => app,
                        None => {
                            emit_native_window_write(
                                self.pid,
                                wid,
                                NativeWriteKind::FocusPublic,
                                NativeWriteOutcome::FencedNoCall,
                            );
                            return Err("no AX element for pid".to_owned());
                        }
                    };
                    let mut first_err: Option<String> = None;
                    emit_native_window_write(
                        self.pid,
                        wid,
                        NativeWriteKind::FocusPublic,
                        NativeWriteOutcome::Called,
                    );
                    if let Err(code) = ax_set_focused_window(&app, &window) {
                        first_err =
                            Some(format!("set-focused: {}", crate::ffi::ax_error_name(code)));
                    }
                    emit_native_window_write(
                        self.pid,
                        wid,
                        NativeWriteKind::FocusRaise,
                        NativeWriteOutcome::Called,
                    );
                    if let Err(code) = ax_raise(&window)
                        && first_err.is_none()
                    {
                        first_err = Some(format!("raise: {}", crate::ffi::ax_error_name(code)));
                    }
                    emit_native_window_write(
                        self.pid,
                        wid,
                        NativeWriteKind::FocusActivate,
                        NativeWriteOutcome::Called,
                    );
                    if !crate::ffi::activate_app(self.pid as i32) && first_err.is_none() {
                        first_err = Some("public activation refused".to_owned());
                    }
                    match first_err {
                        None => Ok(()),
                        Some(reason) => Err(reason),
                    }
                }
            }
        }

        fn readback(&mut self, wid: u32) -> Result<Option<AxFrame>, String> {
            if wid != self.wid {
                return Err("setter target mismatch; refusing".to_owned());
            }
            let window = self.join()?;
            match ax_get_frame(&window) {
                Ok(frame) => Ok(Some(frame)),
                Err(code) => Err(format!("readback: {}", crate::ffi::ax_error_name(code))),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    #[test]
    fn slps_raise_runs_after_dispatch_and_reports_both_on_raise_failure() {
        // Order pin: a dispatch refusal never reaches the raise leg.
        let raise_ran = Rc::new(Cell::new(false));
        let probe = Rc::clone(&raise_ran);
        let refused = slps_focus_sequence(
            || Err("slps: refused".to_owned()),
            || {
                probe.set(true);
                Ok(())
            },
        );
        assert_eq!(refused, Err("slps: refused".to_owned()));
        assert!(
            !raise_ran.get(),
            "raise must not run after refused dispatch"
        );

        // Partial-truth pin: dispatch sent, raise refused — the error says
        // both, since fronting already happened. Completion stays
        // send-truth only; arrival needs the agreement oracle later.
        let order = Rc::new(RefCell::new(Vec::new()));
        let dispatch_order = Rc::clone(&order);
        let raise_order = Rc::clone(&order);
        let failed = slps_focus_sequence(
            || {
                dispatch_order.borrow_mut().push("dispatch");
                Ok(())
            },
            || {
                raise_order.borrow_mut().push("raise");
                Err("raise: no error".to_owned())
            },
        );
        assert_eq!(*order.borrow(), vec!["dispatch", "raise"]);
        assert_eq!(failed, Err("dispatch sent but raise: no error".to_owned()));

        // Happy path sequences both legs exactly once.
        let order = Rc::new(RefCell::new(Vec::new()));
        let dispatch_order = Rc::clone(&order);
        let raise_order = Rc::clone(&order);
        assert_eq!(
            slps_focus_sequence(
                || {
                    dispatch_order.borrow_mut().push("dispatch");
                    Ok(())
                },
                || {
                    raise_order.borrow_mut().push("raise");
                    Ok(())
                },
            ),
            Ok(())
        );
        assert_eq!(*order.borrow(), vec!["dispatch", "raise"]);
    }

    fn reason_fixture(
        wid: u32,
        minimized: bool,
        subrole: Option<&str>,
    ) -> crate::native_facts::NativeReadOutcome {
        use crate::native_facts::NativeWindowFacts;
        crate::native_facts::NativeReadOutcome {
            pid: 4242,
            requested: 1,
            observed: 1,
            failed: 0,
            first_cause: String::new(),
            windows: vec![NativeWindowFacts {
                wid,
                role: Some(crate::classifier::ROLE_WINDOW.to_owned()),
                subrole: subrole.map(str::to_owned),
                fullscreen: Some(false),
                minimized: Some(minimized),
                modal: Some(false),
                size_settable: Some(true),
                min_size: None,
                max_size: None,
                frame: Some(AxFrame {
                    x: 0.0,
                    y: 0.0,
                    w: 800.0,
                    h: 600.0,
                }),
                cg_layer: Some(0),
                cg_onscreen: Some(true),
            }],
            cg_complete: true,
            cg_owner_wids: vec![wid],
            cg_entries: Vec::new(),
        }
    }

    /// One retained readable user domain. The fixture frame (800x600) is
    /// deliberately NOT its full display rect, so ordinary fixture rows
    /// never derive protection; the projection test opts in with an exact
    /// full-display frame.
    fn snapshot_domains() -> Vec<crate::runtime_types::NativeDomain> {
        vec![crate::runtime_types::NativeDomain {
            cg_id: 1,
            uuid: None,
            output: tiler_core::directional::OutputId("macos-display-1".to_owned()),
            workspace: tiler_core::directional::WorkspaceId(crate::topology::workspace_key(11)),
            space: 11,
            current: true,
            readable: true,
            bounds: tiler_core::geometry::Rect {
                x: 0,
                y: 0,
                w: 1440,
                h: 900,
            },
            visible: tiler_core::geometry::Rect {
                x: 0,
                y: 25,
                w: 1440,
                h: 875,
            },
        }]
    }

    fn reason_app() -> NativeAppFacts {
        NativeAppFacts {
            pid: 4242,
            hidden: false,
            activation_policy: crate::classifier::ActivationPolicy::Regular,
            is_own_bundle: false,
            app_id: None,
        }
    }

    #[test]
    fn snapshot_keeps_raw_fullscreen_and_projects_derived_presentation_into_meta() {
        // The owner read stays raw; the snapshot derives protection from
        // the SAME membership read it publishes and keeps the RAW AX
        // fullscreen false on the observed window (native Space/exit
        // authority) while the meta presentation row carries the protected
        // fullscreen state for the existing WindowFact projection.
        let mut read = reason_fixture(7, false, Some(crate::classifier::SUBROLE_STANDARD));
        read.windows[0].frame = Some(AxFrame {
            x: 0.0,
            y: 0.0,
            w: 1440.0,
            h: 900.0,
        });
        assert_eq!(read.windows[0].fullscreen, Some(false));
        let snap = build_scoped_snapshot(
            4242,
            9,
            &read,
            &reason_app(),
            &|_| Ok(vec![11]),
            &snapshot_domains(),
            &|_| Some(false),
            None,
            false,
            false,
        )
        .expect("complete facts snapshot");
        assert_eq!(snap.windows.len(), 1);
        assert!(
            !snap.windows[0].fullscreen,
            "observed window keeps the raw AX fact"
        );
        assert_eq!(snap.meta.len(), 1);
        assert!(
            snap.meta[0].fullscreen,
            "retained meta carries the presentation projection"
        );
    }

    #[test]
    fn snapshot_derives_borderless_protection_from_the_published_membership_once() {
        fn full_display_read() -> crate::native_facts::NativeReadOutcome {
            let mut read = reason_fixture(7, false, Some(crate::classifier::SUBROLE_STANDARD));
            read.windows[0].frame = Some(AxFrame {
                x: 0.0,
                y: 0.0,
                w: 1440.0,
                h: 900.0,
            });
            read
        }
        let reads = Cell::new(0);
        let spaces_of = |_wid: u32| {
            reads.set(reads.get() + 1);
            Ok(vec![11u64])
        };
        let caption_calls = Cell::new(0);
        let caption_absent = |_wid: u32| {
            caption_calls.set(caption_calls.get() + 1);
            Some(false)
        };
        let snap = build_scoped_snapshot(
            4242,
            9,
            &full_display_read(),
            &reason_app(),
            &spaces_of,
            &snapshot_domains(),
            &caption_absent,
            None,
            false,
            false,
        )
        .expect("complete facts snapshot");
        assert_eq!(
            reads.get(),
            1,
            "one membership read feeds both the candidate and the published row"
        );
        assert_eq!(snap.meta[0].spaces, vec![11]);
        assert!(
            snap.meta[0].fullscreen,
            "exact readable user home plus absent captions protects"
        );
        assert_eq!(caption_calls.get(), 1, "the candidate pays one probe");

        // A positively present caption control clears protection; the same
        // single membership read still publishes.
        let snap = build_scoped_snapshot(
            4242,
            9,
            &full_display_read(),
            &reason_app(),
            &|_| Ok(vec![11u64]),
            &snapshot_domains(),
            &|_| Some(true),
            None,
            false,
            false,
        )
        .expect("complete facts snapshot");
        assert_eq!(snap.meta[0].spaces, vec![11]);
        assert!(
            !snap.meta[0].fullscreen,
            "a known present caption control clears the derived inference"
        );

        // Empty membership is unknown home: it must not panic or invent
        // protection (the pre-write fence holds instead), and no caption
        // probe is paid without an exact readable user home.
        let empty_caption_calls = Cell::new(0);
        let snap = build_scoped_snapshot(
            4242,
            9,
            &full_display_read(),
            &reason_app(),
            &|_| Ok(Vec::new()),
            &snapshot_domains(),
            &|_| {
                empty_caption_calls.set(empty_caption_calls.get() + 1);
                Some(true)
            },
            None,
            false,
            false,
        )
        .expect("empty membership admits as unknown home");
        assert!(snap.meta[0].spaces.is_empty());
        assert!(
            !snap.meta[0].fullscreen,
            "unknown home never claims derived protection"
        );
        assert_eq!(empty_caption_calls.get(), 0);

        // A homed-but-unreadable Space type is uncertainty: no derived
        // claim either way, and no probe without a readable user row.
        let mut gap_domains = snapshot_domains();
        gap_domains[0].readable = false;
        let snap = build_scoped_snapshot(
            4242,
            9,
            &full_display_read(),
            &reason_app(),
            &|_| Ok(vec![11u64]),
            &gap_domains,
            &|_| None,
            None,
            false,
            false,
        )
        .expect("type-gap domain admits with uncertainty");
        assert_eq!(snap.meta[0].spaces, vec![11]);
        assert!(
            !snap.meta[0].fullscreen,
            "a user-space type gap never invents derived protection"
        );

        // A positively non-user/elsewhere home clears without a probe.
        let elsewhere_caption_calls = Cell::new(0);
        let snap = build_scoped_snapshot(
            4242,
            9,
            &full_display_read(),
            &reason_app(),
            &|_| Ok(vec![99u64]),
            &snapshot_domains(),
            &|_| {
                elsewhere_caption_calls.set(elsewhere_caption_calls.get() + 1);
                Some(false)
            },
            None,
            false,
            false,
        )
        .expect("elsewhere home admits as ordinary");
        assert_eq!(snap.meta[0].spaces, vec![99]);
        assert!(!snap.meta[0].fullscreen);
        assert_eq!(elsewhere_caption_calls.get(), 0);
    }

    #[test]
    fn scoped_snapshot_records_omission_reasons_without_changing_counts() {
        use crate::classifier::ExcludeReason;
        // A minimized window omits with its reason attached (wid plus
        // status name; never titles/content): the engine still sees an
        // omitted count of one and zero observed windows.
        let snap = build_scoped_snapshot(
            4242,
            9,
            &reason_fixture(7, true, Some(crate::classifier::SUBROLE_STANDARD)),
            &reason_app(),
            &|_| Ok(vec![11u64]),
            &snapshot_domains(),
            &|_| Some(false),
            None,
            false,
            false,
        )
        .expect("complete facts snapshot");
        assert!(snap.windows.is_empty());
        assert_eq!(snap.excluded, 1);
        assert_eq!(snap.excluded_reasons.len(), 1);
        assert_eq!(snap.excluded_reasons[0].wid, 7);
        assert_eq!(snap.excluded_reasons[0].reason, ExcludeReason::Minimized);
        assert_eq!(
            snap.excluded_reasons[0].reason.log_token(),
            "classifier-omitted-minimized"
        );
        // The omission still carries one metadata row with truthful raw
        // legs: genuinely minimized reads minimized true, hidden false.
        assert_eq!(snap.meta.len(), 1);
        assert_eq!(snap.meta[0].wid, 7);
        assert!(snap.meta[0].minimized);
        assert!(!snap.meta[0].hidden);
        assert!(!snap.meta[0].fullscreen);
        assert_eq!(
            snap.meta[0].role.as_deref(),
            Some(crate::classifier::ROLE_WINDOW)
        );
        assert_eq!(
            snap.meta[0].subrole.as_deref(),
            Some(crate::classifier::SUBROLE_STANDARD)
        );
        assert_eq!(snap.meta[0].modal, Some(false));
        assert_eq!(snap.meta[0].resizable, Some(true));
        assert_eq!(snap.meta[0].layer, Some(0));

        // A hidden-app window omits under its own reason with separated
        // truth: minimized false, hidden true (never hidden-as-minimized),
        // same raw legs preserved.
        let mut hidden_app = reason_app();
        hidden_app.hidden = true;
        let snap = build_scoped_snapshot(
            4242,
            9,
            &reason_fixture(7, false, Some(crate::classifier::SUBROLE_STANDARD)),
            &hidden_app,
            &|_| Ok(vec![11u64]),
            &snapshot_domains(),
            &|_| Some(false),
            None,
            false,
            false,
        )
        .expect("complete facts snapshot");
        assert!(snap.windows.is_empty());
        assert_eq!(snap.excluded, 1);
        assert_eq!(snap.excluded_reasons[0].reason, ExcludeReason::HiddenApp);
        assert_eq!(
            snap.excluded_reasons[0].reason.log_token(),
            "classifier-omitted-hidden-app"
        );
        assert_eq!(snap.meta.len(), 1);
        assert!(!snap.meta[0].minimized);
        assert!(snap.meta[0].hidden);
        assert_eq!(
            snap.meta[0].role.as_deref(),
            Some(crate::classifier::ROLE_WINDOW)
        );
        assert_eq!(snap.meta[0].layer, Some(0));

        // An unreadable subrole admits as a live row with raw nullable
        // facts (never a pre-core UnknownRole omission): the core holds
        // the null window type narrowly instead of tiling or closing.
        let snap = build_scoped_snapshot(
            4242,
            9,
            &reason_fixture(9, false, None),
            &reason_app(),
            &|_| Ok(vec![11u64]),
            &snapshot_domains(),
            &|_| Some(false),
            None,
            false,
            false,
        )
        .expect("complete facts snapshot");
        assert_eq!(snap.windows.len(), 1);
        assert_eq!(snap.excluded, 0);
        assert!(snap.excluded_reasons.is_empty());
        assert_eq!(snap.meta.len(), 1);
        assert_eq!(snap.meta[0].wid, 9);
        assert_eq!(
            snap.meta[0].role.as_deref(),
            Some(crate::classifier::ROLE_WINDOW)
        );
        assert_eq!(snap.meta[0].subrole, None);

        // An ordinary standard window still admits with no reasons.
        let snap = build_scoped_snapshot(
            4242,
            9,
            &reason_fixture(7, false, Some(crate::classifier::SUBROLE_STANDARD)),
            &reason_app(),
            &|_| Ok(vec![11u64]),
            &snapshot_domains(),
            &|_| Some(false),
            None,
            false,
            false,
        )
        .expect("complete facts snapshot");
        assert_eq!(snap.windows.len(), 1);
        assert_eq!(snap.excluded, 0);
        assert!(snap.excluded_reasons.is_empty());
    }

    #[test]
    fn scoped_snapshot_attaches_cg_alive_evidence_for_ax_absent_owner_wids() {
        use crate::native_facts::CgWindowEntry;
        // AX observes only wid 8; the complete CG oracle still owns 7.
        // The worker joins a fresh SLS membership plus the CG entry for
        // the absent wid alongside the AX legs (never a stale home).
        let mut outcome = reason_fixture(8, false, Some(crate::classifier::SUBROLE_STANDARD));
        outcome.pid = 4242;
        outcome.cg_owner_wids = vec![7, 8];
        outcome.cg_entries = vec![CgWindowEntry {
            wid: 7,
            layer: 0,
            onscreen: false,
            bounds: crate::ffi::CgBounds {
                x: 8.0,
                y: 38.0,
                w: 2224.0,
                h: 1123.0,
            },
        }];
        let spaces_of = |wid: u32| match wid {
            8 => Ok(vec![1u64]),
            7 => Ok(vec![277u64]),
            _ => Ok(vec![]),
        };
        let snap = build_scoped_snapshot(
            4242,
            9,
            &outcome,
            &reason_app(),
            &spaces_of,
            &snapshot_domains(),
            &|_| Some(false),
            None,
            false,
            false,
        )
        .expect("complete facts snapshot");
        assert_eq!(snap.windows.len(), 1, "only the AX leg reports");
        assert_eq!(snap.cg_alive.len(), 1, "absent owner wid rides evidence");
        let detail = &snap.cg_alive[0];
        assert_eq!(detail.wid, 7);
        assert_eq!(detail.spaces, vec![277u64]);
        assert_eq!(detail.singleton(), Some(277));
        assert!(detail.frame_live(), "CG bounds prove liveness");
        assert_eq!(detail.bounds, Some((8, 38, 2224, 1123)));
        // An unreadable SLS leg for the ABSENT wid records empty
        // (unknown, never a refused snapshot): the roster holds instead.
        // (An unreadable leg for an AX-observed window still refuses the
        // whole snapshot — covered by the gates suite.)
        let partial_spaces = |wid: u32| match wid {
            8 => Ok(vec![1u64]),
            _ => Err("sls down".to_owned()),
        };
        let snap = build_scoped_snapshot(
            4242,
            9,
            &outcome,
            &reason_app(),
            &partial_spaces,
            &snapshot_domains(),
            &|_| Some(false),
            None,
            false,
            false,
        )
        .expect("absent-only SLS failure admits with unknown evidence");
        assert_eq!(snap.cg_alive.len(), 1);
        assert!(
            snap.cg_alive[0].spaces.is_empty(),
            "unreadable membership rides empty (unknown)"
        );
        assert_eq!(snap.cg_alive[0].singleton(), None);
    }

    #[test]
    fn capture_owner_attestation_fails_closed_on_identity_drift() {
        let scoped = ProcessIdentity::bind(4242, Some("com.example.app"), "/x", "launch-1")
            .expect("bind fixture identity");
        // Exact continuity plus both joins attests the bound owner.
        assert_eq!(
            attest_capture_owner(
                &scoped,
                false,
                4242,
                Some("com.example.app"),
                "/x",
                "launch-1",
                true,
                true
            ),
            Some(4242)
        );
        // PID-reuse drifts fail closed: a recycled numeric pid naming a
        // new process must never attest the old binding.
        assert_eq!(
            attest_capture_owner(
                &scoped,
                false,
                4242,
                Some("com.example.other"),
                "/x",
                "launch-1",
                true,
                true
            ),
            None,
            "bundle drift must not attest"
        );
        assert_eq!(
            attest_capture_owner(
                &scoped,
                false,
                4242,
                Some("com.example.app"),
                "/y",
                "launch-1",
                true,
                true
            ),
            None,
            "executable drift must not attest"
        );
        assert_eq!(
            attest_capture_owner(
                &scoped,
                false,
                4242,
                Some("com.example.app"),
                "/x",
                "launch-2",
                true,
                true
            ),
            None,
            "start-token drift must not attest"
        );
        assert_eq!(
            attest_capture_owner(
                &scoped,
                false,
                4242,
                Some("com.example.app"),
                "/x",
                "",
                true,
                true
            ),
            None,
            "unreadable start token must not attest"
        );
        assert_eq!(
            attest_capture_owner(
                &scoped,
                false,
                9999,
                Some("com.example.app"),
                "/x",
                "launch-1",
                true,
                true
            ),
            None,
            "pid drift must not attest"
        );
        // Join disagreements fail closed even with a live identity.
        assert_eq!(
            attest_capture_owner(
                &scoped,
                false,
                4242,
                Some("com.example.app"),
                "/x",
                "launch-1",
                false,
                true
            ),
            None,
            "AX re-verify miss must not attest"
        );
        assert_eq!(
            attest_capture_owner(
                &scoped,
                false,
                4242,
                Some("com.example.app"),
                "/x",
                "launch-1",
                true,
                false
            ),
            None,
            "CG owner miss must not attest"
        );
        // Unscoped mode admits Ghostty as an ordinary candidate under exact
        // continuity; scoped mode still refuses it.
        let ghost =
            ProcessIdentity::bind_unscoped(4242, Some("com.mitchellh.ghostty"), "/x", "launch-1")
                .expect("bind unscoped ghostty identity");
        assert_eq!(
            attest_capture_owner(
                &ghost,
                true,
                4242,
                Some("com.mitchellh.ghostty"),
                "/x",
                "launch-1",
                true,
                true
            ),
            Some(4242)
        );
        assert_eq!(
            attest_capture_owner(
                &ghost,
                false,
                4242,
                Some("com.mitchellh.ghostty"),
                "/x",
                "launch-1",
                true,
                true
            ),
            None,
            "scoped mode must not attest Ghostty"
        );
    }

    /// Exact-subject anchor transitions (macOS only, headless-safe: the
    /// stand-in subjects are application-element joins, which need no
    /// window, no consent, and no focus — real `CFEqual` semantics over
    /// live joins, not scripted tokens). Admission binds only the EXACT
    /// retained handles from the same genuine snapshot (no post-read
    /// re-join); tombstones never rebind for the backend lifetime.
    #[cfg(target_os = "macos")]
    mod ax_anchor_tests {
        use super::super::{AX_ANCHOR_CAP, AxSubjectAnchors};
        use crate::ffi::{AxElement, ax_elements_equal};
        use std::collections::BTreeSet;

        fn app(pid: i32) -> AxElement {
            AxElement::application(pid).expect("application element joins headless")
        }

        fn set(wids: &[u32]) -> BTreeSet<u32> {
            wids.iter().copied().collect()
        }

        fn retained(pairs: &[(u32, i32)]) -> Vec<(u32, AxElement)> {
            pairs.iter().map(|(wid, pid)| (*wid, app(*pid))).collect()
        }

        #[test]
        fn capture_needs_an_anchor_never_bare_pid_wid_match() {
            // No admission at all: a freshly joined element with a matching
            // `(pid, wid)` shape still withholds — the capture path never
            // binds. `None` (unjoined/unreadable) withholds too.
            let anchors = AxSubjectAnchors::new();
            let fresh = app(std::process::id() as i32);
            assert!(!anchors.allows(7, Some(&fresh)));
            assert!(!anchors.allows(7, None));
            assert!(anchors.retained(7).is_none());
        }

        #[test]
        fn admission_anchors_exact_retained_subject() {
            // Genuine admission binds the EXACT retained subject from the
            // same snapshot (no second join): the same subject re-joined
            // passes, a different subject does not.
            let mut anchors = AxSubjectAnchors::new();
            anchors.note_genuine_snapshot(retained(&[(7, 4242)]), true, &set(&[7]));
            assert!(anchors.allows(7, Some(&app(4242))));
            assert!(
                anchors.retained(7).is_some(),
                "a live admitted anchor is the exact retained subject"
            );
            assert!(!anchors.allows(7, Some(&app(4243))));
            assert!(!anchors.allows(9, Some(&app(4242))));
            assert!(!anchors.allows(7, None));
        }

        #[test]
        fn omission_and_off_space_retain_proven_close_never_rebinds() {
            // AX omission (wid missing from the genuine set while CG still
            // names it) and CG-unreadable snapshots retain the anchor.
            let mut anchors = AxSubjectAnchors::new();
            anchors.note_genuine_snapshot(retained(&[(7, 4242)]), true, &set(&[7]));
            anchors.note_genuine_snapshot(Vec::new(), true, &set(&[7]));
            assert!(
                anchors.allows(7, Some(&app(4242))),
                "CG-owned omission must retain"
            );
            anchors.note_genuine_snapshot(Vec::new(), false, &set(&[]));
            assert!(
                anchors.allows(7, Some(&app(4242))),
                "CG-unreadable snapshots must retain"
            );
            // Proven close (complete CG oracle minus the wid, AX absent)
            // drops the old element for an inert tombstone: the old subject
            // no longer passes and the wid stays withheld.
            anchors.note_genuine_snapshot(Vec::new(), true, &set(&[]));
            assert!(!anchors.allows(7, Some(&app(4242))));
            assert!(!anchors.allows(7, Some(&app(4243))));
            assert!(
                anchors.retained(7).is_none(),
                "a proved-close tombstone has no live anchor to prove"
            );
            // A later genuine snapshot naming the same numeric wid — even
            // with a fresh AX subject — never rebinds: the tombstone is
            // inert for the backend lifetime (no global-remint stand-in).
            anchors.note_genuine_snapshot(retained(&[(7, 4243)]), true, &set(&[7]));
            assert!(
                !anchors.allows(7, Some(&app(4243))),
                "tombstoned wid must never rebind, even for a fresh subject"
            );
            assert!(!anchors.allows(7, Some(&app(4242))));
            assert!(
                anchors.tombstones.contains(&7),
                "tombstone persists after refused rebind"
            );
            assert!(
                !anchors.live.contains_key(&7),
                "no live rebind after proved close"
            );
        }

        #[test]
        fn gapless_replacement_never_overwrites_live_anchor() {
            // A genuine snapshot whose retained handle names a different
            // subject with no proven close keeps the old anchor: captures
            // for the new subject withhold fail-closed rather than
            // inheriting (the second-join false-continuity fix binds only
            // the exact admitted subject).
            let mut anchors = AxSubjectAnchors::new();
            anchors.note_genuine_snapshot(retained(&[(7, 4242)]), true, &set(&[7]));
            anchors.note_genuine_snapshot(retained(&[(7, 4243)]), true, &set(&[7]));
            assert!(anchors.allows(7, Some(&app(4242))));
            assert!(!anchors.allows(7, Some(&app(4243))));
        }

        #[test]
        fn full_total_memory_withholds_without_evicting() {
            // Total live-plus-tombstone memory is bounded: a full memory
            // withholds newly observed wids (availability only, never a
            // guessed identity) and never evicts live anchors or retired
            // tombstones to make room.
            let mut anchors = AxSubjectAnchors::new();
            // Empty admission binds nothing and fails nothing.
            anchors.note_genuine_snapshot(Vec::new(), true, &set(&[7]));
            assert!(!anchors.allows(7, Some(&app(4242))));
            anchors.note_genuine_snapshot(retained(&[(7, 4242)]), true, &set(&[7]));
            let many: Vec<(u32, i32)> = (0..(AX_ANCHOR_CAP as u32))
                .map(|wid| (wid, 10_000 + wid as i32))
                .collect();
            let many_set: BTreeSet<u32> = many.iter().map(|(wid, _)| *wid).collect();
            let many_cg = many_set.clone();
            // Wid 7 already anchors the old subject: its replacement handle
            // in `many` drops (gapless rule), the rest fill to the cap.
            // 999_999 is over cap and withholds.
            let mut with_extra = many.clone();
            with_extra.push((999_999, 10_000 + 999_999));
            let mut with_extra_set = many_set.clone();
            with_extra_set.insert(999_999);
            anchors.note_genuine_snapshot(retained(&with_extra), true, &with_extra_set);
            let _ = many_cg;
            assert!(
                anchors.remembered_len() <= AX_ANCHOR_CAP,
                "total live-plus-tombstone memory must stay bounded"
            );
            assert!(
                anchors.allows(7, Some(&app(4242))),
                "live anchors are never evicted for room"
            );
            assert!(
                !anchors.allows(999_999, Some(&app(10_000 + 999_999))),
                "over-cap wids withhold"
            );
        }

        #[test]
        fn tombstones_are_bounded_never_evicted_and_block_rebind_at_cap() {
            // One proved close leaves an inert tombstone; filling the rest
            // of the total memory never evicts it, and a full memory
            // withholds both brand-new wids and refused rebinds.
            let mut anchors = AxSubjectAnchors::new();
            anchors.note_genuine_snapshot(retained(&[(7, 4242)]), true, &set(&[7]));
            anchors.note_genuine_snapshot(Vec::new(), true, &set(&[]));
            assert!(anchors.tombstones.contains(&7));
            // Fill the remaining slots with distinct live wids.
            let fill: Vec<(u32, i32)> = (1000..(1000 + (AX_ANCHOR_CAP as u32) - 1))
                .map(|wid| (wid, 20_000 + wid as i32))
                .collect();
            let fill_set: BTreeSet<u32> = fill.iter().map(|(wid, _)| *wid).collect();
            anchors.note_genuine_snapshot(retained(&fill), true, &fill_set);
            assert_eq!(
                anchors.remembered_len(),
                AX_ANCHOR_CAP,
                "live plus one tombstone fills the total memory"
            );
            assert!(
                anchors.tombstones.contains(&7),
                "filling to cap must never evict the retired tombstone"
            );
            // Brand-new wid withholds at cap.
            anchors.note_genuine_snapshot(retained(&[(999_999, 30_000)]), true, &set(&[999_999]));
            assert!(!anchors.allows(999_999, Some(&app(30_000))));
            assert_eq!(anchors.remembered_len(), AX_ANCHOR_CAP);
            // The retired wid still never rebinds at cap.
            anchors.note_genuine_snapshot(retained(&[(7, 4243)]), true, &set(&[7]));
            assert!(!anchors.allows(7, Some(&app(4243))));
            assert!(anchors.tombstones.contains(&7));
            assert_eq!(anchors.remembered_len(), AX_ANCHOR_CAP);
        }

        #[test]
        fn anchor_equality_is_exact_subject_not_pid() {
            // Two joins of the same subject are equal; joins of different
            // subjects are not, even back-to-back (pins the `CFEqual`
            // semantics the fence relies on, headless).
            let first = app(4242);
            let second = app(4242);
            assert!(ax_elements_equal(&first, &first));
            assert!(ax_elements_equal(&first, &second));
            assert!(!ax_elements_equal(&first, &app(4243)));
        }
    }
}
