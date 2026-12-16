#![forbid(unsafe_code)]
//! Pure recorder-lane decision core for the fail-open capture-pause lease
//! (`S1` v1, settings architecture 3.1/3.2, gaming `D4.1`).
//!
//! This module is portable and native-call free: it decides, for one
//! physical key event inside the hook callback, whether the event is
//! relayed to the verified Settings client instead of dispatching its
//! tiling action. The callback (`sys`) owns the foreground-pid read,
//! the classifier verdict, the single-slot deposit, and the raw-to-
//! typed translation; this core owns only the pure state machine so
//! it stays unit-testable without hooks:
//!
//! * modifiers and Win keys only track hold state (never relayed,
//!   never consumed here) -- bare-modifier presses are not chords;
//! * a fresh non-modifier down that the classifier consumed (bound,
//!   physically pressed — interim `D4.1`: the existing `vkE8` route
//!   applies only to such chords) while the lease is live, the
//!   foreground belongs to the verified client pid, and the chord is
//!   neither the secure-combination gate nor the unshifted `Win+L`
//!   lock chord is relayed into the single outstanding slot exactly
//!   once; unbound or otherwise unconsumed chords are never relayed
//!   and stay native (manual entry fallback), as do secure-gate and
//!   lock chords (the callback refuses those before classification,
//!   so the classifier never consumes them while capture applies);
//! * paired suppression follows the actual down verdict: a hold
//!   whose down was relayed (or suppressed-occupied) keeps its
//!   repeats and its matching key-up swallowed — no second relay, no
//!   tiling dispatch — until the paired up, whatever later happens
//!   to the lease generation or the foreground. A consumed hold must
//!   never later dispatch as tiling just because focus moved or the
//!   lease was released and re-armed mid-hold; the old-generation
//!   pair closes swallowed and a fresh press is needed to record
//!   under the new lease;
//! * anything else passes through and clears no state, so fail-open
//!   is the default at every fresh event: no lease, lease expired,
//!   foreground lost, unconsumed chord, secure gate, or lock chord
//!   all leave the event native.
//!
//! Lease validity (`live`, `generation`) is supplied by the caller
//! from the lease core's callback-readable snapshot plus its clock
//! read; the foreground check is likewise precomputed by the caller.
//! This core never reads a clock, a pid, or a lock. Whether the
//! relayed down actually entered the slot (vs suppressed-occupied)
//! is reported back through [`RecordLane::mark_held_not_in_slot`]
//! so the callback can keep mask ownership honest: only a chord
//! that entered the slot claims the recorded mask.

use super::chords::is_modifier_vk;
use super::{VK_L, is_win_vk};

/// One physical key event reduced to the scalars the lane decides on.
/// `modifiers` are the classifier-tracked `(ctrl, alt, shift)` at entry;
/// `win` is the classifier-tracked Win level at entry (before this
/// event's own modifier bookkeeping). `classifier_consumed` is the
/// classifier's own verdict for this event (`Some(true)` from
/// `classify_and_queue`): interim `D4.1` relays only explicitly
/// bound, physically pressed, classifier-consumed chords.
/// `generation` is the lease generation at this event (`0` when no
/// lease was ever armed; `>= 1` while one is live).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecordLaneEvent {
    pub vk: u32,
    pub is_up: bool,
    pub win: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub classifier_consumed: bool,
    pub generation: u64,
}

/// Why the lane decided as it did, for the closed diagnostic vocabulary
/// the callback publishes (never any key value). `Relayed` is the only
/// variant that deposits a raw key into the single outstanding slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordLaneDecision {
    /// Fresh down captured for the recorder: caller consumes the event,
    /// suppresses any tiling dispatch for it, and deposits the raw key
    /// into the slot (a refused deposit means suppressed-occupied, and
    /// the caller reports that back via `mark_held_not_in_slot`).
    Relayed,
    /// Paired repeat/up of an already-relayed (or suppressed) hold:
    /// caller consumes, relays nothing, and dispatches nothing. The
    /// pair rides its down verdict until the matching up, across
    /// lease-generation and foreground changes alike.
    SwallowedPair,
    /// Not recording traffic: caller keeps the normal classifier path
    /// untouched (pass-through or existing consumed verdict).
    Pass,
    /// The unshifted `Win+L` lock chord: never consumed, never relayed,
    /// always native (the OS lock gate stays authoritative even while a
    /// lease is armed; manual entry remains the fallback).
    LockChord,
    /// `Ctrl+Alt+vk` (the secure-attention family) or a bare secure
    /// modifier combination: fail open, always native.
    SecureGate,
}

/// Bounded active-recording hold state: one slot per VK for "this
/// physical key's down was relayed, its paired repeat/up rides
/// swallowed". Fixed arrays, no allocation, cleared on the matching
/// up, install, and input-landmark discontinuities — not on lease
/// release/expiry observations: an old-generation hold must close
/// swallowed at its paired up (never dispatch as tiling later), so
/// the hold rides to the up regardless of later lease/focus state.
#[derive(Debug, Clone, Copy)]
pub struct RecordLane {
    /// Lease generation under which the hold opened (`0` = no hold;
    /// live lease generations start at 1).
    held_gen: [u64; 256],
    /// Whether the hold's down actually entered the single slot.
    /// Occupied-suppressed holds ride swallowed the same way but
    /// never claim the recorded mask (nothing was recorded).
    held_in_slot: [bool; 256],
}

impl Default for RecordLane {
    fn default() -> Self {
        Self::new()
    }
}

impl RecordLane {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            held_gen: [0; 256],
            held_in_slot: [false; 256],
        }
    }

    /// Drop every held pair (hook install / state reset only — never
    /// on lease release or generation change: see the type docs).
    pub fn clear(&mut self) {
        self.held_gen = [0; 256];
        self.held_in_slot = [false; 256];
    }

    /// Whether `vk` currently rides a relayed hold. Read-only probe for
    /// tests and the paired-up fast path.
    #[must_use]
    pub fn is_held(&self, vk: u32) -> bool {
        (vk as usize) < 256 && self.held_gen[vk as usize] != 0
    }

    /// Whether the held down for `vk` actually entered the slot (vs
    /// suppressed-occupied). Mask ownership follows this: only an
    /// in-slot down claims (and re-claims on repeats) the recorded
    /// mask trigger.
    #[must_use]
    pub fn held_in_slot(&self, vk: u32) -> bool {
        (vk as usize) < 256 && self.held_in_slot[vk as usize]
    }

    /// Callback report after a relayed down: the chord did not enter
    /// the slot because it was occupied, so the hold is suppressed
    /// (pair still rides swallowed, no tiling) but the recorded mask
    /// must not be claimed for it.
    pub fn mark_held_not_in_slot(&mut self, vk: u32) {
        if (vk as usize) < 256 {
            self.held_in_slot[vk as usize] = false;
        }
    }

    /// The pattern refusals that must never be captured, consumed, or
    /// relayed while capture applies: the secure-attention family
    /// (`Ctrl+Alt+vk`) and the unshifted `Win+L` lock chord. Pure over
    /// the event scalars, so the callback can refuse these *before*
    /// classification (the classifier then never consumes them while
    /// a lease is armed in the verified foreground); `decide` applies
    /// the same patterns to post-classification direct calls.
    #[must_use]
    pub const fn refusal_pattern(ev: &RecordLaneEvent) -> Option<RecordLaneDecision> {
        if ev.ctrl && ev.alt {
            return Some(RecordLaneDecision::SecureGate);
        }
        if ev.vk == VK_L && ev.win && !ev.shift && !ev.ctrl && !ev.alt {
            return Some(RecordLaneDecision::LockChord);
        }
        None
    }

    /// Decide one event. `live` is the lease snapshot's liveness at the
    /// callback's clock read; `foreground_matches` is the caller's
    /// foreground-pid equality against the verified client pid (only
    /// consulted for fresh downs; computed by the caller so this core
    /// stays native-call free).
    ///
    /// Order: held pair first (the pair follows the down verdict
    /// across later lease/foreground changes until its up), then
    /// modifier/Win pass-through, unpaired ups, the interim-`D4.1`
    /// consumed requirement, lease/foreground liveness, and the
    /// secure/lock pattern refusals; a surviving fresh down relays
    /// and opens the hold under `ev.generation`.
    pub fn decide(
        &mut self,
        ev: RecordLaneEvent,
        live: bool,
        foreground_matches: bool,
    ) -> RecordLaneDecision {
        let slot = ev.vk as usize;
        if slot < 256 && self.held_gen[slot] != 0 {
            if ev.is_up {
                self.held_gen[slot] = 0;
                self.held_in_slot[slot] = false;
            }
            return RecordLaneDecision::SwallowedPair;
        }
        if is_win_vk(ev.vk) || is_modifier_vk(ev.vk) {
            return RecordLaneDecision::Pass;
        }
        if ev.is_up {
            // Unpaired up (its down pre-dates the lease or passed
            // natively): pass through untouched.
            return RecordLaneDecision::Pass;
        }
        // Interim D4.1: only a bound, physically pressed,
        // classifier-consumed chord may relay. Unbound/OS-grabbed
        // chords stay native with manual entry as the fallback.
        if !ev.classifier_consumed {
            return RecordLaneDecision::Pass;
        }
        if !live || !foreground_matches {
            return RecordLaneDecision::Pass;
        }
        if let Some(refusal) = Self::refusal_pattern(&ev) {
            return refusal;
        }
        if slot >= 256 {
            return RecordLaneDecision::Pass;
        }
        // A live lease always carries a nonzero generation; the
        // `max(1)` only keeps direct pure-core calls (tests probing
        // decide without a lease) from opening an unclosable hold.
        self.held_gen[slot] = ev.generation.max(1);
        self.held_in_slot[slot] = true;
        RecordLaneDecision::Relayed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::snapkey::{VK_CONTROL, VK_H, VK_LWIN};

    /// Arbitrary non-modifier chord key for lane tests (the catalog H).
    const VK_A_TEST: u32 = VK_H;

    fn ev(vk: u32, is_up: bool, win: bool, ctrl: bool, alt: bool, shift: bool) -> RecordLaneEvent {
        RecordLaneEvent {
            vk,
            is_up,
            win,
            ctrl,
            alt,
            shift,
            classifier_consumed: true,
            generation: 1,
        }
    }

    #[test]
    fn fresh_down_relays_once_then_pair_rides_swallowed() {
        let mut lane = RecordLane::new();
        let down = ev(VK_A_TEST, false, true, false, false, false);
        assert_eq!(lane.decide(down, true, true), RecordLaneDecision::Relayed);
        assert!(lane.held_in_slot(VK_A_TEST));
        // Auto-repeat: swallowed, never relayed twice.
        assert_eq!(
            lane.decide(down, true, true),
            RecordLaneDecision::SwallowedPair
        );
        let up = ev(VK_A_TEST, true, true, false, false, false);
        assert_eq!(
            lane.decide(up, true, true),
            RecordLaneDecision::SwallowedPair
        );
        assert!(!lane.is_held(VK_A_TEST));
        // A fresh down after the pair relays again (new recording).
        assert_eq!(lane.decide(down, true, true), RecordLaneDecision::Relayed);
    }

    #[test]
    fn unconsumed_chords_never_relay_and_never_hold() {
        // Interim D4.1: unbound (classifier pass-through) chords stay
        // native even while armed in the verified foreground, and
        // their pair follows with classifier verdicts untouched.
        let mut lane = RecordLane::new();
        let mut down = ev(VK_A_TEST, false, true, false, false, false);
        down.classifier_consumed = false;
        assert_eq!(lane.decide(down, true, true), RecordLaneDecision::Pass);
        assert!(!lane.is_held(VK_A_TEST));
        let mut up = ev(VK_A_TEST, true, true, false, false, false);
        up.classifier_consumed = false;
        assert_eq!(lane.decide(up, true, true), RecordLaneDecision::Pass);
    }

    #[test]
    fn no_lease_or_wrong_foreground_passes_and_never_holds() {
        let mut lane = RecordLane::new();
        let down = ev(VK_A_TEST, false, true, false, false, false);
        assert_eq!(lane.decide(down, false, true), RecordLaneDecision::Pass);
        assert_eq!(lane.decide(down, true, false), RecordLaneDecision::Pass);
        assert!(!lane.is_held(VK_A_TEST));
    }

    #[test]
    fn lease_loss_mid_hold_pair_stays_swallowed_until_up() {
        // Paired suppression follows the actual (consumed) down
        // verdict: lease expiry between down and repeat still
        // swallows the pair — it must never dispatch as tiling later.
        let mut lane = RecordLane::new();
        let down = ev(VK_A_TEST, false, true, false, false, false);
        assert_eq!(lane.decide(down, true, true), RecordLaneDecision::Relayed);
        assert_eq!(
            lane.decide(down, false, true),
            RecordLaneDecision::SwallowedPair
        );
        assert!(lane.is_held(VK_A_TEST));
        let mut up = ev(VK_A_TEST, true, true, false, false, false);
        up.generation = 2;
        assert_eq!(
            lane.decide(up, false, true),
            RecordLaneDecision::SwallowedPair
        );
        assert!(!lane.is_held(VK_A_TEST));
    }

    #[test]
    fn foreground_loss_mid_hold_pair_stays_swallowed_until_up() {
        let mut lane = RecordLane::new();
        let down = ev(VK_A_TEST, false, true, false, false, false);
        assert_eq!(lane.decide(down, true, true), RecordLaneDecision::Relayed);
        // Focus switched mid-hold: the repeat still rides swallowed
        // (no tiling dispatch from the consumed hold), clearing only
        // at the paired up.
        assert_eq!(
            lane.decide(down, true, false),
            RecordLaneDecision::SwallowedPair
        );
        assert!(lane.is_held(VK_A_TEST));
    }

    #[test]
    fn old_generation_hold_never_re_relays_under_the_new_lease() {
        let mut lane = RecordLane::new();
        let mut down = ev(VK_A_TEST, false, true, false, false, false);
        down.generation = 1;
        assert_eq!(lane.decide(down, true, true), RecordLaneDecision::Relayed);
        // Release/re-arm bumps the generation mid-hold: repeats ride
        // the old verdict (never a fresh relay under generation 2),
        // and only the paired up closes the hold; the next fresh
        // down records under the new generation.
        down.generation = 2;
        assert_eq!(
            lane.decide(down, true, true),
            RecordLaneDecision::SwallowedPair
        );
        let mut up = ev(VK_A_TEST, true, true, false, false, false);
        up.generation = 2;
        assert_eq!(
            lane.decide(up, true, true),
            RecordLaneDecision::SwallowedPair
        );
        assert_eq!(lane.decide(down, true, true), RecordLaneDecision::Relayed);
    }

    #[test]
    fn suppressed_occupied_hold_rides_without_the_slot_flag() {
        let mut lane = RecordLane::new();
        let down = ev(VK_A_TEST, false, true, false, false, false);
        assert_eq!(lane.decide(down, true, true), RecordLaneDecision::Relayed);
        lane.mark_held_not_in_slot(VK_A_TEST);
        assert!(lane.is_held(VK_A_TEST));
        assert!(!lane.held_in_slot(VK_A_TEST));
        assert_eq!(
            lane.decide(down, true, true),
            RecordLaneDecision::SwallowedPair
        );
        let up = ev(VK_A_TEST, true, true, false, false, false);
        assert_eq!(
            lane.decide(up, true, true),
            RecordLaneDecision::SwallowedPair
        );
        assert!(!lane.is_held(VK_A_TEST));
    }

    #[test]
    fn modifiers_and_win_keys_never_relay() {
        let mut lane = RecordLane::new();
        for vk in [VK_LWIN, VK_CONTROL, 0xA0, 0xA2] {
            let down = ev(vk, false, true, false, false, false);
            assert_eq!(lane.decide(down, true, true), RecordLaneDecision::Pass);
            assert!(!lane.is_held(vk));
        }
    }

    #[test]
    fn secure_gate_and_lock_chord_fail_open() {
        let mut lane = RecordLane::new();
        let secure = ev(VK_A_TEST, false, true, true, true, false);
        assert_eq!(
            lane.decide(secure, true, true),
            RecordLaneDecision::SecureGate
        );
        assert!(!lane.is_held(VK_A_TEST));
        let lock = ev(VK_L, false, true, false, false, false);
        assert_eq!(lane.decide(lock, true, true), RecordLaneDecision::LockChord);
        assert!(!lane.is_held(VK_L));
        // Shifted Win+Shift+L is the approved move chord, not the lock
        // chord: it captures like any other fresh down.
        let shifted = ev(VK_L, false, true, false, false, true);
        assert_eq!(
            lane.decide(shifted, true, true),
            RecordLaneDecision::Relayed
        );
        // Ctrl instead of Shift also leaves the lock family.
        lane.clear();
        let ctrled = ev(VK_L, false, true, true, false, false);
        assert_eq!(lane.decide(ctrled, true, true), RecordLaneDecision::Relayed);
    }

    #[test]
    fn refusal_pattern_matches_the_secure_and_lock_families() {
        let secure = ev(VK_A_TEST, false, true, true, true, false);
        assert_eq!(
            RecordLane::refusal_pattern(&secure),
            Some(RecordLaneDecision::SecureGate)
        );
        let lock = ev(VK_L, false, true, false, false, false);
        assert_eq!(
            RecordLane::refusal_pattern(&lock),
            Some(RecordLaneDecision::LockChord)
        );
        let plain = ev(VK_A_TEST, false, true, false, false, false);
        assert_eq!(RecordLane::refusal_pattern(&plain), None);
    }

    #[test]
    fn unpaired_up_passes() {
        let mut lane = RecordLane::new();
        let up = ev(VK_A_TEST, true, true, false, false, false);
        assert_eq!(lane.decide(up, true, true), RecordLaneDecision::Pass);
        assert!(!lane.is_held(VK_A_TEST));
    }

    #[test]
    fn clear_drops_every_hold() {
        let mut lane = RecordLane::new();
        let down = ev(VK_A_TEST, false, true, false, false, false);
        assert_eq!(lane.decide(down, true, true), RecordLaneDecision::Relayed);
        lane.clear();
        assert!(!lane.is_held(VK_A_TEST));
        let up = ev(VK_A_TEST, true, true, false, false, false);
        assert_eq!(lane.decide(up, true, true), RecordLaneDecision::Pass);
    }
}
