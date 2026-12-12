#![forbid(unsafe_code)]

//! Phase 1 dedicated input owner (implementation).
//!
//! Split from [`crate::runtime_thread`] to keep owners small: exact-chord
//! matching over the input source, forwarded as semantic actions. This
//! thread never touches the core.

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
    mpsc,
};

use crate::input::cg_flag_bits;
use crate::input_match::{TapKeyKind, TapTuning, decide_tap_event};
use crate::runtime::{Shared, emit, lock_shared};
use crate::runtime_backend::InputSourceFactory;
use crate::runtime_lifecycle::InputExit;
use crate::runtime_thread::{EngineJob, Inbox};
use crate::runtime_types::{InputSemanticAction, TileBinding};

/// Exact-match tuning for one catalogue chord: the Ctrl-role modifier bit
/// plus the Shift arm, the Alt (resize) arm, and the auxiliary workspace
/// arm when set, under the same mask (Caps/Fn bits stay outside the mask,
/// so they neither match nor break a chord — the existing matcher
/// contract).
fn tuning_for_binding(modifier: crate::config::ProbeModifier, binding: &TileBinding) -> TapTuning {
    let (mut want_flags, flags_mask) = cg_flag_bits(modifier);
    if binding.shift {
        want_flags |= 0x0002_0000; // Shift bit in `CGEventFlags` space.
    }
    if binding.alt {
        want_flags |= 0x0008_0000; // Alternate bit in `CGEventFlags` space.
    }
    if binding.aux {
        want_flags |= crate::input_policy::aux_flag_for(modifier);
    }
    TapTuning {
        want_flags,
        flags_mask,
        want_code: i64::from(binding.key_code),
    }
}

/// Production chord table, built once at input-owner startup: each exact
/// tunable chord with a borrowed semantic action (no per-hit tuning work,
/// no action clone until a hit matches).
#[must_use]
pub(crate) fn chord_table(
    modifier: crate::config::ProbeModifier,
    bindings: &[TileBinding],
) -> Vec<(TapTuning, &InputSemanticAction)> {
    bindings
        .iter()
        .map(|binding| (tuning_for_binding(modifier, binding), &binding.action))
        .collect()
}

/// Toggle-hold state for the input owner: one toggle per discrete press
/// (held auto-repeat downs consume without dispatch). Each hold records
/// the canonical catalogue code of the actual matched down that set
/// it — the stable identity every tap-sourced edge carries under any
/// keyboard layout — so a remapped key-up releases exactly the hold
/// its down set. A layout swap that strands a release (the old
/// physical code no longer forwards as that toggle) reports the moved
/// canonical codes through [`ToggleHolds::invalidate_moved`], resetting
/// only the holds those codes set, without replaying any action and
/// without a fabricated key-up; unmoved holds keep their real release.
#[derive(Debug, Default)]
pub(crate) struct ToggleHolds {
    orientation: Option<u32>,
    maximize: Option<u32>,
    workspace_tiling: Option<u32>,
}

impl ToggleHolds {
    /// Fresh state: no toggle held.
    #[must_use]
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Consume one matched KeyDown carrying canonical `key_code`:
    /// `true` when it should dispatch. A toggle records the code and
    /// repeats while held return `false`; every other action always
    /// dispatches.
    pub(crate) fn consume_down(&mut self, action: &InputSemanticAction, key_code: u32) -> bool {
        let held = match action {
            InputSemanticAction::ToggleOrientation => &mut self.orientation,
            InputSemanticAction::ToggleMaximize => &mut self.maximize,
            InputSemanticAction::ToggleWorkspaceTiling => &mut self.workspace_tiling,
            _ => return true,
        };
        if held.is_some() {
            return false;
        }
        *held = Some(key_code);
        true
    }

    /// Release the hold whose recorded canonical code a forwarded key-up
    /// carries. Unknown codes release nothing.
    pub(crate) fn release_key_up(&mut self, key_code: u32) {
        for held in [
            &mut self.orientation,
            &mut self.maximize,
            &mut self.workspace_tiling,
        ] {
            if *held == Some(key_code) {
                *held = None;
            }
        }
    }

    /// Reset only the holds whose recorded canonical code moved in a
    /// layout swap (`moved` bit per code, from the source). Holds on
    /// unmoved codes are preserved with their real release still owed.
    pub(crate) fn invalidate_moved(&mut self, moved: u128) {
        for held in [
            &mut self.orientation,
            &mut self.maximize,
            &mut self.workspace_tiling,
        ] {
            if let Some(code) = *held
                && code < 128
                && moved & (1u128 << code) != 0
            {
                *held = None;
            }
        }
    }

    /// Current hold for one toggle action (tests; non-toggle actions
    /// never hold).
    #[cfg(test)]
    #[must_use]
    pub(crate) fn is_held(&self, action: &InputSemanticAction) -> bool {
        match action {
            InputSemanticAction::ToggleOrientation => self.orientation.is_some(),
            InputSemanticAction::ToggleMaximize => self.maximize.is_some(),
            InputSemanticAction::ToggleWorkspaceTiling => self.workspace_tiling.is_some(),
            _ => false,
        }
    }
}

/// Pure production chord mapping for one KeyDown over the precomputed table:
/// the first exact match wins (the config validator forbids duplicate
/// chords); inexact modifiers (including extras) and unrelated keys return
/// `None`. Test seams drive this to prove the tap-drain result reaches the
/// same action the live source would enqueue. No core, no OS.
#[must_use]
pub(crate) fn action_for_key_down(
    table: &[(TapTuning, &InputSemanticAction)],
    flags: u64,
    key_code: u32,
) -> Option<InputSemanticAction> {
    table.iter().find_map(|(tuning, action)| {
        let mut pending = false;
        decide_tap_event(
            TapKeyKind::KeyDown,
            flags,
            i64::from(key_code),
            *tuning,
            false,
            &mut pending,
        )
        .matched
        .then(|| (*action).clone())
    })
}

/// Catalogue input owner: creates, drives, and destroys its input source
/// inside this thread. Exact chord matches on key down only are forwarded
/// as semantic actions; this thread never touches the core. An unexpected
/// source EOS (`None` without stop) is counted, logged, and exits — never
/// spun on. First exact match wins; key-up, inexact modifiers (including
/// extras), and unrelated keys are ignored.
pub(crate) fn input_main_bound(
    shared: Arc<Mutex<Shared>>,
    inbox: Arc<Inbox>,
    stop: Arc<AtomicBool>,
    factory: Arc<dyn InputSourceFactory>,
    modifier: crate::config::ProbeModifier,
    bindings: &[TileBinding],
    ready_tx: mpsc::Sender<Result<(), String>>,
) -> InputExit {
    let mut source = match factory.create() {
        Ok(source) => {
            // Register the owner BEFORE readiness so a stop/shutdown that
            // races startup can wake it (the sticky flag alone would leave
            // a native runloop park asleep). The signal is an extra wake;
            // the stop flag remains the truth.
            lock_shared(&shared).input_thread = Some(crate::runtime_shared::InputOwner {
                thread: std::thread::current(),
                stop_wake: source.stop_wake(),
            });
            let _ = ready_tx.send(Ok(()));
            source
        }
        Err(reason) => {
            let _ = ready_tx.send(Err(reason));
            return InputExit::Done;
        }
    };
    // Exact chord table built once for this input-owner thread; each hit
    // reuses it (no per-hit tuning work). Its match codes are the stable
    // catalogue identities the tap forwards, so semantic matching never
    // reinterprets an edge through the active keyboard layout.
    let table = chord_table(modifier, bindings);
    // Orientation/maximize/workspace-tiling toggle holds: one toggle per
    // discrete press (Windows R-LAY-01 parity — held auto-repeat downs
    // consume without dispatch, release/repress toggles again). Focus,
    // move, float, and resize chords repeat while held (existing
    // behavior; resize advances its press-index schedule per down).
    // Product tile arms tap/off sources, which deliver both edges; a
    // downs-only source would hold after the first toggle press
    // (documented, never a product path — the tile offers tap/off only).
    let mut holds = ToggleHolds::new();
    let mut dispatched = 0;
    let mut dispatch_closed = 0;
    // The source is destroyed here on thread exit.
    loop {
        if stop.load(Ordering::SeqCst) {
            break;
        }
        let Some(event) = source.next(&stop) else {
            if stop.load(Ordering::SeqCst) {
                break;
            }
            // Unexpected EOS (disconnect/exhaustion): counted, logged, and
            // folded into the shutdown outcome (unclean, never clean) —
            // never spun on.
            lock_shared(&shared).diagnostics.unexpected_eos += 1;
            emit(&shared, 0, 0, 0, "input", "eos-unexpected", 0);
            break;
        };
        // Layout invalidation first: a swap inside this `next` strands
        // releases on moved physical codes; reset only those holds
        // before the returned edge is interpreted.
        holds.invalidate_moved(source.take_toggle_hold_invalidation());
        // Key-ups never forward (they only release toggle holds, keyed
        // on the canonical catalogue code the edge carries).
        if event.kind != TapKeyKind::KeyDown {
            holds.release_key_up(event.key_code);
            {
                let mut guard = lock_shared(&shared);
                guard.diagnostics.input_ignored += 1;
                guard.notify_test_waiters();
            }
            continue;
        }
        // Receipt stamp rides the event itself: the tap callback stamped it
        // at delivery (`TapHit.tap_us`), before channel, pump, and chord
        // mapping. Non-tap sources carry 0 (untraced) and fall back to a
        // post-`next` stamp below. Disabled costs one flag load, no clock.
        let received_us = if event.tap_us != 0 {
            event.tap_us
        } else {
            crate::stage_timing::intake_stamp()
        };
        // Forward semantic actions only on key down with an exact chord
        // match. Key-up, inexact modifiers (including extras), and unrelated
        // keys are ignored; the core is never consulted here.
        // First exact match wins (the config validator forbids duplicate
        // chords, so at most one arm matches).
        let Some(action) = action_for_key_down(&table, event.flags, event.key_code) else {
            {
                let mut guard = lock_shared(&shared);
                guard.diagnostics.input_ignored += 1;
                guard.notify_test_waiters();
            }
            continue;
        };
        if !holds.consume_down(&action, event.key_code) {
            {
                let mut guard = lock_shared(&shared);
                guard.diagnostics.input_ignored += 1;
                guard.notify_test_waiters();
            }
            continue;
        }
        // Bump before enqueue (see `invalidate_clock` in runtime): the
        // engine may dequeue the instant the job lands. User intent rides
        // the control lane (never dropped to data-lane saturation); a
        // closed inbox only happens at teardown and is counted as a closed
        // edge below, never silently ignored.
        // The span carries the receipt stamp above (never the mapping
        // time): INTAKE names arrival, INPUT_MAP names the chord decision.
        crate::runtime::invalidate_clock(&shared);
        let trace = crate::stage_timing::mint_at(&action, received_us);
        let (trace_id, intake_us, enqueue_us) = trace
            .map(|span| {
                crate::stage_timing::record(
                    &shared,
                    span.id,
                    crate::stage_timing::stage::INTAKE,
                    span.action,
                    0,
                );
                crate::stage_timing::record(
                    &shared,
                    span.id,
                    crate::stage_timing::stage::INPUT_MAP,
                    span.action,
                    crate::stage_timing::now_us().saturating_sub(span.t0_us),
                );
                // Enqueue stamp is separate from the callback receipt above
                // so the engine QUEUE record is pure inbox wait.
                let enqueue_us = crate::stage_timing::enqueue_stamp();
                (span.id, span.t0_us, enqueue_us)
            })
            .unwrap_or((0, 0, 0));
        let sent = inbox.send_control(EngineJob::InputAction {
            action,
            trace_id,
            intake_us,
            enqueue_us,
        });
        if sent {
            dispatched += 1;
        } else {
            dispatch_closed += 1;
        }
    }
    // Only the stop summary reads these owner-local counters. Publish once
    // on exit rather than taking the runtime lock for every accepted chord.
    {
        let mut guard = lock_shared(&shared);
        guard.diagnostics.input_dispatched += dispatched;
        guard.diagnostics.input_dispatch_closed += dispatch_closed;
    }
    InputExit::Done
}
