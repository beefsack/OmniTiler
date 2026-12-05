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
    // reuses it (no per-hit tuning work).
    let table = chord_table(modifier, bindings);
    // Orientation/maximize toggle hold: one toggle per discrete press (Windows
    // R-LAY-01 parity — held auto-repeat downs consume without dispatch,
    // release/repress toggles again). The same rule covers the neutral
    // current-workspace tiling toggle (a held Y must never flip the mode
    // repeatedly). Each hold tracks its physical key code:
    // any key-up on that code releases it, so a chord broken by an early
    // modifier release can never wedge the next press. Focus, move, float,
    // and resize chords repeat while held (existing behavior; resize advances
    // its press-index schedule per down). Product tile arms tap/off sources,
    // which deliver both edges; a downs-only source would hold after the
    // first orientation, maximize, or tiling toggle press (documented, never
    // a product path — the tile offers tap/off only).
    let mut orientation_held = false;
    let mut maximize_held = false;
    let mut workspace_tiling_held = false;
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
        // Key-ups never forward.
        if event.kind != TapKeyKind::KeyDown {
            if event.key_code == crate::input_policy::KEY_O {
                orientation_held = false;
            }
            if event.key_code == crate::input_policy::KEY_M {
                maximize_held = false;
            }
            if event.key_code == crate::input_policy::KEY_Y {
                workspace_tiling_held = false;
            }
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
        let edge_held = match action {
            InputSemanticAction::ToggleOrientation => Some(&mut orientation_held),
            InputSemanticAction::ToggleMaximize => Some(&mut maximize_held),
            InputSemanticAction::ToggleWorkspaceTiling => Some(&mut workspace_tiling_held),
            _ => None,
        };
        if let Some(held) = edge_held {
            if *held {
                {
                    let mut guard = lock_shared(&shared);
                    guard.diagnostics.input_ignored += 1;
                    guard.notify_test_waiters();
                }
                continue;
            }
            *held = true;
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
