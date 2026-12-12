#![forbid(unsafe_code)]

//! Scoped-tile native input: exact-chord catalogue plus owned sources.
//!
//! The catalogue mirrors the Windows `FOCUS_MOVE_ROWS` + `RESIZE_ROWS` rows
//! (read-only reference: letters plus separate arrow rows, Shift selecting
//! the move arm, Alt selecting the resize arm) with the Ctrl role filled by
//! the configured [`ProbeModifier`] (default Ctrl; pass `--ctrl meta` for
//! the Cmd chord space), the float toggle on `G` (Windows `Win+G` / KDE
//! `Meta+G` parity), the parent orientation toggle on `O` (Windows
//! `Win+O` / KDE `Meta+O` parity), maximize on `M` (Windows `Win+M`
//! / KDE `Meta+M` parity), and the neutral current-workspace tiling toggle
//! on `Y` (Windows `Win+Y` / KDE `Meta+Y` parity):
//!
//! - focus: `<Mod>+H/J/K/L` and `<Mod>+arrows` (8 chords);
//! - move: `<Mod>+Shift+H/J/K/L` and `<Mod>+Shift+arrows` (8 chords);
//! - float: `<Mod>+G` (1 chord);
//! - grow: `<Mod>+Alt+H/J/K/L` and `<Mod>+Alt+arrows` (8 chords, outwards);
//! - shrink: `<Mod>+Alt+Shift+H/J/K/L` and `<Mod>+Alt+Shift+arrows`
//!   (8 chords, inwards);
//! - orientation: `<Mod>+O` (1 chord);
//! - maximize: `<Mod>+M` (1 chord);
//! - workspace toggle: `<Mod>+Y` (1 chord, current workspace only).
//!
//! Matching is exact everywhere (extra modifiers fail; Caps/Fn bits sit
//! outside the mask per the existing matcher contract). Key codes are Mac
//! virtual keycodes (`CGKeyCode` space).
//!
//! This catalogue is macOS-local glue over the shared core commands (it
//! mirrors the Windows/KDE defaults chord-for-chord but lives here because
//! no shared pure catalogue exists in `tiler-core` — the Windows
//! `binding_catalog` and the KDE `planShortcutCatalog` are each local too).
//! Digits and workspace selects/sends, fullscreen, and sticky stay out of
//! THIS catalogue: numbered and
//! auxiliary workspace rows live in [`crate::workspace_input`] (defined and
//! exactly matchable, but with no product execution yet, so never armed
//! here), the current-workspace tiling toggle maps to the neutral
//! core-owned flip (no adapter mode cache or policy), maximize maps to the
//! core-owned composed route (no adapter
//! policy), and fullscreen/sticky need native state writes with no core
//! command behind them (fullscreen windows stay untouched by ordinary
//! tiling per the selected product rule).
//!
//! Sources are continuous and owned: the input owner creates, drives, and
//! destroys its guard on its own thread; callbacks stay minimal
//! (exact-chord compare, non-blocking forward of exact matches only,
//! atomics) and never touch the core, AX, logging, or blocking calls. The
//! tap is the sole input route; off parks. No raw input is logged anywhere
//! (counters only).
//!
//! Wake discipline: the owner parks in its thread runloop through
//! [`RunloopWake`], so the tap source services input and OS disable
//! notifications with no timed slice. Every sticky producer (runtime stop,
//! fixture directive, session notification) stores its flag FIRST and
//! signals the shared [`MainWakeSignal`] SECOND; the owner snapshots the
//! generation FIRST and takes the flags/channel SECOND, then parks only
//! when no work is pending. The one coalesced [`HOST_EVENT_FALLBACK`]
//! deadline is periodic TAP HEALTH (tap-enabled readback plus Secure
//! Input) for a run with an explicitly subscribed session source
//! ([`TapTileFactory::with_session_notifications`]); session/lock/
//! foreground transitions then arrive event-driven through
//! [`TapSessionNotifier`] and take a full fresh gate. Without that
//! subscription (diagnostic users) the same deadline retains the full
//! session fallback. Subscribed quiet turns schedule that deadline on
//! the process-wide one-second grid ([`crate::host_recovery_grid`])
//! from the `now` saved heading into the check, so quiet health wakes
//! coalesce with other grid lanes; unsubscribed and released-lane
//! checks keep the relative cadence, and the shared deadline crossing
//! between lanes stays within the 1 s bound with no immediate re-fire.
//! Real events never reset or shorten the health deadline, and a
//! notification handler never postpones it.
//!
//! Scoped eligibility (see [`crate::input_eligibility`]) gates AFTER
//! suppression (consume-first, Windows parity): the owner attests fresh
//! session/foreground/scope/topology facts outside the callback and
//! publishes to one lock-free admission cache; the tap callback always
//! consumes owned exact chords while interception is held. Every scoped
//! owned KeyDown takes ONE live receipt snapshot: the current global-release
//! gate runs first (a cached grant can never authorize a hit after a
//! lock/Secure Input transition, and a veto releases interception), then
//! admission reuses a fresh grant or re-attests once from that same snapshot
//! (no repeated session/Secure Input/frontmost reads) and re-binds its
//! SLPS/topology legs. Unrelated and key-up edges read nothing. Refused hits
//! drop owner-side without effects;
//! a fresh grant still re-binds the live SLPS to the attested NSWorkspace
//! PID and requires the typed topology to remain known. Fullscreen, an empty Space, and an
//! absent or lagging AX focus do not deny an explicit command. Only the
//! global lock / Secure Input / unknown-session release passes events
//! untouched from inside the
//! callback. The tap owner recreates its guard on return from a global
//! release to avoid a user-disabled sticky cycle. Scoped sources start
//! denied until attested (hits refuse until then); the `input-session`
//! fixture uses an explicit unrestricted test gate for its known post
//! targets (strict per-edge oracle still enforced).
//!
//! Keyboard layout (product tap only): the tile main thread resolves
//! the active layout and publishes it here; this owner compiles each
//! spec's `want_code` to the resolved physical code while `key_code`
//! stays the stable catalogue identity the tap forwards, so admission
//! and the runtime semantic matcher consume one canonical edge under
//! any layout. A changed layout swaps the complete immutable spec
//! table and installs a fresh guard in one owner turn (never under a
//! prohibiting gate or fixture hold; an equivalent layout recreates
//! nothing), only once the channel ahead of it has drained, over the
//! retained channel, reporting moved canonical codes back for the
//! input owner to reset only the toggle holds they stranded.

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
    mpsc,
};
use std::time::Instant;

use serde::{Deserialize, Serialize};

use crate::config::ProbeModifier;
#[cfg(any(target_os = "macos", test))]
use crate::controller_notifications::ControllerNotificationKind;
use crate::controller_notifications::{ControllerNotificationState, SessionHint};
use crate::dev_selection::TileScope;
use crate::ffi::{MainWakeSignal, RunloopWake, TapChordSpec, TapHit, TapPump, TapSource};
use crate::input::cg_flag_bits;
use crate::input_eligibility::{AdmissionCache, AdmissionRefusal, TopologyContextStore};
use crate::input_match::TapKeyKind;
#[cfg(any(target_os = "macos", test))]
use crate::input_policy::KeyboardLayout;
use crate::input_policy::{
    DisableAction, DisableKind, disable_action, unnotified_disable_action,
    unverified_reenable_action,
};
/// Mac virtual keycodes live in [`crate::input_policy`] (single home for the
/// product input-policy slice); re-exported here so the catalogue, matcher
/// tables and existing tests keep resolving through this module.
pub use crate::input_policy::{
    KEY_DOWN, KEY_G, KEY_H, KEY_J, KEY_K, KEY_L, KEY_LEFT, KEY_M, KEY_O, KEY_RIGHT, KEY_UP, KEY_Y,
};
use crate::runtime::{InputDirection, InputSemanticAction};
use crate::runtime_backend::{InputSource, InputSourceFactory, RawKeyEvent};
use crate::runtime_types::TileBinding;

use crate::host_recovery_grid::HostRecoveryGrid;
/// `CGEventFlags` Shift bit (matches [`cg_flag_bits`] mask space).
pub const CG_SHIFT_BIT: u64 = 0x0002_0000;
/// `CGEventFlags` Alternate bit (matches [`cg_flag_bits`] mask space).
pub const CG_ALT_BIT: u64 = 0x0008_0000;

/// Coalesced fallback interval and process-grid tick, defined ONCE in
/// [`crate::host_recovery_grid`] so the tap fallback and the shared
/// grid can never drift apart; re-exported here (its historical home)
/// for existing callers. See that definition for the full contract.
pub use crate::host_recovery_grid::HOST_EVENT_FALLBACK;

/// Next subscribed-quiet fallback deadline from a saved `now`: the
/// latest [`HostRecoveryGrid`] tick at or before
/// `now + HOST_EVENT_FALLBACK` — the first grid tick strictly after
/// `now` (normal domain `now >= origin`), lying in
/// `(now, now + HOST_EVENT_FALLBACK]`. A turn landing exactly on a tick
/// schedules the FOLLOWING tick (never an immediate re-fire, so no
/// busy loop), a late turn skips missed ticks (no catch-up burst), and
/// the fallback bound is never extended. Callers pass the `now` saved
/// heading into the health check, not a re-read after the readback, so
/// readback latency cannot drift the phase. Only the subscribed quiet
/// lane uses this; unsubscribed diagnostic and released/held-gate
/// return checks keep the relative `now + HOST_EVENT_FALLBACK` cadence
/// (see the shared-deadline crossing notes on the
/// `TapTileSource` `next_fallback` field).
#[must_use]
pub(crate) fn subscribed_fallback_deadline(grid: HostRecoveryGrid, now: Instant) -> Instant {
    grid.at_or_before(now + HOST_EVENT_FALLBACK)
}

/// Event-driven session notifier for one tap factory: a thin handle over
/// the tile controller's shared sticky notification state
/// ([`ControllerNotificationState`], built on this factory's wake), so
/// lock/unlock hint semantics are ONE implementation —
/// [`SessionHint::Inactive`] after a resign/lock publication,
/// [`SessionHint::Active`] after became-active/unlock, foreground
/// activations carrying a turn with no direction. The tile controller
/// publishes ONE authoritative combined hint per taken host-gate turn
/// ([`TapSessionNotifier::publish`] with its state's current
/// `session_hint()`) instead of replaying per-kind marks — a
/// lock→unlock or unlock→lock burst coalesces to the latest combined
/// hint here, never to a replayed intermediate; this notifier's
/// publications poke the tap owner's runloop wake instead of the main
/// one. Hints only tighten: an
/// `Inactive` hint releases even while the session dictionary still
/// lags unlocked, and an `Active` hint never enables by itself — the
/// owner always confirms with a full fresh gate before enabling.
/// Cheap to clone into observer callbacks; every publish is flags
/// first, signal second (see [`ControllerNotificationState::mark`]).
#[derive(Debug, Clone)]
pub struct TapSessionNotifier {
    state: ControllerNotificationState,
}

impl TapSessionNotifier {
    fn new(wake: MainWakeSignal) -> Self {
        Self {
            state: ControllerNotificationState::with_wake(wake),
        }
    }

    /// Publish the tile controller's authoritative combined hint for
    /// one taken host-gate turn: the current sticky `session_hint()` of
    /// the tile's shared state (`Some(Active)`/`Some(Inactive)`), or
    /// `None` for a directionless turn (foreground), which leaves the
    /// sticky hint level untouched. Flags first, signal second (the
    /// shared state's mark protocol); bursts coalesce to the latest
    /// combined hint. Seed once after subscribing (before the runtime
    /// starts) with the then-current hint so the owner's first turn
    /// sees the direction in force.
    #[cfg(any(target_os = "macos", test))]
    pub(crate) fn publish(&self, hint: Option<SessionHint>) {
        self.state.mark(match hint {
            Some(SessionHint::Active) => ControllerNotificationKind::ScreenUnlocked,
            Some(SessionHint::Inactive) => ControllerNotificationKind::ScreenLocked,
            None => ControllerNotificationKind::ForegroundActivated,
        });
    }

    /// Owner-side take (owner thread only): true once per coalesced
    /// host-gate burst (session/screen/foreground), false when nothing
    /// is pending. Discovery kinds are not marked on this state.
    pub(crate) fn take_turn(&self) -> bool {
        self.state.take_host_gate()
    }

    /// Latest sticky session-direction hint (shared semantics with the
    /// tile controller; read alongside the owner's fresh gate).
    pub(crate) fn session_hint(&self) -> Option<SessionHint> {
        self.state.session_hint()
    }
}

/// Owner action for one taken session turn — the single transition seam
/// every session-driven release/return passes through (notification
/// turns and the released periodic return alike): a positive
/// [`SessionHint::Inactive`] releases without consulting a possibly
/// lagging dictionary; otherwise the full fresh gate decides, and an
/// `Active` hint the gate contradicts keeps a bounded recheck (lagging
/// dictionary) instead of enabling.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SessionReleaseAction {
    /// Release interception; `recheck` keeps the bounded periodic
    /// deadline alive while hint and gate disagree.
    Release { recheck: bool },
    /// Released and the gate confirms the ordinary unlocked state:
    /// finish the release and install a fresh guard.
    ReturnToHeld,
    /// Already held and the gate confirms the ordinary unlocked state.
    StayHeld,
}

/// Pure session-turn decision (no OS touch), executed by
/// `TapTileSource::apply_session_turn` on every taken notification.
#[must_use]
pub(crate) const fn session_release_action(
    hint: Option<SessionHint>,
    live_gate: Option<&'static str>,
    released: bool,
) -> SessionReleaseAction {
    if let Some(SessionHint::Inactive) = hint {
        return SessionReleaseAction::Release { recheck: false };
    }
    match live_gate {
        Some(_) => SessionReleaseAction::Release {
            recheck: matches!(hint, Some(SessionHint::Active)),
        },
        None if released => SessionReleaseAction::ReturnToHeld,
        None => SessionReleaseAction::StayHeld,
    }
}

/// Whether a released tap keeps its 1 s periodic return check (no OS
/// touch). Parks only when a notification guarantees the return: a
/// current inactive hint (its Active counterpart wakes the owner;
/// the top-of-loop turn applies it over any older release cause), or
/// the lock-screen gate (guaranteed activation turns). Direct Locked,
/// Unknown, and Secure Input with no inactive notice stay periodic.
#[must_use]
pub(crate) fn released_periodic_recheck(
    subscribed: bool,
    hint: Option<SessionHint>,
    gate_reason: Option<&'static str>,
    gate_recheck: bool,
) -> bool {
    !subscribed
        || gate_recheck
        || (hint != Some(SessionHint::Inactive) && gate_reason != Some("lock-screen"))
}

/// The scoped-tile chord catalogue: 8 focus chords, 8 move
/// chords (Shift arm), 8 grow chords (Alt arm, outwards), 8 shrink chords
/// (Alt+Shift arm, inwards), the float toggle, the orientation toggle, the
/// maximize toggle, and the neutral current-workspace tiling toggle. The
/// Ctrl-role modifier applies at tuning time
/// ([`tap_specs_for`]), so the table itself is modifier-free.
/// Duplicate-free by construction; validated by
/// [`RuntimeConfig::validate`]. No row carries the auxiliary workspace arm
/// (workspace rows live in [`crate::workspace_input`]).
#[must_use]
pub fn tile_catalogue() -> Vec<TileBinding> {
    let mut out = Vec::with_capacity(36);
    let focus = [
        (KEY_H, InputDirection::Left),
        (KEY_J, InputDirection::Down),
        (KEY_K, InputDirection::Up),
        (KEY_L, InputDirection::Right),
        (KEY_LEFT, InputDirection::Left),
        (KEY_DOWN, InputDirection::Down),
        (KEY_UP, InputDirection::Up),
        (KEY_RIGHT, InputDirection::Right),
    ];
    for (key_code, direction) in focus {
        out.push(TileBinding {
            key_code,
            shift: false,
            alt: false,
            aux: false,
            action: InputSemanticAction::FocusStep { direction },
        });
    }
    for (key_code, direction) in focus {
        out.push(TileBinding {
            key_code,
            shift: true,
            alt: false,
            aux: false,
            action: InputSemanticAction::MoveStep { direction },
        });
    }
    for (key_code, direction) in focus {
        out.push(TileBinding {
            key_code,
            shift: false,
            alt: true,
            aux: false,
            action: InputSemanticAction::ResizeStep {
                direction,
                mode: tiler_core::contract::ResizeMode::Outwards,
            },
        });
    }
    for (key_code, direction) in focus {
        out.push(TileBinding {
            key_code,
            shift: true,
            alt: true,
            aux: false,
            action: InputSemanticAction::ResizeStep {
                direction,
                mode: tiler_core::contract::ResizeMode::Inwards,
            },
        });
    }
    out.push(TileBinding {
        key_code: KEY_G,
        shift: false,
        alt: false,
        aux: false,
        action: InputSemanticAction::ToggleFloat,
    });
    out.push(TileBinding {
        key_code: KEY_O,
        shift: false,
        alt: false,
        aux: false,
        action: InputSemanticAction::ToggleOrientation,
    });
    out.push(TileBinding {
        key_code: KEY_M,
        shift: false,
        alt: false,
        aux: false,
        action: InputSemanticAction::ToggleMaximize,
    });
    out.push(TileBinding {
        key_code: KEY_Y,
        shift: false,
        alt: false,
        aux: false,
        action: InputSemanticAction::ToggleWorkspaceTiling,
    });
    out
}

/// One tap spec for one binding: exact `(want, mask)` flags (Shift, Alt,
/// and auxiliary arms folded in) plus the callback match code and the
/// forwarded catalogue identity.
fn tap_spec_for_binding(
    modifier: ProbeModifier,
    binding: &TileBinding,
    want_code: i64,
) -> TapChordSpec {
    let (mut want_flags, flags_mask) = cg_flag_bits(modifier);
    if binding.shift {
        want_flags |= CG_SHIFT_BIT;
    }
    if binding.alt {
        want_flags |= CG_ALT_BIT;
    }
    if binding.aux {
        want_flags |= crate::input_policy::aux_flag_for(modifier);
    }
    TapChordSpec {
        want_flags,
        flags_mask,
        want_code,
        key_code: binding.key_code,
    }
}

/// Tap specs for one catalogue: exact `(want, mask)` per chord with the
/// Shift, Alt, and auxiliary workspace arms folded into `want` under the
/// same mask. Every spec is admitted through the same owner-side gate.
/// The match code is the catalogue (legacy ANSI) code itself, so this is
/// the plain-ANSI compilation the input-session diagnostics and physical
/// fixtures post against.
#[must_use]
pub fn tap_specs_for(modifier: ProbeModifier, bindings: &[TileBinding]) -> Vec<TapChordSpec> {
    bindings
        .iter()
        .map(|binding| tap_spec_for_binding(modifier, binding, i64::from(binding.key_code)))
        .collect()
}

/// Layout-aware tap specs: `want_code` is the resolved PHYSICAL code for
/// the active layout (the callback matches hardware events against it),
/// while `key_code` stays the stable catalogue identity the tap forwards
/// on a hit. Positional keys (digits, arrows) resolve to their own
/// physical code; a mnemonic the layout leaves unresolved compiles to
/// the `-1` sentinel no hardware event can match. Admission and the
/// runtime semantic matcher consume only the forwarded stable edge, so
/// they never reinterpret a hit through a different layout.
#[cfg(any(target_os = "macos", test))]
#[must_use]
pub(crate) fn tap_specs_with_layout(
    modifier: ProbeModifier,
    bindings: &[TileBinding],
    layout: &KeyboardLayout,
) -> Vec<TapChordSpec> {
    bindings
        .iter()
        .map(|binding| {
            let want_code = layout.translate(binding.key_code).map_or(-1, i64::from);
            tap_spec_for_binding(modifier, binding, want_code)
        })
        .collect()
}

/// Recompile existing specs for a new layout by remapping each spec's
/// `want_code` from its stable `key_code` (order, identities, and flags
/// untouched — no bindings needed), plus the moved-code bitset: bit
/// `key_code` set when that catalogue code's physical match code
/// changed. The input owner resets only toggle holds recorded on moved
/// codes (their releases strand on the old physical code); unmoved
/// holds keep their real key-up. Pure.
#[cfg(any(target_os = "macos", test))]
#[must_use]
pub(crate) fn remap_specs_for_layout(
    specs: &[TapChordSpec],
    layout: &KeyboardLayout,
) -> Option<(Vec<TapChordSpec>, u128)> {
    let mut remapped = None;
    let mut moved = 0;
    for (index, spec) in specs.iter().enumerate() {
        let want_code = layout.translate(spec.key_code).map_or(-1, i64::from);
        if want_code != spec.want_code {
            remapped.get_or_insert_with(|| specs.to_vec())[index].want_code = want_code;
            if spec.key_code < 128 {
                moved |= 1u128 << spec.key_code;
            }
        }
    }
    remapped.map(|specs| (specs, moved))
}

/// Pure interception gate: `Some(reason)` while interception must be
/// released, `None` in the ordinary unlocked state. The actual session lock
/// verdict (login-done plus on-console legs, never just the loginwindow
/// heuristic) gates first and unknown refuses; Secure Input `Active` gates;
/// the lock screen (`loginwindow` frontmost) and an unreadable frontmost
/// gate; `Unknown` Secure Input proceeds per the existing contract. Static
/// tokens only — never titles, keys, or content.
#[must_use]
pub fn interception_gate(
    secure_active: Option<bool>,
    frontmost: Option<(i32, String)>,
    session: crate::ffi::SessionLock,
) -> Option<&'static str> {
    match session {
        crate::ffi::SessionLock::Unlocked => {}
        crate::ffi::SessionLock::Locked => return Some("session-locked"),
        crate::ffi::SessionLock::Unknown => return Some("session-unknown"),
    }
    if secure_active == Some(true) {
        return Some("secure-input-active");
    }
    match frontmost {
        None => Some("session-unknown"),
        Some((_, bundle)) if crate::focus::is_loginwindow_bundle(&bundle) => Some("lock-screen"),
        Some((pid, _)) if pid <= 1 => Some("session-unknown"),
        Some(_) => None,
    }
}

/// Live interception gate over current OS state (the tap owner releases
/// interception while gated). Unknown Secure Input proceeds; anything gated
/// holds until the ordinary unlocked state returns.
///
/// Threading: the session-dict read is a plain thread-safe C call and the
/// frontmost read is the justified off-main model query (see
/// [`crate::ffi::frontmost_app`]).
fn live_gate() -> Option<&'static str> {
    interception_gate(
        crate::ffi::secure_input_known(),
        crate::ffi::frontmost_app(),
        crate::ffi::session_state().lock,
    )
}

/// Refuse input-source creation outside the ordinary unlocked desktop.
/// Checked BEFORE any tap install (never intercept
/// while locked, unknown, Secure Input active, or frontmost unreadable):
/// an unknown session refuses rather than arming blind. Runs on the input
/// owner thread; reads are the thread-safe session C call, Secure Input
/// state, and the justified off-main frontmost query (see
/// [`crate::ffi::frontmost_app`]).
fn creation_gate() -> Result<(), String> {
    match crate::ffi::session_state().lock {
        crate::ffi::SessionLock::Unlocked => {}
        crate::ffi::SessionLock::Locked => {
            return Err("refusing input source: session locked".to_owned());
        }
        crate::ffi::SessionLock::Unknown => {
            return Err("refusing input source: session unknown".to_owned());
        }
    }
    if crate::ffi::secure_input_known() == Some(true) {
        return Err("refusing input source: Secure Input active".to_owned());
    }
    match crate::ffi::frontmost_app() {
        None => Err("refusing input source: frontmost unreadable".to_owned()),
        Some((_, bundle)) if crate::focus::is_loginwindow_bundle(&bundle) => {
            Err("refusing input source: lock screen".to_owned())
        }
        Some((pid, _)) if pid <= 1 => Err("refusing input source: frontmost unreadable".to_owned()),
        Some(_) => Ok(()),
    }
}

/// Live SLPS front PID as a plain u32 (owner thread only; read inside the
/// one receipt attest snapshot, never in the callback).
fn live_slps_pid() -> Option<u32> {
    crate::ffi::slps_front_pid()
        .ok()
        .and_then(|p| u32::try_from(p).ok())
}

/// One cheap live attest snapshot (owner thread only, never the callback):
/// session, Secure Input, NSWorkspace frontmost identity, SLPS front, exact
/// scope, plus one plain typed-topology store read. No AX window facts are
/// read or required. No SLS, no logging anywhere on this path.
fn attest_live(
    scope: &TileScope,
    store: Option<&Arc<TopologyContextStore>>,
) -> crate::input_eligibility::AttestSnapshot {
    use crate::input_eligibility::{AttestSnapshot, SnapshotSession};
    let session = match crate::ffi::session_state().lock {
        crate::ffi::SessionLock::Unlocked => SnapshotSession::Unlocked,
        crate::ffi::SessionLock::Locked => SnapshotSession::Locked,
        crate::ffi::SessionLock::Unknown => SnapshotSession::Unknown,
    };
    let secure_active = crate::ffi::secure_input_known();
    let frontmost = crate::ffi::frontmost_app();
    let frontmost_pid = frontmost.as_ref().map(|(pid, _)| *pid as u32);
    let frontmost_bundle = frontmost
        .as_ref()
        .map(|(_, bundle)| bundle.as_str())
        .filter(|bundle| !bundle.is_empty());
    let slps_pid = live_slps_pid();
    let lock_screen = frontmost_bundle.is_some_and(crate::focus::is_loginwindow_bundle);
    let scope_allowed = scope.allows_effect(frontmost_bundle);
    let topology_known = store.is_some_and(|store| store.known());
    AttestSnapshot {
        session,
        secure_active,
        lock_screen,
        frontmost_pid,
        frontmost_bundle_known: frontmost_bundle.is_some(),
        own_pid: std::process::id(),
        slps_pid,
        scope_allowed,
        topology_known,
    }
}

// -- Tap owned source --------------------------------------------------------

/// Continuous tap input factory over the tile catalogue (explicit opt-in
/// only). Exact-chord KeyDown/KeyUp pairs suppress; everything unmatched
/// passes. Secure Input / lock gating releases interception while gated
/// and resumes narrowly when the ordinary unlocked state returns; every
/// observed disable (timeout notification, user-input notification, or an
/// enabled readback that disagrees with a Held fallback turn) is a logged
/// recoverable state — the same tap re-enables when it verifies, otherwise
/// a fresh tap installs over the same chords — and only a hard creation
/// denial refuses. Input admission gates AFTER suppression (consume-first:
/// owned chords always consume while held; the owner refuses each consumed
/// hit without effects while the one admission cache reads denied); the
/// owner recreates its guard on return from a global release to avoid a
/// user-disabled sticky cycle.
/// Tile drag-preview Escape watch wiring: route-armed flag, coalesced
/// pending flag (never lost), unsuppressed forward channel, and the
/// full-queue drop counter. `None` disables (every non-tile caller).
type DragEscapeWiring = Option<(
    Arc<AtomicBool>,
    Arc<AtomicBool>,
    mpsc::SyncSender<TapHit>,
    Arc<AtomicU32>,
)>;

/// One fixed-reason row in the terminal consumed-refusal tally. `reason`
/// serializes to its fixed kebab-case token; no keys, flags, or free-form
/// text ever appear in the row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConsumedRefusalCount {
    pub reason: AdmissionRefusal,
    pub count: u64,
}

/// Fixed-width per-run tally of consumed owned KeyDowns refused owner-side.
/// The factory and every guard it installs share one tally, so counts stay
/// cumulative across guard recreations and survive the owner's retirement.
/// Nothing logs per row; the owner keeps its own bounded first/50th line.
#[derive(Debug)]
pub struct ConsumedRefusalTally {
    counts: [AtomicU64; AdmissionRefusal::ALL.len()],
}

impl Default for ConsumedRefusalTally {
    fn default() -> Self {
        Self {
            counts: std::array::from_fn(|_| AtomicU64::new(0)),
        }
    }
}

impl ConsumedRefusalTally {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Count one refused hit; return this reason's cumulative count for the
    /// owner's bounded log stride.
    pub(crate) fn record(&self, reason: AdmissionRefusal) -> u64 {
        self.counts[reason as usize].fetch_add(1, Ordering::SeqCst) + 1
    }

    /// Settled snapshot in fixed reason order, zero classes omitted. Rows
    /// carry the typed reason (no per-reason `String` allocation).
    #[must_use]
    pub fn snapshot(&self) -> Vec<ConsumedRefusalCount> {
        AdmissionRefusal::ALL
            .iter()
            .filter_map(|reason| {
                let count = self.counts[*reason as usize].load(Ordering::SeqCst);
                (count > 0).then_some(ConsumedRefusalCount {
                    reason: *reason,
                    count,
                })
            })
            .collect()
    }
}

pub struct TapTileFactory {
    modifier: ProbeModifier,
    bindings: Vec<TileBinding>,
    /// Latest complete resolved keyboard layout published by the tile
    /// main thread (product tap only; diagnostics never publish, so
    /// their specs stay plain ANSI). Latest wins; the input owner takes
    /// it on its next turn. Plain data behind a mutex, filled on the
    /// main thread and taken on the owner thread — no OS read crosses.
    #[cfg(any(target_os = "macos", test))]
    keyboard_layout: Arc<Mutex<Option<KeyboardLayout>>>,
    refusal: Arc<Mutex<Option<String>>>,
    gated_ms: Arc<AtomicU64>,
    /// Fixture-only one-shot callback stall (milliseconds, 0 = off, max
    /// 2000): provokes a REAL OS `TapDisabledByTimeout` on the first
    /// exact-match KeyDown. Set only by [`TapTileFactory::with_stall_once`],
    /// which only the `input-session --stall-once-ms` leg uses; the tile
    /// controller never sets it.
    stall_once_ms: u64,
    /// Latest tap counters published by the live source (per pump slice
    /// plus a final write on drop): matched/suppressed/deliveries plus
    /// timeout re-enables, user-input notifications, and
    /// enabled-readback-only recoveries, all carried across fresh-guard
    /// recreations. Read after the owner joins for terminal evidence,
    /// or mid-run for the fault-injection leg.
    report: Arc<Mutex<crate::ffi::TapSourceReport>>,
    /// Fixture-only DIRECT disable hold (false = off): while set, the input
    /// owner parks the tap directly OS-disabled (`CGEventTapEnable(false)`)
    /// instead of pumping, so exact chords pass through. Set only by the
    /// `input-session --direct-disable-hold-ms` leg via
    /// [`TapTileFactory::set_direct_hold`]; the tile controller never sets
    /// it (production behavior unchanged: the flag stays false).
    direct_hold: Arc<AtomicBool>,
    /// Latest actual OS tap-state readback (`CGEventTapIsEnabled`, published
    /// by the owner thread): 0 = directly disabled, 1 = enabled,
    /// 2 = unknown (no reading yet). Read-only; the DIRECT leg gates on
    /// this, never on a callback atomic alone.
    direct_enabled: Arc<AtomicU64>,
    /// Fixture-only EXPLICIT re-arm request (false = idle): while set, the
    /// input owner drops its old tap guard WITHOUT a same-tap re-enable and
    /// installs a FRESH `TapSource` over the same chords and tap placement
    /// on the same owner thread, then clears the hold and bumps
    /// `rearm_epoch`. Set only by the `input-session --direct-rearm` leg via
    /// [`TapTileFactory::request_rearm`]; the tile controller never sets it
    /// (production behavior unchanged: the flag stays false).
    rearm_requested: Arc<AtomicBool>,
    /// Fixture-only one-shot disable-once fault (false = idle): while set,
    /// the input owner disables the tap directly ONCE
    /// (`CGEventTapEnable(false)`) WITHOUT setting the DIRECT hold and
    /// WITHOUT assuming which notification the OS emits for a self-disable
    /// (measured live: a UserInput notification with a verified same-tap
    /// re-enable) — then keeps pumping so the tap recovers automatically and
    /// the leg reports the ACTUAL kind (user-input vs unnotified
    /// enabled-readback counters, never a timeout claim without the actual
    /// counter). Set only by the `input-session --disable-once` leg via
    /// [`TapTileFactory::request_disable_once`]; the tile controller never
    /// sets it (production behavior unchanged: the flag stays false).
    disable_once_fault: Arc<AtomicBool>,
    /// Fresh-source epoch: bumped once per completed EXPLICIT re-arm on the
    /// owner thread. The `--direct-rearm` leg gates its new-generation proof
    /// on this increment plus a fresh `==true` state readback.
    rearm_epoch: Arc<AtomicU64>,
    /// Product selection for eligibility (scoped allowlist or unscoped
    /// ordinary apps; disabled = never eligible until set).
    scope: TileScope,
    /// Lock-free cached admission for every armed chord (starts denied
    /// until attested; fixture unrestricted gate starts eligible with
    /// per-edge oracle).
    admission: Arc<AdmissionCache>,
    /// Shared typed current-topology context (the tile publishes it before
    /// input; `None` = unknown topology, which denies). Plain `Mutex` plus
    /// plain data, consulted outside the callback only.
    topology: Option<Arc<TopologyContextStore>>,
    /// Consumed exact-chord KeyDowns refused owner-side after suppression
    /// (never actions, never effects), tallied by exact reason. Rate-limited
    /// logging stays in `note_consumed_refusal`; this shared tally is the
    /// exact stop count across every guard recreation.
    consumed_refusals: Arc<ConsumedRefusalTally>,
    /// Matched tap edges left in an owner channel when a guard was retired
    /// or the source stopped (never triaged). Read with the consumed-refusal
    /// rows so every matched edge has exactly one terminal bucket.
    unhandled_edges: Arc<AtomicU64>,
    /// Owned KeyDowns discarded because the current receipt snapshot hit
    /// the global-release gate (lock/unknown session, Secure Input active,
    /// lock screen, unusable frontmost). The edge was consumed and never
    /// forwarded; the stop summary folds this into the ignored bucket so
    /// the matched-edge partition stays exact.
    gated_edges: Arc<AtomicU64>,
    /// Tile drag-preview Escape watch (`None` = unset: every non-drag
    /// caller): while the flag reads true, an otherwise-unmatched Escape
    /// KeyDown forwards unsuppressed on the escape channel so the client
    /// still receives the key and the main-thread drag session observes
    /// the cancel edge. Applied to every tap guard this factory installs
    /// (initial plus fresh-guard recreations). Set once via
    /// [`TapTileFactory::with_drag_escape_watch`]; the tile drag route is
    /// the only production caller.
    drag_escape: DragEscapeWiring,
    /// Shared runloop wake: installed by the owner thread's source and
    /// signalled by every sticky producer (runtime stop through
    /// [`InputSource::stop_wake`], fixture directives here, session
    /// notifications through the notifier below) only AFTER its flag is
    /// stored. Detached until install; a signal before install stays
    /// visible through the generation. `pub(crate)` for the unit-test
    /// wake-generation protocol proof (same-crate tests only).
    pub(crate) wake: MainWakeSignal,
    /// Explicitly subscribed session source (`None` = diagnostic default:
    /// the full 1 s fallback, unchanged). Set once via
    /// [`TapTileFactory::with_session_notifications`]; the product tile
    /// controller is the only production caller, and the notifier it
    /// hands to its observers shares this factory's wake.
    session_notifier: Option<TapSessionNotifier>,
    /// Main-loop wake signalled after a terminal refusal is recorded
    /// (see [`TapTileFactory::with_refusal_wake`]; `None` = no poke,
    /// the pre-existing scan-on-turn behavior).
    refusal_wake: Option<MainWakeSignal>,
}

impl TapTileFactory {
    pub fn new(modifier: ProbeModifier, bindings: Vec<TileBinding>) -> Result<Self, String> {
        if bindings.is_empty() {
            return Err("tap tile input needs a non-empty chord table".to_owned());
        }
        for binding in &bindings {
            binding.validate()?;
        }
        Ok(Self {
            modifier,
            bindings,
            #[cfg(any(target_os = "macos", test))]
            keyboard_layout: Arc::new(Mutex::new(None)),
            refusal: Arc::new(Mutex::new(None)),
            gated_ms: Arc::new(AtomicU64::new(0)),
            consumed_refusals: Arc::new(ConsumedRefusalTally::new()),
            unhandled_edges: Arc::new(AtomicU64::new(0)),
            gated_edges: Arc::new(AtomicU64::new(0)),
            stall_once_ms: 0,
            report: Arc::new(Mutex::new(crate::ffi::TapSourceReport {
                matched: 0,
                suppressed: 0,
                deliveries: 0,
                dropped: 0,
                reenables_after_timeout: 0,
                user_disables: 0,
                unnotified_disables: 0,
            })),
            direct_hold: Arc::new(AtomicBool::new(false)),
            direct_enabled: Arc::new(AtomicU64::new(2)),
            rearm_requested: Arc::new(AtomicBool::new(false)),
            rearm_epoch: Arc::new(AtomicU64::new(0)),
            disable_once_fault: Arc::new(AtomicBool::new(false)),
            scope: TileScope::scoped_disabled(),
            admission: Arc::new(AdmissionCache::new_scoped()),
            topology: None,
            drag_escape: None,
            wake: MainWakeSignal::detached(),
            session_notifier: None,
            refusal_wake: None,
        })
    }

    /// Explicitly subscribe this factory to event-driven session/lock/
    /// foreground transitions (product tile path only; diagnostic
    /// `input-session` users never call this and keep the full 1 s
    /// fallback). The periodic deadline then carries tap health only
    /// (tap-enabled readback plus Secure Input); transitions arrive
    /// through the [`TapSessionNotifier`] from
    /// [`TapTileFactory::session_notifier`] and take a full fresh gate
    /// on the owner. A second call is a no-op (the first notifier, with
    /// its coalesced state, stays wired).
    #[must_use]
    pub fn with_session_notifications(mut self) -> Self {
        if self.session_notifier.is_none() {
            self.session_notifier = Some(TapSessionNotifier::new(self.wake.clone()));
        }
        self
    }

    /// Cloneable notifier for the subscribing observer callbacks, or
    /// `None` when [`TapTileFactory::with_session_notifications`] was
    /// never called. The tile controller grabs this once after building
    /// the factory (before `Runtime::start`), seeds it once with its
    /// shared state's current hint (`publish(state.session_hint())`),
    /// and after each taken host-gate turn on its own state publishes
    /// that state's then-current combined hint the same way — one
    /// authoritative publish per turn, never a per-kind replay.
    #[must_use]
    pub fn session_notifier(&self) -> Option<TapSessionNotifier> {
        self.session_notifier.clone()
    }

    /// Signal `wake` (the tile main-loop wake) immediately AFTER the
    /// owner records a terminal refusal in the factory's refusal slot,
    /// so the tile loop observes it on its next wake instead of a
    /// later periodic scan (slot first, signal second — the refusal is
    /// sticky truth by the time the poke lands). Without this builder
    /// the refusal surfaces only on the tile's own turns, as before.
    #[must_use]
    pub fn with_refusal_wake(mut self, wake: MainWakeSignal) -> Self {
        self.refusal_wake = Some(wake);
        self
    }

    /// Publish the latest complete resolved keyboard layout for the tap
    /// owner (tile main thread only, after a main-thread TIS read):
    /// store FIRST, signal the factory wake SECOND, so the owner takes
    /// the layout on its next turn and swaps specs in one turn. A layout
    /// equal to the owner's current one recreates nothing there.
    #[cfg(target_os = "macos")]
    pub(crate) fn publish_keyboard_layout(&self, layout: KeyboardLayout) {
        *self
            .keyboard_layout
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = Some(layout);
        self.wake.signal();
    }

    /// Latest published keyboard layout, if any (peeked by the
    /// owner-side initial compile in `create`; the owner clears the
    /// owed slot on its first equivalent-layout turn).
    #[cfg(any(target_os = "macos", test))]
    fn latest_keyboard_layout(&self) -> Option<KeyboardLayout> {
        *self
            .keyboard_layout
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    /// Arm the tile drag-preview Escape watch: while `active` reads true,
    /// an otherwise-unmatched Escape KeyDown forwards unsuppressed on
    /// `escape_tx`. The tile drag route is the only production caller (set
    /// before `Runtime::start`; applied to every guard this factory
    /// installs, including fresh-guard recreations).
    #[must_use]
    pub fn with_drag_escape_watch(
        mut self,
        active: Arc<AtomicBool>,
        escape_pending: Arc<AtomicBool>,
        escape_tx: mpsc::SyncSender<TapHit>,
        escape_dropped: Arc<AtomicU32>,
    ) -> Self {
        self.drag_escape = Some((active, escape_pending, escape_tx, escape_dropped));
        self
    }

    /// Apply the drag Escape watch to a freshly installed tap guard
    /// (initial plus every fresh-guard recreation); `None` is a no-op.
    fn arm_drag_escape(&self, tap: &TapSource) {
        if let Some((active, pending, tx, dropped)) = &self.drag_escape {
            tap.set_drag_escape_watch(
                Arc::clone(active),
                Arc::clone(pending),
                tx.clone(),
                Arc::clone(dropped),
            );
        }
    }

    /// Set the product selection for eligibility (normal tile path;
    /// ineligible until attested facts).
    #[must_use]
    pub fn with_scope(mut self, scope: TileScope) -> Self {
        self.scope = scope;
        self
    }

    /// Share the typed topology context store (tile wires this before
    /// `Runtime::start`; `None` (default) keeps topology unknown, which
    /// denies every armed chord until wired).
    #[must_use]
    pub fn with_topology_store(mut self, store: Arc<TopologyContextStore>) -> Self {
        self.topology = Some(store);
        self
    }

    /// Fixture-only explicit unrestricted test gate (input-session known
    /// post targets with strict per-edge oracle). Normal tile must never
    /// call this.
    #[must_use]
    pub fn with_unrestricted_test_gate(mut self) -> Self {
        self.admission = Arc::new(AdmissionCache::new_unrestricted_test_gate());
        self
    }

    /// Lock-free cached admission for every armed chord (owner-published,
    /// owner-read after suppression).
    #[must_use]
    pub fn admission(&self) -> Arc<AdmissionCache> {
        Arc::clone(&self.admission)
    }

    /// Opt in to the fixture-only one-shot callback stall (see field docs).
    /// Builder; `input-session --stall-once-ms` only, never production tile.
    pub fn with_stall_once(mut self, stall_ms: u64) -> Self {
        self.stall_once_ms = stall_ms;
        self
    }

    /// Probe-only stall seam state: true only after [`TapTileFactory::with_stall_once`].
    /// The product tile construction never calls that builder, so a
    /// production factory always reads false here (pinned by test).
    /// Test-only: production code paths never branch on the stall seam.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn stall_armed(&self) -> bool {
        self.stall_once_ms > 0
    }

    /// Fixture-only DIRECT disable hold control (see field docs): `true`
    /// parks the tap directly OS-disabled on the owner thread, `false`
    /// resumes the standard source pump with a single direct re-enable on
    /// the hold-to-release transition. `input-session`
    /// `--direct-disable-hold-ms` only; never production tile.
    pub fn set_direct_hold(&self, hold: bool) {
        // Sticky flag FIRST, wake SECOND: the owner re-takes the flag after
        // every park return, so a signal racing the store is never lost.
        self.direct_hold.store(hold, Ordering::SeqCst);
        self.wake.signal();
    }

    /// Fixture-only EXPLICIT re-arm request (see field docs): the owner drops
    /// its old tap guard without a same-tap re-enable and installs a FRESH
    /// source on the same thread, then clears the hold and bumps the epoch.
    /// `input-session --direct-rearm` only; never production tile. A hard
    /// creation-denial refusal is never masked: the owner records it and the
    /// leg fails closed.
    pub fn request_rearm(&self) {
        self.rearm_requested.store(true, Ordering::SeqCst);
        self.wake.signal();
    }

    /// Fixture-only one-shot disable-once fault (see field docs): the owner
    /// disables the tap directly once without a fixture hold and without
    /// assuming the OS notification kind, so the leg reports the actual
    /// recovery kind. `input-session --disable-once` only; never production
    /// tile.
    pub fn request_disable_once(&self) {
        self.disable_once_fault.store(true, Ordering::SeqCst);
        self.wake.signal();
    }

    /// Fresh-source epoch (see field docs): 0 until the first completed
    /// EXPLICIT re-arm on the owner thread.
    #[must_use]
    pub fn rearm_epoch(&self) -> u64 {
        self.rearm_epoch.load(Ordering::SeqCst)
    }

    /// Latest actual OS tap-state readback (`CGEventTapIsEnabled` as
    /// published by the owner thread): `Some(true)` enabled, `Some(false)`
    /// directly disabled, `None` no reading yet. The DIRECT leg gates on
    /// this.
    #[must_use]
    pub fn latest_direct_enabled(&self) -> Option<bool> {
        match self.direct_enabled.load(Ordering::SeqCst) {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
    }

    /// Truthful refusal recorded by the owner (user disable); `None` means
    /// no refusal.
    #[must_use]
    pub fn refusal(&self) -> Option<String> {
        self.refusal
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone()
    }

    /// Milliseconds the owner spent gated (interception released).
    #[must_use]
    pub fn gated_ms(&self) -> u64 {
        self.gated_ms.load(Ordering::SeqCst)
    }

    /// Latest tap counters published by the live source (see field docs).
    #[must_use]
    pub fn latest_report(&self) -> crate::ffi::TapSourceReport {
        *self
            .report
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    /// Nonzero consumed-refusal rows (owner-side, after suppression),
    /// cumulative across guard recreations and readable after the input
    /// owner retires. The stop summary samples this once; the bounded
    /// per-reason log stays in `note_consumed_refusal`.
    #[must_use]
    pub fn consumed_refusals(&self) -> Vec<ConsumedRefusalCount> {
        self.consumed_refusals.snapshot()
    }

    /// Matched tap edges left in an owner channel when a guard was retired
    /// or the source stopped (never triaged into an action or an ignore).
    /// The stop summary adds the engine-side closed-lane count separately.
    #[must_use]
    pub fn unhandled_edges(&self) -> u64 {
        self.unhandled_edges.load(Ordering::SeqCst)
    }

    /// Owned KeyDowns discarded by the current receipt gate (consumed but
    /// never forwarded). The stop summary folds this into the ignored
    /// bucket so matched edges still partition exactly.
    #[must_use]
    pub fn gated_edges(&self) -> u64 {
        self.gated_edges.load(Ordering::SeqCst)
    }
}

impl InputSourceFactory for TapTileFactory {
    fn create(&self) -> Result<Box<dyn InputSource>, String> {
        // Gate BEFORE the tap install: never intercept while locked, unknown,
        // Secure Input active, or frontmost unreadable.
        creation_gate()?;
        // A seeded sticky inactive hint refuses creation outright — even
        // when the authoritative dictionary read above still lags
        // unlocked behind the lock notification — rather than installing
        // a tap that would intercept until the owner's first turn. The
        // hint level stays sticky in the shared state; an unlock publish
        // supersedes it for any later creation attempt.
        if self
            .session_notifier
            .as_ref()
            .and_then(|notifier| notifier.session_hint())
            == Some(SessionHint::Inactive)
        {
            return Err(
                "refusing input source: session inactive hint (lock precedes dictionary)"
                    .to_owned(),
            );
        }
        // Install the owner runloop wake before the tap can deliver: the
        // shared signal already exists (the factory retained it), and a
        // stop published before this point is still caught by the sticky
        // `stop` check before the first park.
        let wake = RunloopWake::install_with_signal(self.wake.clone())
            .map_err(|cause| format!("input wake refused: {cause}"))?;
        // Initial layout: the tile main publishes before the runtime
        // starts, so the first guard already matches the active layout;
        // an unpublished factory (every diagnostic) compiles plain ANSI.
        #[cfg(any(target_os = "macos", test))]
        let layout = self
            .latest_keyboard_layout()
            .unwrap_or_else(|| KeyboardLayout::new(None));
        #[cfg(any(target_os = "macos", test))]
        let specs = tap_specs_with_layout(self.modifier, &self.bindings, &layout);
        #[cfg(not(any(target_os = "macos", test)))]
        let specs = tap_specs_for(self.modifier, &self.bindings);
        let (tx, rx) = mpsc::sync_channel::<TapHit>(64);
        let tap = if self.stall_once_ms > 0 {
            // Fixture-only stall leg (input-session, unrestricted gate):
            // no scoped eligibility on the stalled guard itself — the leg's
            // per-edge oracle plus the stall/timeout proof carry it.
            TapSource::create_stall_once(&specs, true, &tx, self.stall_once_ms)
                .map_err(|e| e.to_string())?
        } else {
            TapSource::create_scoped(&specs, true, &tx).map_err(|e| e.to_string())?
        };
        self.arm_drag_escape(&tap);
        // First fallback deadline: a subscribed run joins the process
        // grid at its creation tick (in `(now, now + HOST_EVENT_FALLBACK]`,
        // coalescing with the controller once it shares the grid); an
        // unsubscribed diagnostic run keeps the relative cadence.
        let started = Instant::now();
        let next_fallback = if self.session_notifier.is_some() {
            subscribed_fallback_deadline(HostRecoveryGrid::process(started), started)
        } else {
            started + HOST_EVENT_FALLBACK
        };
        Ok(Box::new(TapTileSource {
            tap,
            wake,
            rx,
            tx,
            specs,
            #[cfg(any(target_os = "macos", test))]
            layout_slot: Arc::clone(&self.keyboard_layout),
            #[cfg(any(target_os = "macos", test))]
            pending_moved_toggles: 0,
            refusal: Arc::clone(&self.refusal),
            gated_ms: Arc::clone(&self.gated_ms),
            report: Arc::clone(&self.report),
            consumed_refusals: Arc::clone(&self.consumed_refusals),
            unhandled_edges: Arc::clone(&self.unhandled_edges),
            gated_edges: Arc::clone(&self.gated_edges),
            carried: crate::ffi::TapSourceReport {
                matched: 0,
                suppressed: 0,
                deliveries: 0,
                dropped: 0,
                reenables_after_timeout: 0,
                user_disables: 0,
                unnotified_disables: 0,
            },
            direct_hold: Arc::clone(&self.direct_hold),
            direct_enabled: Arc::clone(&self.direct_enabled),
            rearm_requested: Arc::clone(&self.rearm_requested),
            rearm_epoch: Arc::clone(&self.rearm_epoch),
            disable_once_fault: Arc::clone(&self.disable_once_fault),
            holding_direct: false,
            scope: self.scope.clone(),
            admission: Arc::clone(&self.admission),
            topology: self.topology.clone(),
            next_fallback,
            session_notifier: self.session_notifier.clone(),
            refusal_wake: self.refusal_wake.clone(),
            gate_reason: None,
            gate_recheck: false,
            gate_since: None,
            was_ineligible: false,
            drag_escape: self.drag_escape.clone(),
        }))
    }

    fn describe(&self) -> &'static str {
        "tile-tap"
    }
}

struct TapTileSource {
    tap: TapSource,
    /// Thread-affine runloop wake (owner thread only): real tap events and
    /// disable notifications return the park as a handled source, and every
    /// sticky producer signals it. Installed once per owner and kept across
    /// fresh tap guards.
    wake: RunloopWake,
    rx: mpsc::Receiver<TapHit>,
    /// Retained sender for the one lifetime channel: every fresh guard
    /// (recovery, gate return, re-arm, layout swap) is created over a
    /// clone of it. Normal fresh installs drain/count queued hits as
    /// retired (see `swap_fresh_guard`); the layout swap runs only on
    /// an empty channel, so its queued-ordering proof needs no buffer.
    /// The callback runs synchronously on this owner thread only while
    /// the owner runloop is pumped (its park), and guard creation/drop
    /// never pump (they only add/remove the runloop source), so no hit
    /// can arrive mid-swap or queue from the fresh guard before the
    /// retirement drain.
    tx: mpsc::SyncSender<TapHit>,
    /// Current specs: the callback table for the installed guard.
    /// Replaced wholesale in one owner turn only after a fresh guard
    /// over the candidate specs is installed; equality against a
    /// candidate decides recreation (equivalent layouts never recreate).
    specs: Vec<TapChordSpec>,
    /// Shared latest-layout slot from the factory (product tap only).
    #[cfg(any(target_os = "macos", test))]
    layout_slot: Arc<Mutex<Option<KeyboardLayout>>>,
    /// Moved-canonical-code bitset accumulated by layout swaps, taken
    /// by the input owner after `next` (see
    /// [`InputSource::take_toggle_hold_invalidation`]).
    #[cfg(any(target_os = "macos", test))]
    pending_moved_toggles: u128,
    refusal: Arc<Mutex<Option<String>>>,
    gated_ms: Arc<AtomicU64>,
    report: Arc<Mutex<crate::ffi::TapSourceReport>>,
    /// Cumulative counters from retired guards: each fresh-guard install
    /// folds the old guard's final snapshot in here, so every published
    /// report is cumulative across recreations (kinds stay distinct — a
    /// readback-only recovery never lands in the timeout count). The final
    /// outcome after the latest stop rides the same slot.
    carried: crate::ffi::TapSourceReport,
    direct_hold: Arc<AtomicBool>,
    direct_enabled: Arc<AtomicU64>,
    rearm_requested: Arc<AtomicBool>,
    rearm_epoch: Arc<AtomicU64>,
    disable_once_fault: Arc<AtomicBool>,
    holding_direct: bool,
    scope: TileScope,
    admission: Arc<AdmissionCache>,
    topology: Option<Arc<TopologyContextStore>>,
    /// Next periodic turn deadline, SHARED by the held quiet lane and
    /// the released return-check lane — crossings matter. Re-arming is
    /// fixed-rate (real events and session notifications neither reset
    /// nor shorten it; only a periodic turn moves it): a subscribed
    /// quiet turn re-arms on the process grid (first tick strictly
    /// after its saved `now`, at most 1 s out), while every other turn
    /// — unsubscribed diagnostic, non-quiet readback, and every
    /// released-lane return check — re-arms relatively at
    /// `now + HOST_EVENT_FALLBACK`. A release crossing inherits the
    /// held lane's deadline (a grid tick at most 1 s out, so the first
    /// return check is never delayed past the bound, and the released
    /// lane's relative re-arm then guarantees progress); a return
    /// crossing inherits the released lane's relative deadline, so the
    /// first held turn fires there and a quiet turn then realigns to
    /// the grid within one interval — never an immediate re-fire.
    next_fallback: Instant,
    /// Subscribed session source, when the factory opted in (`None` =
    /// full 1 s fallback, the diagnostic behavior).
    session_notifier: Option<TapSessionNotifier>,
    /// Main-loop wake signalled after `note_refusal` records a
    /// terminal refusal (cloned from the factory; `None` = no poke).
    refusal_wake: Option<MainWakeSignal>,
    /// Reason of the current global release (the releasing gate's static
    /// token) while `was_ineligible` holds; with `gate_recheck` and the
    /// current hint it decides the periodic deadline (see
    /// [`released_periodic_recheck`]; the token alone proves no provenance).
    gate_reason: Option<&'static str>,
    /// True while the last taken notification's positive held hint and
    /// the full fresh gate disagreed (lagging dictionary): a bounded
    /// periodic recheck runs until they agree.
    gate_recheck: bool,
    /// Start of the current global-release interval (`gated_ms` accrual).
    gate_since: Option<Instant>,
    /// True while the last loop observed the global release gate (lock
    /// screen, Secure Input, unknown session) with interception released.
    /// On return to the ordinary unlocked state the owner drops the old
    /// guard and installs a FRESH scoped source on this same thread (new
    /// epoch) to avoid a disabled sticky cycle; a recorded hard refusal
    /// still fails closed and is never auto-overridden. Scoped
    /// ineligibility never sets this: ineligible foregrounds consume, and
    /// each consumed hit refuses owner-side below without effects.
    was_ineligible: bool,
    /// Consumed-then-refused KeyDown hits (owner-side, after suppression):
    /// exactly one tally row per refused edge, with bounded per-reason
    /// logging in [`Self::note_consumed_refusal`] (first sighting plus every
    /// 50th; static tokens and counts only — never keys, flags, or content).
    consumed_refusals: Arc<ConsumedRefusalTally>,
    /// Matched tap edges left in a retired guard's channel (or this
    /// source's channel at stop) without owner-side triage. Exactly one
    /// shared total, readable after the owner retires.
    unhandled_edges: Arc<AtomicU64>,
    /// Owned KeyDowns consumed and discarded by the receipt gate (see the
    /// factory field); folded into the stop summary's ignored bucket.
    gated_edges: Arc<AtomicU64>,
    /// Tile drag-preview Escape watch (cloned from the factory at
    /// creation; applied to every guard this owner installs, including
    /// fresh-guard recreations). `None` = unset.
    drag_escape: DragEscapeWiring,
}

/// True when a consumed hit matches an armed exact chord (pure, no OS
/// touch). The hit carries the spec's stable catalogue `key_code` (the
/// callback matched the hardware event against the physical `want_code`
/// and forwarded the identity), so admission compares that canonical
/// forwarded edge — never a layout-specific physical code — and a hit
/// queued before a layout swap admits identically under the new specs.
/// Unowned events are forwarded, never dropped, so the input
/// owner re-matches exactly and ignores them; an unowned key can never be
/// swallowed here.
#[must_use]
pub(crate) fn consumed_hit_owned(
    specs: &[crate::ffi::TapChordSpec],
    key_code: u32,
    flags: u64,
) -> bool {
    specs
        .iter()
        .any(|spec| spec.key_code == key_code && (flags & spec.flags_mask) == spec.want_flags)
}

/// Admit a dequeued owned KeyDown (owner thread only, never the callback).
/// This is the cached-only helper used by unit seams: a fresh grant must
/// still name the live SLPS foreground and the typed topology must still be
/// known, and a denial reads no native state. Production receipt triage
/// goes through [`crate::input_eligibility::receipt_admission`] with the
/// live attest closure so an absent/stale grant is refreshed once. The
/// unrestricted fixture gate bypasses the bind; its posts carry a strict
/// per-edge oracle.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn dequeue_admission(
    cache: &AdmissionCache,
    live_slps: impl FnOnce() -> Option<u32>,
    topology_known: impl FnOnce() -> bool,
) -> Result<(), AdmissionRefusal> {
    crate::input_eligibility::receipt_admission(cache, || {}, live_slps, topology_known)
}

/// Pure channel-drain mapping for one received hit (no OS touch, no
/// logging): the exact continue-vs-return `TapTileSource::next` applies
/// after the pump. Every up and every unowned down becomes the exact
/// `RawKeyEvent` the input owner re-matches downstream without calling
/// admission; an owned down calls `admit` once and propagates its refusal,
/// so a refused channel input can never escape as an action.
pub(crate) fn drain_received_hit(
    specs: &[TapChordSpec],
    hit: &TapHit,
    admit: impl FnOnce() -> Result<(), AdmissionRefusal>,
) -> Result<RawKeyEvent, AdmissionRefusal> {
    if hit.down && consumed_hit_owned(specs, hit.key_code, hit.flags) {
        admit()?;
    }
    Ok(RawKeyEvent {
        kind: if hit.down {
            TapKeyKind::KeyDown
        } else {
            TapKeyKind::KeyUp
        },
        flags: hit.flags,
        key_code: hit.key_code,
        tap_us: hit.tap_us,
    })
}

/// Count and discard every hit still queued on a retired owner channel
/// (pure channel operation; no OS, logging, or scheduling change). Each
/// queued hit was already counted as `matched` by the tap callback, so the
/// caller adds this exact count to the unhandled-edge total instead of
/// letting the receiver drop silently.
#[must_use]
pub(crate) fn drain_queued_hits(rx: &mpsc::Receiver<crate::ffi::TapHit>) -> u64 {
    let mut drained = 0u64;
    while rx.try_recv().is_ok() {
        drained += 1;
    }
    drained
}

/// Pure cumulative tap report: fold one retired guard's final snapshot into
/// the running total (saturating per field). Fresh guards start their own
/// counters at zero, so without this fold every recreation would reset the
/// terminal evidence; with it the published report stays cumulative across
/// recoveries while the timeout / user-input / readback-only kinds stay
/// distinct. No desktop effect.
#[must_use]
pub(crate) fn accumulate_tap_report(
    total: crate::ffi::TapSourceReport,
    add: crate::ffi::TapSourceReport,
) -> crate::ffi::TapSourceReport {
    crate::ffi::TapSourceReport {
        matched: total.matched.saturating_add(add.matched),
        suppressed: total.suppressed.saturating_add(add.suppressed),
        deliveries: total.deliveries.saturating_add(add.deliveries),
        dropped: total.dropped.saturating_add(add.dropped),
        reenables_after_timeout: total
            .reenables_after_timeout
            .saturating_add(add.reenables_after_timeout),
        user_disables: total.user_disables.saturating_add(add.user_disables),
        unnotified_disables: total
            .unnotified_disables
            .saturating_add(add.unnotified_disables),
    }
}

/// Exact stop-summary reconciliation for matched tap edges. Each matched
/// edge ends in exactly one terminal bucket:
///
/// `matched = dispatched + ignored + consumed_refused + channel_dropped
///            + unhandled + dispatch_closed`
///
/// These are edge counts, deliberately distinct from `input_forwarded`
/// (processed engine actions, which also include non-tap routes such as
/// mouse gestures and indicator selections) and from `tap_report.suppressed`
/// (a suppression decision, not a terminal destination). `dispatched`
/// counts edges accepted by the engine control lane; downstream job
/// invalidation at shutdown is action accounting, not lost tap edges.
/// `ignored` includes owned chord downs the receipt gate discarded while
/// interception was released (the engine never saw them, so they cannot
/// appear in the input owner's own ignored counter).
#[cfg(any(target_os = "macos", test))]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct TapEdgeTally {
    pub(crate) matched: u64,
    pub(crate) dispatched: u64,
    pub(crate) ignored: u64,
    pub(crate) consumed_refused: u64,
    pub(crate) channel_dropped: u64,
    pub(crate) unhandled: u64,
    pub(crate) dispatch_closed: u64,
}

#[cfg(any(target_os = "macos", test))]
impl TapEdgeTally {
    /// Sum of the terminal buckets (saturating, matching the report fold).
    #[must_use]
    pub(crate) fn accounted(&self) -> u64 {
        self.dispatched
            .saturating_add(self.ignored)
            .saturating_add(self.consumed_refused)
            .saturating_add(self.channel_dropped)
            .saturating_add(self.unhandled)
            .saturating_add(self.dispatch_closed)
    }

    /// True only when every matched edge has exactly one terminal bucket.
    #[must_use]
    pub(crate) fn reconciled(&self) -> bool {
        self.matched == self.accounted()
    }
}

/// Pure explicit-fixture-hold predicate: true while the input owner is
/// deliberately parking the tap directly OS-disabled for observation
/// (`direct_hold` set) or is finishing the hold-to-release transition
/// (`holding_direct`). The production health check bypasses recovery only
/// here — production code never sets either flag, so the bypass is
/// structurally fixture-only. No desktop effect.
#[must_use]
pub(crate) const fn fixture_hold_active(direct_hold: bool, holding_direct: bool) -> bool {
    direct_hold || holding_direct
}

impl TapTileSource {
    /// Apply the drag Escape watch to a freshly installed tap guard
    /// (initial plus every fresh-guard recreation); `None` is a no-op.
    fn arm_drag_escape(&self, tap: &TapSource) {
        if let Some((active, pending, tx, dropped)) = &self.drag_escape {
            tap.set_drag_escape_watch(
                Arc::clone(active),
                Arc::clone(pending),
                tx.clone(),
                Arc::clone(dropped),
            );
        }
    }

    fn publish_report(&self) {
        let snapshot = accumulate_tap_report(self.carried, self.tap.report());
        *self
            .report
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = snapshot;
    }

    fn publish_direct_enabled(&self) {
        let enabled = self.tap.is_tap_direct_enabled();
        self.direct_enabled
            .store(u64::from(enabled), Ordering::SeqCst);
    }

    /// Enter a global-release interval: release interception, start the
    /// `gated_ms` accrual once, and remember to install a fresh guard when
    /// the ordinary unlocked state returns. `reason` is the releasing
    /// gate's static token (with the current hint and `gate_recheck` it
    /// later decides the periodic deadline).
    fn release_for_gate(&mut self, reason: &'static str) {
        self.tap.set_enabled(false);
        self.gate_since.get_or_insert_with(Instant::now);
        self.gate_reason = Some(reason);
        self.was_ineligible = true;
    }

    /// Finish the global-release interval and accrue its real elapsed
    /// duration (no timed-slice approximation). Clearing
    /// `was_ineligible` here is what actually returns the loop to held
    /// servicing after the fresh guard installs; without it every
    /// return would re-enter the released branch on the next turn.
    fn finish_gate_interval(&mut self) {
        if let Some(since) = self.gate_since.take() {
            let elapsed = since.elapsed().as_millis().min(u128::from(u64::MAX)) as u64;
            self.gated_ms.fetch_add(elapsed, Ordering::SeqCst);
        }
        self.was_ineligible = false;
        self.gate_reason = None;
        self.gate_recheck = false;
    }

    /// Finish the release interval and install the fresh guard for the
    /// return to held — the single return dispatch shared by the
    /// notification turn and the released periodic turn. The current
    /// hint is re-read immediately before reinstalling: an inactive
    /// notice that raced the caller's fresh gate check stays released
    /// (returns true; the next notification turn applies it). A
    /// recreation refusal is already recorded truthfully by
    /// `recreate_on_return_to_held`; this only publishes the final
    /// counters, logs the static line, and reports failure (false) so
    /// the caller ends the source fail-closed.
    fn return_to_held(&mut self) -> bool {
        if self
            .session_notifier
            .as_ref()
            .is_some_and(|notifier| notifier.session_hint() == Some(SessionHint::Inactive))
        {
            self.release_for_gate("session-locked");
            return true;
        }
        self.finish_gate_interval();
        if let Err(_reason) = self.recreate_on_return_to_held() {
            self.publish_report();
            eprintln!("tiler-macos tile-tap: scope-return re-arm refused; ending truthfully");
            return false;
        }
        true
    }

    /// Apply one taken session turn (owner thread only; subscribed
    /// runs only): the [`SessionHint::Inactive`] shortcut releases
    /// immediately without trusting a lagging dictionary; every other
    /// turn takes a full fresh gate through the one
    /// [`session_release_action`] seam. The periodic deadline is never
    /// touched here, so events cannot postpone it. Returns false when
    /// the return recreation refused (the caller ends fail-closed).
    fn apply_session_turn(&mut self) -> bool {
        let hint = self
            .session_notifier
            .as_ref()
            .and_then(|notifier| notifier.session_hint());
        // An inactive hint needs no gate read to release; the seam
        // treats the absent gate as its release shortcut.
        let gate = if hint == Some(SessionHint::Inactive) {
            None
        } else {
            live_gate()
        };
        match session_release_action(hint, gate, self.was_ineligible) {
            SessionReleaseAction::Release { recheck } => {
                self.gate_recheck = recheck;
                // Release branches always carry their reason (the
                // inactive shortcut names the lock it positively saw).
                self.release_for_gate(gate.unwrap_or("session-locked"));
                true
            }
            SessionReleaseAction::ReturnToHeld => self.return_to_held(),
            SessionReleaseAction::StayHeld => true,
        }
    }

    fn note_refusal(&self, reason: String) {
        // Slot FIRST, signal SECOND: by the time the main wake lands,
        // the sticky refusal is already readable on the tile loop's
        // turn (never periodic-bound).
        *self
            .refusal
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = Some(reason);
        if let Some(wake) = &self.refusal_wake {
            wake.signal();
        }
    }

    /// Count one consumed-then-refused KeyDown hit with bounded logging:
    /// the first sighting of each reason plus every 50th. Static tokens and
    /// per-reason counts only — never keys, flags, bundles, or content. The
    /// shared tally is exact, independent of the log stride.
    fn note_consumed_refusal(&self, reason: AdmissionRefusal) {
        let count = self.consumed_refusals.record(reason);
        if count == 1 || count.is_multiple_of(50) {
            eprintln!(
                "tiler-macos tile-tap: consumed-refused reason={} consumed-refused-reason-count={count}",
                reason.token()
            );
        }
    }

    /// Drain a retired owner channel into the unhandled-edge total. Every
    /// queued hit was already counted as matched by the tap callback, so
    /// dropping the receiver without this count would break the stop-summary
    /// partition. Bounded by the channel capacity; owner-thread only.
    fn count_unhandled_hits(&self, rx: &mpsc::Receiver<TapHit>) {
        let drained = drain_queued_hits(rx);
        if drained > 0 {
            self.unhandled_edges.fetch_add(drained, Ordering::SeqCst);
        }
    }

    /// Swap in a freshly installed guard on this same owner thread: fold the
    /// retired guard's final snapshot into the cumulative counters FIRST
    /// (terminal evidence survives the recreation with kinds intact), then
    /// replace the guard and republish. Shared by every fresh-guard install
    /// (gate return, timeout recovery, explicit re-arm, layout swap) so no
    /// path resets the counters. The channel itself is retained (every
    /// guard is created over a clone of the retained sender), but a
    /// normal fresh install still RETIRES queued hits: after the old
    /// guard drops, whatever the retained receiver holds is drained and
    /// counted unhandled, exactly as the former per-install channel
    /// retirement did. Two facts make this safe on the shared channel:
    /// the callback cannot run during the swap (it runs synchronously
    /// on this thread only while the owner runloop is pumped at its
    /// park; guard creation/drop only add/remove the runloop source),
    /// so the fresh guard cannot queue anything before this drain; and
    /// the layout-swap caller runs only on an already-empty channel,
    /// so for layout swaps this drain is a no-op by construction.
    fn swap_fresh_guard(&mut self, new_tap: TapSource) {
        self.carried = accumulate_tap_report(self.carried, self.tap.report());
        let old = std::mem::replace(&mut self.tap, new_tap);
        drop(old);
        // Retire queued hits from the retired guard (already counted
        // matched by its callback): drain the retained receiver into
        // the exact unhandled total instead of triaging them under the
        // fresh guard. Empty on the layout path (see above).
        self.count_unhandled_hits(&self.rx);
        self.holding_direct = false;
        self.publish_report();
        self.publish_direct_enabled();
    }

    /// Take the latest published layout ONCE and compile the candidate
    /// specs from that exact taken value (remapped from the current
    /// specs' stable codes). `Some` only when the candidate differs —
    /// a full equivalent layout takes the slot and installs nothing.
    /// Nothing is committed here: callers create the fresh guard over
    /// the candidate first, then assign specs + moved bitset in the
    /// same owner turn, so no mixed table is ever admitted against.
    #[cfg(any(target_os = "macos", test))]
    fn take_layout_candidate(&mut self) -> Option<(Vec<TapChordSpec>, u128)> {
        let latest = self
            .layout_slot
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .take()?;
        remap_specs_for_layout(&self.specs, &latest)
    }

    /// Whether any layout is currently owed (slot non-empty). This only
    /// decides whether the held turn runs its gate check; the specs
    /// installed always come from the single take in
    /// [`Self::take_layout_candidate`], never from this peek.
    #[cfg(any(target_os = "macos", test))]
    fn layout_pending(&self) -> bool {
        self.layout_slot
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .is_some()
    }

    /// Install the fresh guard for one keyboard-layout change (owner
    /// thread only), over the retained channel: older queued hits were
    /// drained before this turn (the caller runs only on an empty
    /// channel), and no hit can arrive during creation/drop (no nested
    /// pump — see [`Self::swap_fresh_guard`]). Callers run the gates
    /// first — this never installs under a lock/Secure Input/unknown
    /// gate or a fixture hold.
    #[cfg(any(target_os = "macos", test))]
    fn install_layout_swap(&mut self) -> Result<(), String> {
        let Some((candidate, moved)) = self.take_layout_candidate() else {
            return Ok(());
        };
        let new_tap = TapSource::create_scoped(&candidate, true, &self.tx)
            .map_err(|cause| format!("keyboard-layout swap re-arm refused: {cause}"))?;
        self.arm_drag_escape(&new_tap);
        self.swap_fresh_guard(new_tap);
        self.specs = candidate;
        self.pending_moved_toggles |= moved;
        Ok(())
    }

    /// Whether a layout swap must defer (owner thread only): a positive
    /// inactive session hint, or the live global-release gate. The owed
    /// layout stays in the slot; the gate return's fresh install
    /// refreshes from it before re-arming.
    #[cfg(any(target_os = "macos", test))]
    fn layout_swap_blocked(&self) -> Option<&'static str> {
        if self
            .session_notifier
            .as_ref()
            .is_some_and(|notifier| notifier.session_hint() == Some(SessionHint::Inactive))
        {
            return Some("session-locked");
        }
        live_gate()
    }

    /// Process one dequeued hit (owner thread only): consume-first
    /// owner refusal on the one admission cache. `Some(event)` returns
    /// to the input owner; `None` continues the loop (a refused down
    /// drops without effects, a receipt-gated down releases the gate).
    /// Owned chord downs take ONE live snapshot: the current
    /// global-release gate runs before any cached grant, and that same
    /// snapshot then feeds admission. Key-ups and unowned keys read no
    /// OS state. The hit's key code is the canonical stable identity,
    /// so this runs identically under any layout's specs.
    fn process_tap_hit(&mut self, hit: TapHit) -> Option<RawKeyEvent> {
        let owned_down = hit.down && consumed_hit_owned(&self.specs, hit.key_code, hit.flags);
        // The unrestricted fixture gate never consults a cached
        // grant, so it keeps its per-edge oracle without extra
        // OS reads; product scoped admission always snapshots.
        let snapshot = (owned_down && !self.admission.is_unrestricted())
            .then(|| attest_live(&self.scope, self.topology.as_ref()));
        if let Some(snapshot) = &snapshot
            && let Some(reason) = crate::input_eligibility::receipt_gate(snapshot)
        {
            // A grant from before the global-release
            // transition never authorizes this hit: release
            // interception, count the consumed edge as
            // ignored, and recreate on the gated return
            // (notification or bounded recheck).
            self.release_for_gate(reason);
            self.gated_edges.fetch_add(1, Ordering::SeqCst);
            return None;
        }
        match drain_received_hit(&self.specs, &hit, || match snapshot.as_ref() {
            Some(snapshot) => {
                crate::input_eligibility::receipt_admission_from_snapshot(&self.admission, snapshot)
            }
            // Only the unrestricted fixture gate reaches
            // admission without a snapshot (`admit` runs
            // exactly for an owned down); it publishes no
            // grant to authorize and never reads OS state.
            None => self.admission.verdict(),
        }) {
            Ok(event) => {
                // Report per delivered edge so the fixture
                // observes counters mid-run; terminal evidence
                // lands on drop.
                self.publish_report();
                Some(event)
            }
            Err(reason) => {
                self.note_consumed_refusal(reason);
                None
            }
        }
    }

    /// EXPLICIT fresh re-arm when requested (owner thread only): drops the old
    /// tap guard WITHOUT a same-tap re-enable and installs a FRESH `TapSource`
    /// over the same chord specs (same placement, `HeadInsertEventTap`,
    /// session tap, exact suppression armed), then clears the DIRECT hold.
    /// Returns `Ok(true)` once per completed re-arm.
    /// A recreation refusal (for example revoked consent) is recorded
    /// truthfully and returns `Err` — never masked, never a fake callback.
    fn maybe_rearm(&mut self) -> Result<bool, String> {
        if !self.rearm_requested.swap(false, Ordering::SeqCst) {
            return Ok(false);
        }
        let new_tap = match TapSource::create_scoped(&self.specs, true, &self.tx) {
            Ok(tap) => tap,
            Err(reason) => {
                let cause = format!("explicit re-arm refused: {reason}");
                self.note_refusal(cause.clone());
                return Err(cause);
            }
        };
        self.arm_drag_escape(&new_tap);
        self.swap_fresh_guard(new_tap);
        self.direct_hold.store(false, Ordering::SeqCst);
        self.rearm_epoch.fetch_add(1, Ordering::SeqCst);
        Ok(true)
    }

    /// Install a FRESH scoped source on this same owner thread (same chords,
    /// same placement), dropping the old guard WITHOUT a same-tap re-enable.
    /// A recreation refusal (for example revoked Accessibility consent)
    /// returns `Err` — never masked, never a fake callback. Shared by
    /// gate-return and disable recovery; callers add their own refusal
    /// context.
    fn install_fresh_scoped(&mut self) -> Result<(), crate::ffi::TapSetupError> {
        // Every caller has already verified the gates that prohibit a
        // new guard (gate return, disable recovery), so take the latest
        // owed layout ONCE here: a layout that crossed the gated
        // interval folds into this install and the fresh guard is born
        // with the latest complete specs (committed below, same turn).
        #[cfg(any(target_os = "macos", test))]
        let layout_candidate = self.take_layout_candidate();
        #[cfg(any(target_os = "macos", test))]
        let specs = layout_candidate
            .as_ref()
            .map_or_else(|| &self.specs, |(candidate, _moved)| candidate);
        #[cfg(not(any(target_os = "macos", test)))]
        let specs = &self.specs;
        let new_tap = TapSource::create_scoped(specs, true, &self.tx)?;
        self.arm_drag_escape(&new_tap);
        self.swap_fresh_guard(new_tap);
        #[cfg(any(target_os = "macos", test))]
        if let Some((candidate, moved)) = layout_candidate {
            self.specs = candidate;
            self.pending_moved_toggles |= moved;
        }
        Ok(())
    }

    /// Owner-side recovery for one disabled tap (timeout notification with
    /// an unverified re-enable already consumed by the pump, a user-input
    /// notification, or an enabled readback that disagrees with a Held pump
    /// turn): re-enable the SAME tap only with an enabled readback, else
    /// install a FRESH scoped source over the same chords and eligibility on
    /// this same owner thread (never a second same-tap enable, never a new
    /// owner or channel). `origin` names the kind for the log line
    /// (timeout vs user-input vs enabled-readback-only); `unnotified`
    /// counts the recovery under `unnotified_disables` instead of the
    /// timeout count. Lock / Secure Input / eligibility gates are consulted
    /// by the caller BEFORE this runs: while blocked the caller parks
    /// released and retries later, so this never overrides trust or
    /// privacy gates. A fresh-creation denial fails closed with `Err` (the
    /// caller records the refusal and ends truthfully).
    fn recover_disabled(&mut self, origin: &'static str, unnotified: bool) -> Result<(), String> {
        if self.tap.reenable_same_tap_verified() {
            if unnotified {
                self.tap.note_unnotified_disabled();
            }
            self.publish_report();
            self.publish_direct_enabled();
            let counts = accumulate_tap_report(self.carried, self.tap.report());
            eprintln!(
                "tiler-macos tile-tap: disabled by {origin}; same-tap re-enable verified (reenables_after_timeout={} user_disables={} unnotified_disables={})",
                counts.reenables_after_timeout, counts.user_disables, counts.unnotified_disables,
            );
            return Ok(());
        }
        self.install_fresh_scoped()
            .map_err(|cause| format!("{origin} recovery re-arm refused: {cause}"))?;
        let counts = accumulate_tap_report(self.carried, self.tap.report());
        eprintln!(
            "tiler-macos tile-tap: {origin} re-enable unverified; fresh tap installed (reenables_after_timeout={} user_disables={} unnotified_disables={})",
            counts.reenables_after_timeout, counts.user_disables, counts.unnotified_disables,
        );
        Ok(())
    }

    /// Fresh guard after a global-release interval (owner thread only):
    /// after a lock / Secure Input / unknown-session interval the old guard
    /// drops WITHOUT a same-tap re-enable and a FRESH scoped source
    /// installs on this same thread (same chords, same placement, same
    /// admission cache), with the admission epoch bumped. A recorded
    /// hard refusal (for example a denied recreation) is never masked: when
    /// a refusal is already recorded this returns `Err` and the run fails
    /// closed instead of auto-overriding it. Scoped denial never
    /// reaches this path (denied foregrounds consume, then refuse
    /// per-hit without effects).
    fn recreate_on_return_to_held(&mut self) -> Result<(), String> {
        if self
            .refusal
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .is_some()
        {
            return Err("tap recreation refused earlier; refusing (no auto-override)".to_owned());
        }
        self.install_fresh_scoped().map_err(|reason| {
            let cause = format!("scope-return re-arm refused: {reason}");
            self.note_refusal(cause.clone());
            cause
        })
    }
}

impl Drop for TapTileSource {
    fn drop(&mut self) {
        // Hits still queued at stop were counted as matched by the callback
        // but never reached triage: count them before the receiver drops.
        self.count_unhandled_hits(&self.rx);
        // Final counters before the tap port invalidates: terminal evidence
        // survives the source (the factory slot outlives the owner thread).
        self.publish_report();
    }
}

impl InputSource for TapTileSource {
    fn next(&mut self, stop: &AtomicBool) -> Option<RawKeyEvent> {
        loop {
            // Causal snapshot FIRST: every producer stores its sticky flag
            // or channel hit BEFORE signalling, so a signal landing after
            // this read makes the park below return without sleeping, and a
            // hit already queued is drained before any wait.
            let seen = self.wake.generation();
            if stop.load(Ordering::SeqCst) {
                return None;
            }
            // Fixture-only EXPLICIT re-arm (`--direct-rearm` only; the flag
            // stays false in every production run): the old guard drops
            // without a same-tap re-enable and a FRESH source installs on
            // this same owner thread. A genuine refusal fails closed here
            // (recorded, never masked). Takes precedence over the hold below
            // so the old disabled guard is never re-enabled on the same tap.
            match self.maybe_rearm() {
                Ok(false) => {}
                Ok(true) => continue,
                Err(_) => return None,
            }
            // Fixture-only one-shot disable-once fault (`--disable-once`
            // only; the flag stays false in every production run, so
            // production behavior below is unchanged): disable the tap
            // directly ONCE with no fixture hold, then keep servicing so the
            // tap recovers automatically through whichever path the OS takes
            // (notification or fallback readback-only); the leg reports the
            // actual kind from the counters.
            if self.disable_once_fault.swap(false, Ordering::SeqCst) {
                self.tap.set_tap_direct_enabled(false);
                self.publish_direct_enabled();
            }
            // Fixture-only DIRECT disable hold (input-session
            // `--direct-disable-hold-ms` only; the flag stays false in every
            // production run, so production behavior below is unchanged):
            // while held, the owner parks the tap directly OS-disabled and
            // publishes the actual `CGEventTapIsEnabled` readback instead of
            // recovering; the hold-to-release transition does a single
            // direct re-enable, then ordinary servicing resumes. The
            // fixture signals the same wake on release, so the deliberate
            // hold owes no periodic deadline of its own.
            if self.direct_hold.load(Ordering::SeqCst) {
                self.tap.set_tap_direct_enabled(false);
                self.publish_direct_enabled();
                self.holding_direct = true;
                let _ = self.wake.park(seen, None);
                continue;
            }
            if self.holding_direct {
                self.tap.set_tap_direct_enabled(true);
                self.publish_direct_enabled();
                self.holding_direct = false;
            }
            // Subscribed session turns (event-driven; taken before any
            // park decision, sticky through coalescing): a publication
            // landing before this turn — including one that arrived while
            // the fixture hold above looped — is applied here through
            // the one seam. The periodic deadline below is untouched, so
            // events cannot postpone it.
            if self
                .session_notifier
                .as_ref()
                .is_some_and(|notifier| notifier.take_turn())
                && !self.apply_session_turn()
            {
                return None;
            }
            // Global release interval (lock screen, Secure Input, unknown
            // session): interception stays released and nothing forwards
            // until the ordinary unlocked state returns and a fresh guard
            // installs. Whether the 1 s periodic return check (full
            // fresh gate, shared `return_to_held` dispatch) runs is
            // decided by [`released_periodic_recheck`] from the current
            // hint, the release token, and any hint/gate disagreement;
            // `return_to_held` rechecks the hint before reinstalling.
            if self.was_ineligible {
                let hint = self
                    .session_notifier
                    .as_ref()
                    .and_then(|notifier| notifier.session_hint());
                let periodic = released_periodic_recheck(
                    self.session_notifier.is_some(),
                    hint,
                    self.gate_reason,
                    self.gate_recheck,
                );
                let now = Instant::now();
                if periodic && now >= self.next_fallback {
                    self.next_fallback = now + HOST_EVENT_FALLBACK;
                    match live_gate() {
                        None => {
                            if !self.return_to_held() {
                                return None;
                            }
                        }
                        Some(reason) => self.gate_reason = Some(reason),
                    }
                    continue;
                }
                let _ = self.wake.park(seen, periodic.then_some(self.next_fallback));
                continue;
            }
            // Notification-driven disable (immediate fast path): the tap
            // callback stored the disable kind on the runloop turn that
            // delivered the notification, and the handled source returned
            // this park. Each kind keeps its existing terminal counter and
            // recovery.
            match self.tap.take_disable() {
                TapPump::Held => {}
                TapPump::TimeoutRecovered => {
                    // Subscribed runs never stay enabled under a gate the
                    // re-enable raced: the full fresh gate runs before
                    // this turn counts as recovered, and a gated turn
                    // releases instead (the fresh-guard return installs
                    // later, gated again).
                    if self.session_notifier.is_some()
                        && let Some(reason) = live_gate()
                    {
                        self.release_for_gate(reason);
                        continue;
                    }
                    // Same-tap re-enable verified by the disable reader
                    // (counted in the report). Static tokens and counts
                    // only.
                    let counts = accumulate_tap_report(self.carried, self.tap.report());
                    self.publish_report();
                    eprintln!(
                        "tiler-macos tile-tap: disabled by timeout; same-tap re-enable verified (reenables_after_timeout={} user_disables={} unnotified_disables={})",
                        counts.reenables_after_timeout,
                        counts.user_disables,
                        counts.unnotified_disables,
                    );
                    continue;
                }
                TapPump::NeedsRecreate => {
                    // The same-tap re-enable did not verify: install a FRESH
                    // tap over the same chords on this same owner thread
                    // (never a second same-tap enable). A recreation refusal
                    // fails closed with the refusal.
                    match unverified_reenable_action() {
                        DisableAction::RecreateFresh => {}
                        DisableAction::ReenableSameTap | DisableAction::RefuseUserDisabled => {
                            unreachable!("timeout recovery never re-enables twice or refuses")
                        }
                    }
                    // Subscribed runs take the full fresh gate before
                    // ANY rearm: gated turns release and defer the fresh
                    // install to the gated return, never enabling under
                    // a lock the notification may have raced.
                    if self.session_notifier.is_some()
                        && let Some(reason) = live_gate()
                    {
                        self.release_for_gate(reason);
                        continue;
                    }
                    if let Err(reason) = self
                        .install_fresh_scoped()
                        .map_err(|cause| format!("timeout recovery re-arm refused: {cause}"))
                    {
                        self.note_refusal(reason);
                        self.publish_report();
                        eprintln!(
                            "tiler-macos tile-tap: timeout recovery refused; ending truthfully"
                        );
                        return None;
                    }
                    let counts = accumulate_tap_report(self.carried, self.tap.report());
                    eprintln!(
                        "tiler-macos tile-tap: timeout re-enable unverified; fresh tap installed (reenables_after_timeout={} user_disables={} unnotified_disables={})",
                        counts.reenables_after_timeout,
                        counts.user_disables,
                        counts.unnotified_disables,
                    );
                    continue;
                }
                TapPump::UserDisabled => {
                    // Logged recoverable state, never terminal by name
                    // alone: the notification name never proves consent
                    // revocation (the surveyed skhd tap-disabled restart
                    // re-enables both kinds). Recovery is
                    // notification-kind-independent: the same tap re-enables
                    // readback regardless of scoped eligibility (consumed
                    // hits refuse per-hit without effects, so re-enabling
                    // into an ineligible foreground is harmless), while the
                    // lock / Secure Input gates still release interception —
                    // while globally gated the owner parks released and
                    // retries later, so recovery never overrides trust or
                    // privacy gates. Only a hard creation denial refuses.
                    match disable_action(DisableKind::UserInput) {
                        DisableAction::ReenableSameTap => {}
                        DisableAction::RecreateFresh | DisableAction::RefuseUserDisabled => {
                            unreachable!("user-input notification recovers via same-tap re-enable")
                        }
                    }
                    if let Some(reason) = live_gate() {
                        self.release_for_gate(reason);
                        continue;
                    }
                    if let Err(reason) = self.recover_disabled("user-input", false) {
                        self.note_refusal(reason);
                        self.publish_report();
                        eprintln!(
                            "tiler-macos tile-tap: user-input recovery refused; ending truthfully"
                        );
                        return None;
                    }
                    continue;
                }
            }
            // One periodic turn per HOST_EVENT_FALLBACK interval, and only
            // for host state that delivers no runloop source. Subscribed
            // runs read tap health only here (Secure Input plus the
            // enabled readback, full fresh gate before any recovery);
            // unsubscribed runs retain the full session fallback. Real
            // input, disable notifications, and session notifications
            // returned above without moving this deadline, so this is not
            // a poll cadence and events cannot postpone it. Only the
            // quiet subscribed turn re-arms on the process grid (from
            // the saved `now` below); every other turn keeps the
            // relative re-arm above, so immediate gate/recovery work
            // and its cadence are unchanged.
            let now = Instant::now();
            if now >= self.next_fallback {
                self.next_fallback = now + HOST_EVENT_FALLBACK;
                let secure_active = crate::ffi::secure_input_known() == Some(true);
                let direct_enabled = self.tap.is_tap_direct_enabled();
                self.direct_enabled
                    .store(u64::from(direct_enabled), Ordering::SeqCst);
                // The one difference between subscription shapes on this
                // turn: the quiet subscribed path (Secure clear, tap
                // enabled) omits the session/frontmost reads entirely.
                // Every other turn — unsubscribed always, subscribed
                // whenever Secure Input is active or the enabled
                // readback disagrees — takes the full fresh gate below
                // before any release, recovery, or rearm.
                let quiet_subscribed =
                    self.session_notifier.is_some() && !secure_active && direct_enabled;
                if quiet_subscribed {
                    // Quiet subscribed health rejoins the process grid
                    // from the SAME saved `now` heading into the check
                    // (the readback above cannot drift the phase): the
                    // tick lies in (now, now + HOST_EVENT_FALLBACK],
                    // so the next turn is neither immediate nor delayed
                    // past the bound. Non-quiet turns keep the relative
                    // re-arm above, including the deadline a release
                    // crossing hands to the gated lane.
                    self.next_fallback =
                        subscribed_fallback_deadline(HostRecoveryGrid::process(now), now);
                }
                if !quiet_subscribed && let Some(reason) = live_gate() {
                    self.release_for_gate(reason);
                    continue;
                }
                // Silent-disable recovery: one actual enabled readback per
                // fallback turn, counted under `unnotified_disables` when it
                // recovers (never as a timeout). The fixture hold bypass is
                // structural: production never sets it, and the hold path
                // returned before this check.
                let held = fixture_hold_active(
                    self.direct_hold.load(Ordering::SeqCst),
                    self.holding_direct,
                );
                match unnotified_disable_action(direct_enabled, held) {
                    None => {}
                    Some(DisableAction::ReenableSameTap) => {
                        if let Err(reason) = self.recover_disabled("enabled-readback-only", true) {
                            self.note_refusal(reason);
                            self.publish_report();
                            eprintln!(
                                "tiler-macos tile-tap: enabled-readback-only recovery refused; ending truthfully"
                            );
                            return None;
                        }
                        continue;
                    }
                    Some(_) => {
                        unreachable!("readback-only recovery re-enables the same tap first")
                    }
                }
                // No idle admission attest: a scoped owned KeyDown with an
                // absent or stale grant re-attests once at receipt.
                self.publish_report();
                continue;
            }
            match self.rx.try_recv() {
                Ok(hit) => match self.process_tap_hit(hit) {
                    Some(event) => return Some(event),
                    None => continue,
                },
                Err(mpsc::TryRecvError::Empty) => {
                    // Keyboard-layout turn (product tap; reached only
                    // held and only on an empty channel — older queued
                    // hits above were drained first, under the specs
                    // that matched them, and no hit can arrive during
                    // the swap: the callback runs only while this
                    // runloop is pumped at its park, and guard
                    // creation/drop never pump). `layout_pending` only
                    // triggers the gate check; `install_layout_swap`
                    // takes the latest layout ONCE and compiles/installs
                    // from that exact taken value. A prohibiting gate
                    // defers to the gated return, whose fresh install
                    // takes the latest owed layout the same way.
                    #[cfg(any(target_os = "macos", test))]
                    if self.layout_pending() {
                        if let Some(reason) = self.layout_swap_blocked() {
                            self.release_for_gate(reason);
                            continue;
                        }
                        if let Err(reason) = self.install_layout_swap() {
                            self.note_refusal(reason);
                            self.publish_report();
                            eprintln!(
                                "tiler-macos tile-tap: keyboard-layout swap refused; ending truthfully"
                            );
                            return None;
                        }
                        continue;
                    }
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    // No sender can ever deliver again (owner teardown):
                    // exit rather than park on a dead channel.
                    return None;
                }
            }
            self.publish_report();
            // One park with one deadline: the periodic tap health turn.
            // Native input, disable notifications, session notifications,
            // fixture directives, and stop all return it immediately;
            // sticky flags remain the truth.
            let _ = self.wake.park(seen, Some(self.next_fallback));
        }
    }

    /// The owner parks in the host runloop, so runtime stop must signal the
    /// same runloop wake after storing the sticky flag (an `unpark` alone
    /// cannot return that park).
    fn stop_wake(&self) -> Option<MainWakeSignal> {
        Some(self.wake.signal_handle())
    }

    #[cfg(any(target_os = "macos", test))]
    fn take_toggle_hold_invalidation(&mut self) -> u128 {
        std::mem::take(&mut self.pending_moved_toggles)
    }
}

// -- Off source (explicit no-input) ------------------------------------------

/// Explicit no-input factory: parks until stop (clean exit, never a dirty
/// EOS) so the tile run proceeds open-loop on AX observations.
pub struct OffTileFactory;

impl InputSourceFactory for OffTileFactory {
    fn create(&self) -> Result<Box<dyn InputSource>, String> {
        Ok(Box::new(OffTileSource))
    }

    fn describe(&self) -> &'static str {
        "tile-off"
    }
}

struct OffTileSource;

impl InputSource for OffTileSource {
    fn next(&mut self, stop: &AtomicBool) -> Option<RawKeyEvent> {
        // True park (no timeout polling): stop/shutdown wakes via `unpark`
        // (an `unpark` before `park` grants a permit, so no wake is lost).
        while !stop.load(Ordering::SeqCst) {
            std::thread::park();
        }
        None
    }
}
