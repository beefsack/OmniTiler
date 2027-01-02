#![cfg(test)]
//! Mechanical split of `native_input.rs` cfg tests (no behavior change).
use std::sync::Arc;

use crate::config::ProbeModifier;
use crate::dev_selection::TileScope;
use crate::input::cg_flag_bits;
use crate::input_match::{TapKeyKind, TapTuning, decide_tap_event};
use crate::input_policy::{DisableAction, unnotified_disable_action};
use crate::native_input::*;
use crate::runtime::{InputDirection, InputSemanticAction};
#[cfg(not(target_os = "macos"))]
use crate::runtime_backend::InputSourceFactory;

fn tuning_for(modifier: ProbeModifier, key_code: u32, shift: bool, alt: bool) -> TapTuning {
    let (mut want, mask) = cg_flag_bits(modifier);
    if shift {
        want |= CG_SHIFT_BIT;
    }
    if alt {
        want |= CG_ALT_BIT;
    }
    TapTuning {
        want_flags: want,
        flags_mask: mask,
        want_code: i64::from(key_code),
    }
}

#[test]
fn catalogue_is_exactly_focus_move_resize_float_orientation_maximize_and_workspace_toggle() {
    let catalogue = tile_catalogue();
    assert_eq!(catalogue.len(), 36);
    let focus: Vec<_> = catalogue
        .iter()
        .filter(|b| matches!(b.action, InputSemanticAction::FocusStep { .. }))
        .collect();
    let moves: Vec<_> = catalogue
        .iter()
        .filter(|b| matches!(b.action, InputSemanticAction::MoveStep { .. }))
        .collect();
    let grows: Vec<_> = catalogue
        .iter()
        .filter(|b| {
            matches!(
                b.action,
                InputSemanticAction::ResizeStep { mode, .. }
                    if mode == tiler_core::contract::ResizeMode::Outwards
            )
        })
        .collect();
    let shrinks: Vec<_> = catalogue
        .iter()
        .filter(|b| {
            matches!(
                b.action,
                InputSemanticAction::ResizeStep { mode, .. }
                    if mode == tiler_core::contract::ResizeMode::Inwards
            )
        })
        .collect();
    let floats: Vec<_> = catalogue
        .iter()
        .filter(|b| matches!(b.action, InputSemanticAction::ToggleFloat))
        .collect();
    let orientations: Vec<_> = catalogue
        .iter()
        .filter(|b| matches!(b.action, InputSemanticAction::ToggleOrientation))
        .collect();
    let maximizes: Vec<_> = catalogue
        .iter()
        .filter(|b| matches!(b.action, InputSemanticAction::ToggleMaximize))
        .collect();
    let workspace_toggles: Vec<_> = catalogue
        .iter()
        .filter(|b| matches!(b.action, InputSemanticAction::ToggleWorkspaceTiling))
        .collect();
    assert_eq!(focus.len(), 8);
    assert_eq!(moves.len(), 8);
    assert_eq!(grows.len(), 8);
    assert_eq!(shrinks.len(), 8);
    assert_eq!(floats.len(), 1);
    assert_eq!(orientations.len(), 1);
    assert_eq!(maximizes.len(), 1);
    assert_eq!(workspace_toggles.len(), 1);
    // Focus chords carry neither arm; move carries Shift; grow carries Alt;
    // shrink carries both; float, orientation, maximize, and the workspace
    // toggle are bare.
    assert!(focus.iter().all(|b| !b.shift && !b.alt));
    assert!(moves.iter().all(|b| b.shift && !b.alt));
    assert!(grows.iter().all(|b| !b.shift && b.alt));
    assert!(shrinks.iter().all(|b| b.shift && b.alt));
    assert_eq!(floats[0].key_code, KEY_G);
    assert!(!floats[0].shift && !floats[0].alt);
    assert_eq!(orientations[0].key_code, KEY_O);
    assert!(!orientations[0].shift && !orientations[0].alt);
    assert_eq!(maximizes[0].key_code, KEY_M);
    assert!(!maximizes[0].shift && !maximizes[0].alt);
    assert_eq!(workspace_toggles[0].key_code, KEY_Y);
    assert!(!workspace_toggles[0].shift);
    assert!(!workspace_toggles[0].alt);
    assert!(!workspace_toggles[0].aux);
    // Exact chord set: HJKL plus four arrows on all four arms, plus G/O/M/Y.
    let mut keys: Vec<(u32, bool, bool)> = catalogue
        .iter()
        .map(|b| (b.key_code, b.shift, b.alt))
        .collect();
    keys.sort_unstable();
    keys.dedup();
    assert_eq!(keys.len(), 36, "catalogue chords must be unique");
    for key in [
        KEY_H, KEY_J, KEY_K, KEY_L, KEY_LEFT, KEY_DOWN, KEY_UP, KEY_RIGHT,
    ] {
        assert!(
            catalogue
                .iter()
                .any(|b| b.key_code == key && !b.shift && !b.alt)
        );
        assert!(
            catalogue
                .iter()
                .any(|b| b.key_code == key && b.shift && !b.alt)
        );
        assert!(
            catalogue
                .iter()
                .any(|b| b.key_code == key && !b.shift && b.alt)
        );
        assert!(
            catalogue
                .iter()
                .any(|b| b.key_code == key && b.shift && b.alt)
        );
    }
    // Directions: H/Left, J/Down, K/Up, L/Right on all four arms.
    let dir_of = |key: u32, shift: bool, alt: bool| {
        catalogue
            .iter()
            .find(|b| b.key_code == key && b.shift == shift && b.alt == alt)
            .map(|b| match b.action.clone() {
                InputSemanticAction::FocusStep { direction }
                | InputSemanticAction::MoveStep { direction }
                | InputSemanticAction::ResizeStep { direction, .. } => direction,
                InputSemanticAction::ToggleFloat
                | InputSemanticAction::ToggleOrientation
                | InputSemanticAction::ToggleMaximize
                | InputSemanticAction::ToggleWorkspaceTiling
                | InputSemanticAction::IndicatorToggleWorkspaceTiling => InputDirection::Left,
                // The basic catalogue holds no workspace or drag actions.
                InputSemanticAction::WorkspaceSelect { .. }
                | InputSemanticAction::IndicatorSelectWorkspace { .. }
                | InputSemanticAction::IndicatorSelectFullscreenSlot { .. }
                | InputSemanticAction::WorkspaceSend { .. }
                | InputSemanticAction::WorkspaceRelative { .. }
                | InputSemanticAction::WorkspaceSendRelative { .. }
                | InputSemanticAction::WorkspacePrevious
                | InputSemanticAction::WorkspaceOutput { .. } => InputDirection::Left,
            })
    };
    assert_eq!(dir_of(KEY_H, false, false), Some(InputDirection::Left));
    assert_eq!(dir_of(KEY_J, false, false), Some(InputDirection::Down));
    assert_eq!(dir_of(KEY_K, false, false), Some(InputDirection::Up));
    assert_eq!(dir_of(KEY_L, false, false), Some(InputDirection::Right));
    assert_eq!(dir_of(KEY_LEFT, true, false), Some(InputDirection::Left));
    assert_eq!(dir_of(KEY_DOWN, true, false), Some(InputDirection::Down));
    assert_eq!(dir_of(KEY_UP, true, false), Some(InputDirection::Up));
    assert_eq!(dir_of(KEY_RIGHT, true, false), Some(InputDirection::Right));
    assert_eq!(dir_of(KEY_H, false, true), Some(InputDirection::Left));
    assert_eq!(dir_of(KEY_L, true, true), Some(InputDirection::Right));
    assert_eq!(dir_of(KEY_UP, false, true), Some(InputDirection::Up));
}

#[test]
fn exact_match_rejects_extras_but_ignores_caps_fn() {
    // Meta+H focus chord: exact bits match; any extra *masked* modifier
    // (Shift/Ctrl/Alt) fails; Caps/Fn sit outside the mask per the
    // existing matcher contract and neither match nor break.
    let tuning = tuning_for(ProbeModifier::Meta, KEY_H, false, false);
    let exact = |flags: u64| {
        let mut pending = false;
        decide_tap_event(
            TapKeyKind::KeyDown,
            flags,
            i64::from(KEY_H),
            tuning,
            true,
            &mut pending,
        )
        .matched
    };
    const META: u64 = 0x0010_0000;
    const SHIFT: u64 = 0x0002_0000;
    const CTRL: u64 = 0x0004_0000;
    const ALT: u64 = 0x0008_0000;
    const CAPS: u64 = 0x0001_0000;
    const FN: u64 = 0x0080_0000;
    assert!(exact(META));
    assert!(!exact(META | SHIFT), "extra Shift must fail a focus chord");
    assert!(!exact(META | CTRL));
    assert!(!exact(META | ALT), "Alt selects the grow arm, never focus");
    assert!(!exact(0), "bare key must fail");
    assert!(exact(META | CAPS), "Caps sits outside the mask");
    assert!(exact(META | FN), "Fn sits outside the mask");
    // Move arm needs exactly Mod+Shift.
    let move_tuning = tuning_for(ProbeModifier::Meta, KEY_H, true, false);
    let moved = |flags: u64| {
        let mut pending = false;
        decide_tap_event(
            TapKeyKind::KeyDown,
            flags,
            i64::from(KEY_H),
            move_tuning,
            true,
            &mut pending,
        )
        .matched
    };
    assert!(moved(META | SHIFT));
    assert!(!moved(META), "move needs its Shift arm");
    assert!(!moved(META | SHIFT | CTRL), "extra Ctrl must fail");
    assert!(!moved(META | SHIFT | ALT), "Alt selects shrink, never move");
    // Grow arm needs exactly Mod+Alt; shrink needs Mod+Alt+Shift.
    let grow_tuning = tuning_for(ProbeModifier::Meta, KEY_H, false, true);
    let grown = |flags: u64| {
        let mut pending = false;
        decide_tap_event(
            TapKeyKind::KeyDown,
            flags,
            i64::from(KEY_H),
            grow_tuning,
            true,
            &mut pending,
        )
        .matched
    };
    assert!(grown(META | ALT));
    assert!(!grown(META), "grow needs its Alt arm");
    assert!(
        !grown(META | ALT | SHIFT),
        "Shift selects shrink, never grow"
    );
    assert!(!grown(META | SHIFT), "Shift alone never grows");
    let shrink_tuning = tuning_for(ProbeModifier::Meta, KEY_H, true, true);
    let shrunk = |flags: u64| {
        let mut pending = false;
        decide_tap_event(
            TapKeyKind::KeyDown,
            flags,
            i64::from(KEY_H),
            shrink_tuning,
            true,
            &mut pending,
        )
        .matched
    };
    assert!(shrunk(META | ALT | SHIFT));
    assert!(!shrunk(META | ALT), "shrink needs Shift too");
    assert!(!shrunk(META | SHIFT), "shrink needs Alt too");
}

#[test]
fn paired_suppression_repeats_and_release() {
    // Armed tap over one spec: exact down suppresses and pends, a
    // repeat down still forwards (matched), the paired up suppresses, a
    // lone up never suppresses, and a modifier release clears pending.
    let tuning = tuning_for(ProbeModifier::Meta, KEY_H, false, false);
    const META: u64 = 0x0010_0000;
    let mut pending = false;
    let down = decide_tap_event(
        TapKeyKind::KeyDown,
        META,
        i64::from(KEY_H),
        tuning,
        true,
        &mut pending,
    );
    assert!(down.matched && down.suppress && pending);
    // Repeat while held: still an exact match (forwards).
    let repeat = decide_tap_event(
        TapKeyKind::KeyDown,
        META,
        i64::from(KEY_H),
        tuning,
        true,
        &mut pending,
    );
    assert!(repeat.matched);
    // Paired up suppresses and clears.
    let up = decide_tap_event(
        TapKeyKind::KeyUp,
        META,
        i64::from(KEY_H),
        tuning,
        true,
        &mut pending,
    );
    assert!(up.matched && up.suppress && !pending);
    // Lone up (no prior down): observed but kept.
    let mut lone = false;
    let up = decide_tap_event(
        TapKeyKind::KeyUp,
        META,
        i64::from(KEY_H),
        tuning,
        true,
        &mut lone,
    );
    assert!(up.matched && !up.suppress);
    // Modifier released first: pending clears, the later exact up is
    // observed but kept.
    let mut held = false;
    let _ = decide_tap_event(
        TapKeyKind::KeyDown,
        META,
        i64::from(KEY_H),
        tuning,
        true,
        &mut held,
    );
    assert!(held);
    let broken = decide_tap_event(
        TapKeyKind::KeyUp,
        0,
        i64::from(KEY_H),
        tuning,
        true,
        &mut held,
    );
    assert!(!broken.matched && !broken.suppress && !held);
}

#[test]
fn gate_matrix() {
    use crate::ffi::SessionLock;
    let unlocked = |secure: Option<bool>, frontmost: Option<(i32, String)>| {
        interception_gate(secure, frontmost, SessionLock::Unlocked)
    };
    // Lock screen gates; unknown session gates; Secure Input gates;
    // the ordinary unlocked state proceeds (Unknown secure proceeds).
    assert_eq!(
        unlocked(Some(false), Some((42, "com.apple.TextEdit".to_owned()))),
        None
    );
    assert_eq!(
        unlocked(None, Some((42, "com.apple.TextEdit".to_owned()))),
        None,
        "unknown Secure Input proceeds"
    );
    assert_eq!(
        unlocked(Some(true), Some((42, "com.apple.TextEdit".to_owned()))),
        Some("secure-input-active")
    );
    assert_eq!(
        unlocked(Some(false), Some((7, "com.apple.loginwindow".to_owned()))),
        Some("lock-screen")
    );
    assert_eq!(unlocked(Some(false), None), Some("session-unknown"));
    assert_eq!(
        unlocked(Some(false), Some((0, String::new()))),
        Some("session-unknown")
    );
    // The actual session lock verdict gates first: locked refuses even
    // with a healthy frontmost, and unknown refuses (never guessed
    // unlocked); the lock screen names its own token under an unlocked
    // verdict above.
    assert_eq!(
        interception_gate(
            Some(false),
            Some((42, "com.apple.TextEdit".to_owned())),
            SessionLock::Locked
        ),
        Some("session-locked")
    );
    assert_eq!(
        interception_gate(
            Some(false),
            Some((42, "com.apple.TextEdit".to_owned())),
            SessionLock::Unknown
        ),
        Some("session-unknown")
    );
    assert_eq!(
        interception_gate(None, None, SessionLock::Locked),
        Some("session-locked"),
        "lock verdict precedes the secure/frontmost legs"
    );
}

#[test]
fn stall_seam_is_probe_only_never_product() {
    // The deliberate callback-stall seam exists ONLY for the
    // `input-session --stall-once-ms` fault-injection leg. The exact
    // production tile construction (scope + facts store, no unrestricted
    // gate, no stall builder) always reads disarmed; only the explicit
    // probe builder arms it. Tile/dev code paths never call
    // `with_stall_once` (only `input_session` does).
    use crate::input_eligibility::TopologyContextStore;
    let production = TapTileFactory::new(ProbeModifier::Ctrl, tile_catalogue())
        .unwrap()
        .with_scope(TileScope::Scoped(crate::scope::AppScope {
            allowed: vec!["com.apple.TextEdit".to_owned()],
        }))
        .with_topology_store(Arc::new(TopologyContextStore::new()));
    assert!(!production.stall_armed());
    let probe = TapTileFactory::new(ProbeModifier::Ctrl, tile_catalogue())
        .unwrap()
        .with_stall_once(1200);
    assert!(probe.stall_armed());
    // A zero stall never arms either (default factory state).
    let plain = TapTileFactory::new(ProbeModifier::Ctrl, tile_catalogue()).unwrap();
    assert!(!plain.stall_armed());
}

#[test]
fn direct_hold_defaults_off_with_unknown_state() {
    // Fixture-only DIRECT control: production default is hold-off with
    // no state reading yet; set/clear round-trips on the flag while the
    // published state stays unknown until the owner thread reads the OS.
    // The EXPLICIT re-arm epoch starts at 0 (no fresh source yet).
    let factory = TapTileFactory::new(ProbeModifier::Ctrl, tile_catalogue()).unwrap();
    assert_eq!(factory.latest_direct_enabled(), None);
    assert_eq!(factory.rearm_epoch(), 0);
    factory.set_direct_hold(true);
    factory.set_direct_hold(false);
    assert_eq!(factory.latest_direct_enabled(), None);
    assert_eq!(factory.rearm_epoch(), 0);
}

#[test]
fn factories_reject_empty_tables() {
    assert!(TapTileFactory::new(ProbeModifier::Meta, vec![]).is_err());
    let catalogue = tile_catalogue();
    assert!(TapTileFactory::new(ProbeModifier::Meta, catalogue).is_ok());
    // Off-macOS creation fails closed (no live tap here); the
    // refusal shape — not silent success — is what this pins.
    #[cfg(not(target_os = "macos"))]
    {
        let factory = TapTileFactory::new(ProbeModifier::Meta, tile_catalogue()).unwrap();
        assert!(factory.create().is_err());
    }
}

#[test]
fn scoped_sources_start_ineligible_until_attested() {
    // Normal tile path: scoped by default, denied until fresh
    // session/foreground/scope/topology facts attest. The fixture uses an
    // explicit unrestricted test gate instead (known post targets with
    // strict per-edge oracle).
    use crate::input_eligibility::AdmissionRefusal;
    let catalogue = tile_catalogue();
    let tap = TapTileFactory::new(ProbeModifier::Ctrl, catalogue).unwrap();
    assert_eq!(
        tap.admission().verdict(),
        Err(AdmissionRefusal::NoAttestation)
    );
    let scoped = TapTileFactory::new(ProbeModifier::Ctrl, tile_catalogue())
        .unwrap()
        .with_scope(TileScope::Scoped(crate::scope::AppScope {
            allowed: vec!["com.apple.TextEdit".to_owned()],
        }));
    assert_eq!(
        scoped.admission().verdict(),
        Err(AdmissionRefusal::NoAttestation)
    );
    // Fixture unrestricted gate: starts eligible (per-edge oracle still
    // enforced for posts; suppression bypass is explicit).
    let gate = TapTileFactory::new(ProbeModifier::Ctrl, tile_catalogue())
        .unwrap()
        .with_unrestricted_test_gate();
    assert!(gate.admission().is_unrestricted());
    assert_eq!(gate.admission().verdict(), Ok(()));
}

#[test]
fn eligibility_cache_refuses_and_resumes_triage() {
    // Consume-first: an ineligible publish denies owner-side triage
    // (consumed hits refuse without effects — dropping them never restores
    // passthrough, which is exactly the point). A fresh eligible publish
    // resumes owner-side triage.
    use crate::input_eligibility::{AdmissionCache, AdmissionRefusal};
    let cache = AdmissionCache::new_unrestricted_test_gate();
    assert_eq!(cache.verdict(), Ok(()));
    cache.publish(Err(AdmissionRefusal::OutOfScope), 4242);
    assert_eq!(cache.verdict(), Err(AdmissionRefusal::OutOfScope));
    cache.publish(Ok(()), 4242);
    assert_eq!(cache.verdict(), Ok(()));
}

#[test]
fn held_turn_health_recovers_unnotified_disable_outside_the_fixture_hold() {
    // Simulates the owner's decision on a coalesced fallback turn that
    // reported Held (no OS notification): enabled reads healthy, a directly-disabled
    // read without the fixture hold recovers via same-tap re-enable (never
    // the timeout count), and the explicit fixture hold bypasses recovery
    // while its deliberate disabled observation or release transition runs.
    let decide = |direct_enabled: bool, direct_hold: bool, holding_direct: bool| {
        if fixture_hold_active(direct_hold, holding_direct) {
            return None;
        }
        unnotified_disable_action(direct_enabled, false)
    };
    assert_eq!(decide(true, false, false), None);
    assert_eq!(
        decide(false, false, false),
        Some(DisableAction::ReenableSameTap)
    );
    // Explicit direct-disable-hold observation: bypassed.
    assert_eq!(decide(false, true, false), None);
    // Hold-to-release transition (single fixture re-enable owns it):
    // bypassed even after the flag clears mid-turn.
    assert_eq!(decide(false, false, true), None);
    assert_eq!(decide(true, true, false), None);
}

#[test]
fn fixture_hold_bypass_is_structural_never_product() {
    // The bypass predicate is a pure OR over the two fixture flags, and the
    // production tile construction leaves both clear (the only setters are
    // the fixture-only `set_direct_hold` / re-arm legs, which production
    // never calls).
    assert!(fixture_hold_active(true, false));
    assert!(fixture_hold_active(false, true));
    assert!(fixture_hold_active(true, true));
    assert!(!fixture_hold_active(false, false));
    let production = TapTileFactory::new(ProbeModifier::Ctrl, tile_catalogue()).unwrap();
    assert_eq!(production.latest_direct_enabled(), None);
    assert_eq!(production.rearm_epoch(), 0);
}

#[test]
fn tap_reports_accumulate_across_fresh_guard_recreations() {
    // Fresh guards restart their own counters at zero; the owner folds each
    // retired guard's snapshot into the cumulative total, so terminal
    // evidence survives recreations with the timeout / user-input /
    // readback-only kinds kept distinct (a readback-only recovery never
    // lands in the timeout count).
    use crate::ffi::TapSourceReport;
    let zero = TapSourceReport {
        matched: 0,
        suppressed: 0,
        deliveries: 0,
        dropped: 0,
        reenables_after_timeout: 0,
        user_disables: 0,
        unnotified_disables: 0,
    };
    let first = TapSourceReport {
        matched: 2,
        suppressed: 2,
        deliveries: 9,
        dropped: 1,
        reenables_after_timeout: 1,
        user_disables: 1,
        unnotified_disables: 0,
    };
    let total = accumulate_tap_report(zero, first);
    assert_eq!(total, first);
    let second = TapSourceReport {
        matched: 2,
        suppressed: 2,
        deliveries: 4,
        dropped: 2,
        reenables_after_timeout: 0,
        user_disables: 0,
        unnotified_disables: 1,
    };
    let total = accumulate_tap_report(total, second);
    assert_eq!(
        total,
        TapSourceReport {
            matched: 4,
            suppressed: 4,
            deliveries: 13,
            dropped: 3,
            reenables_after_timeout: 1,
            user_disables: 1,
            unnotified_disables: 1,
        }
    );
    // Saturation, never wrap: a hot guard cannot roll the terminal counts.
    let hot = TapSourceReport {
        matched: u32::MAX,
        suppressed: u32::MAX,
        deliveries: u32::MAX,
        dropped: u32::MAX,
        reenables_after_timeout: u32::MAX,
        user_disables: u32::MAX,
        unnotified_disables: u32::MAX,
    };
    let total = accumulate_tap_report(total, hot);
    assert_eq!(total, hot);
}

#[test]
fn matched_tap_edges_partition_exactly_across_terminal_buckets() {
    use crate::native_input::TapEdgeTally;
    // One possible partition of the recorded 196 matched edges. The old
    // trace did not have the counters to distinguish this from a partition
    // that included channel or retirement drops.
    let recorded = TapEdgeTally {
        matched: 196,
        dispatched: 81,
        ignored: 98,
        consumed_refused: 17,
        channel_dropped: 0,
        unhandled: 0,
        dispatch_closed: 0,
    };
    assert!(recorded.reconciled());
    assert_eq!(recorded.accounted(), recorded.matched);
    // Queue loss, retirement leftovers, and shutdown-closed enqueues keep
    // the same exact partition.
    let lossy = TapEdgeTally {
        matched: 41,
        dispatched: 9,
        ignored: 7,
        consumed_refused: 5,
        channel_dropped: 11,
        unhandled: 6,
        dispatch_closed: 3,
    };
    assert!(lossy.reconciled());
    // An edge in no bucket is visible, never rounded away.
    let missing = TapEdgeTally {
        matched: lossy.matched + 1,
        ..lossy
    };
    assert!(!missing.reconciled());
    assert_eq!(missing.accounted(), lossy.accounted());
}

#[test]
fn retired_tap_channel_drains_exact_queued_hits() {
    use crate::ffi::TapHit;
    let (tx, rx) = std::sync::mpsc::sync_channel::<TapHit>(4);
    let hit = TapHit {
        key_code: KEY_H,
        down: true,
        flags: 0,
        tap_us: 0,
    };
    for _ in 0..3 {
        tx.try_send(hit).expect("queue has capacity");
    }
    assert_eq!(drain_queued_hits(&rx), 3);
    assert_eq!(
        drain_queued_hits(&rx),
        0,
        "a drained hit is never recounted"
    );
    // Bounded queue loss: at capacity the callback's try_send fails (the
    // source reports that as `dropped`); every queued hit stays countable.
    for _ in 0..4 {
        tx.try_send(hit).expect("queue has capacity");
    }
    assert!(tx.try_send(hit).is_err(), "full queue refuses the send");
    assert_eq!(drain_queued_hits(&rx), 4);
}

#[test]
fn fresh_guard_reinstall_reuses_the_exact_same_chords() {
    // The owner recreates over the same chord specs it installed with
    // (same modifier, same bindings, same placement): the spec table is a
    // pure function of that pair, so a reinstall replays it exactly.
    let catalogue = tile_catalogue();
    let first = tap_specs_for(ProbeModifier::Ctrl, &catalogue);
    let replay = tap_specs_for(ProbeModifier::Ctrl, &catalogue);
    assert_eq!(first, replay);
    assert_eq!(first.len(), 36);
    // Compatible keeps the shifted move arrows armed (32 chords): a product
    // recreation under Compatible replays that same reduced set.
    use crate::input_policy::{InputPreset, effective_bindings};
    let compatible = effective_bindings(InputPreset::Compatible, ProbeModifier::Ctrl, &catalogue);
    assert_eq!(compatible.len(), 32);
    let replay = tap_specs_for(ProbeModifier::Ctrl, &compatible);
    assert_eq!(replay.len(), 32);
    assert_eq!(tap_specs_for(ProbeModifier::Ctrl, &compatible), replay);
}

#[test]
fn workspace_tiling_toggle_catalogue_is_one_bare_ctrl_role_y_chord() {
    // Exactly one toggle binding: bare Y under the configured Ctrl role,
    // no Shift/Alt/aux arms, and its admission is the one shared gate (no
    // category; every armed chord is gated identically).
    let catalogue = tile_catalogue();
    assert_eq!(catalogue.len(), 36);
    let rows: Vec<_> = catalogue.iter().filter(|b| b.key_code == KEY_Y).collect();
    assert_eq!(rows.len(), 1, "one Y chord");
    assert!(!rows[0].shift);
    assert!(!rows[0].alt);
    assert!(!rows[0].aux);
    assert_eq!(rows[0].action, InputSemanticAction::ToggleWorkspaceTiling);
    let specs = tap_specs_for(ProbeModifier::Ctrl, &catalogue);
    let (want, mask) = cg_flag_bits(ProbeModifier::Ctrl);
    let y_specs: Vec<_> = specs.iter().filter(|s| s.key_code == KEY_Y).collect();
    assert_eq!(y_specs.len(), 1, "one tap spec for Y");
    assert_eq!(y_specs[0].want_code, i64::from(KEY_Y));
    assert_eq!(y_specs[0].want_flags, want);
    assert_eq!(y_specs[0].flags_mask, mask);
}

#[test]
fn tap_specs_cover_every_armed_chord_through_one_gate() {
    // Wiring boundary: every catalogue binding gets exactly one exact-chord
    // spec; admission is a single owner-side bit, so no spec carries a
    // category flag. Select actions still dispatch downstream unchanged.
    let mut product = tile_catalogue();
    product.extend(crate::workspace_select::bindings());
    product.extend(crate::workspace_send::bindings());
    let specs = tap_specs_for(ProbeModifier::Ctrl, &product);
    assert_eq!(specs.len(), 65);
    for (spec, binding) in specs.iter().zip(product.iter()) {
        assert_eq!(spec.key_code, binding.key_code);
        assert_eq!(spec.want_code, i64::from(binding.key_code));
    }
    let specs = tap_specs_for(
        ProbeModifier::Ctrl,
        &crate::workspace_input::workspace_bindings(),
    );
    assert_eq!(specs.len(), 45);
}

#[test]
fn consume_first_drain_refuses_denied_hits_without_effects() {
    // Consume-first parity: owned chords always consume in the callback;
    // the owner drains each consumed hit here on the one admission cache.
    // Denied downs never become actions (basic, select, send, and relative
    // shapes alike); admitted downs dispatch unchanged; unowned events
    // forward (never swallowed here); ups always forward (hold release).
    // Lock / Secure Input release is unchanged (see `gate_matrix`); the
    // callback still suppresses exact pairs (see
    // `paired_suppression_repeats_and_release`).
    use crate::ffi::TapHit;
    use crate::input_eligibility::AdmissionRefusal;
    use crate::input_policy::aux_flag_for;
    use crate::runtime_backend::RawKeyEvent;
    let basic_specs = tap_specs_for(ProbeModifier::Ctrl, &tile_catalogue());
    let mut product = tile_catalogue();
    product.extend(crate::workspace_select::bindings());
    product.extend(crate::workspace_send::bindings());
    let product_specs = tap_specs_for(ProbeModifier::Ctrl, &product);
    let (ctrl_flags, _) = cg_flag_bits(ProbeModifier::Ctrl);
    let digit2 = crate::desktop_shortcuts::desktop_digit_keycode(2).unwrap();
    let aux = aux_flag_for(ProbeModifier::Ctrl);
    // A known empty Space has no focused window, so the old focused-window
    // gate denied this Ctrl+Y; the one gate admits it on live facts.
    for (specs, key, flags) in [
        (&basic_specs, KEY_Y, ctrl_flags),
        (&basic_specs, KEY_H, ctrl_flags),
        (&product_specs, digit2, ctrl_flags),
        (&product_specs, KEY_H, ctrl_flags | aux),
        (&product_specs, digit2, ctrl_flags | CG_SHIFT_BIT),
    ] {
        assert!(consumed_hit_owned(specs, key, flags));
        let down = TapHit {
            key_code: key,
            down: true,
            flags,
            tap_us: 0,
        };
        let up = TapHit {
            down: false,
            ..down
        };
        assert_eq!(
            drain_received_hit(specs, &down, || Err(AdmissionRefusal::OutOfScope)),
            Err(AdmissionRefusal::OutOfScope)
        );
        assert!(drain_received_hit(specs, &down, || Ok(())).is_ok());
        // Ups short circuit before any admission read.
        assert_eq!(
            drain_received_hit(specs, &up, || panic!("up cannot reach admission")),
            Ok(RawKeyEvent {
                kind: TapKeyKind::KeyUp,
                flags,
                key_code: key,
                tap_us: 0,
            })
        );
    }
    // Unowned key passes through (never swallowed here).
    let unowned = TapHit {
        key_code: 0x00,
        down: true,
        flags: ctrl_flags,
        tap_us: 0,
    };
    assert_eq!(
        drain_received_hit(&product_specs, &unowned, || {
            panic!("unowned input cannot reach admission")
        }),
        Ok(RawKeyEvent {
            kind: TapKeyKind::KeyDown,
            flags: ctrl_flags,
            key_code: 0x00,
            tap_us: 0,
        })
    );
}

#[test]
fn drain_wiring_never_escapes_refused_hits() {
    // Production drain/channel wiring: a received channel hit flows through
    // the real drain helper into the exact continue-vs-return
    // `TapTileSource::next` applies after the pump. A refusal propagates
    // (the caller counts and keeps pumping, so it can never escape as an
    // action); admitted downs and all ups map to the exact `RawKeyEvent`
    // the input owner re-matches downstream.
    use crate::ffi::TapHit;
    use crate::input_eligibility::AdmissionRefusal;
    use crate::runtime_backend::RawKeyEvent;
    let basic_specs = tap_specs_for(ProbeModifier::Ctrl, &tile_catalogue());
    let mut product = tile_catalogue();
    product.extend(crate::workspace_select::bindings());
    product.extend(crate::workspace_send::bindings());
    let product_specs = tap_specs_for(ProbeModifier::Ctrl, &product);
    let (ctrl_flags, _) = cg_flag_bits(ProbeModifier::Ctrl);
    let digit2 = crate::desktop_shortcuts::desktop_digit_keycode(2).unwrap();
    let drain = |specs: &[_], key_code: u32, flags: u64, down: bool, verdict| {
        let hit = TapHit {
            key_code,
            down,
            flags,
            tap_us: 0,
        };
        drain_received_hit(specs, &hit, || verdict)
    };
    // Denied downs: no escape (out-of-scope, Secure Input, unknown
    // topology, or foreground disagreement).
    for (specs, key) in [
        (&basic_specs, KEY_Y),
        (&basic_specs, KEY_H),
        (&product_specs, digit2),
    ] {
        assert_eq!(
            drain(
                specs,
                key,
                ctrl_flags,
                true,
                Err(AdmissionRefusal::OutOfScope)
            ),
            Err(AdmissionRefusal::OutOfScope)
        );
    }
    // Admitted downs escape with the exact edge/flags/code (basic, select).
    for (specs, key) in [(&basic_specs, KEY_H), (&product_specs, digit2)] {
        assert_eq!(
            drain(specs, key, ctrl_flags, true, Ok(())),
            Ok(RawKeyEvent {
                kind: TapKeyKind::KeyDown,
                flags: ctrl_flags,
                key_code: key,
                tap_us: 0,
            })
        );
    }
    // Denied up still escapes as KeyUp (hold release downstream).
    assert_eq!(
        drain(
            &basic_specs,
            KEY_H,
            ctrl_flags,
            false,
            Err(AdmissionRefusal::OutOfScope)
        ),
        Ok(RawKeyEvent {
            kind: TapKeyKind::KeyUp,
            flags: ctrl_flags,
            key_code: KEY_H,
            tap_us: 0,
        })
    );
    // Unowned down escapes (never swallowed here; the input owner
    // re-matches exactly and ignores it).
    let unowned = drain(
        &product_specs,
        0x00,
        ctrl_flags,
        true,
        Err(AdmissionRefusal::OutOfScope),
    );
    assert!(unowned.is_ok());
}

#[test]
fn dequeue_owned_down_rebinds_fresh_slps_to_the_grant() {
    // Every production owned KeyDown is re-bound at dequeue to the PID the
    // admission grant checked: a fresh SLPS read must still name that
    // NSWorkspace PID, and unreadable or reserved foregrounds deny. The
    // bind is per-hit, not per-cache: the same still-fresh grant dispatches
    // while SLPS agrees, then refuses the next queued down once the
    // foreground moved. Configured unscoped runs take the same bind; only
    // the unrestricted fixture/unit gate is exempt.
    use std::cell::Cell;

    use crate::ffi::TapHit;
    use crate::input_eligibility::{AdmissionCache, AdmissionRefusal};
    use crate::runtime_backend::RawKeyEvent;

    let cache = AdmissionCache::new_scoped();
    let reads = Cell::new(0u32);
    // No grant yet: denied even with an agreeing foreground, and the
    // denied cache never reads the OS.
    assert_eq!(
        dequeue_admission(
            &cache,
            || {
                reads.set(reads.get() + 1);
                Some(4242)
            },
            || true,
        ),
        Err(AdmissionRefusal::NoAttestation)
    );
    assert_eq!(reads.get(), 0, "denied cache reads no foreground");
    cache.publish(Ok(()), 4242);
    assert_eq!(cache.verdict(), Ok(()), "grant still fresh at dequeue");
    // Old eligible control: the grant's own foreground still dispatches.
    assert_eq!(dequeue_admission(&cache, || Some(4242), || true), Ok(()));
    // Same fresh cache, foreground moved: the queued owned down refuses.
    assert_eq!(
        dequeue_admission(&cache, || Some(9999), || true),
        Err(AdmissionRefusal::ReceiptForegroundChanged)
    );
    // Unreadable and reserved foregrounds never match a valid grant.
    assert_eq!(
        dequeue_admission(&cache, || None, || true),
        Err(AdmissionRefusal::ReceiptForegroundUnknown)
    );
    assert_eq!(
        dequeue_admission(&cache, || Some(0), || true),
        Err(AdmissionRefusal::ReceiptForegroundUnknown)
    );
    assert_eq!(
        dequeue_admission(&cache, || Some(1), || true),
        Err(AdmissionRefusal::ReceiptForegroundUnknown)
    );
    // A grant naming a reserved PID never authorizes an owned down.
    let reserved = AdmissionCache::new_scoped();
    reserved.publish(Ok(()), 1);
    assert_eq!(
        dequeue_admission(&reserved, || Some(1), || true),
        Err(AdmissionRefusal::ReceiptGrantPidInvalid)
    );
    // The fresh read happens exactly once per dequeued owned down.
    let reads = Cell::new(0u32);
    assert_eq!(
        dequeue_admission(
            &cache,
            || {
                reads.set(reads.get() + 1);
                Some(9999)
            },
            || true,
        ),
        Err(AdmissionRefusal::ReceiptForegroundChanged)
    );
    assert_eq!(reads.get(), 1);
    // Grant-left topology invalidation denies at dequeue.
    assert_eq!(
        dequeue_admission(&cache, || Some(4242), || false),
        Err(AdmissionRefusal::ReceiptTopologyUnknown)
    );
    // The same decision drives the effect path: moved foreground refuses,
    // agreeing foreground dispatches.
    let specs = tap_specs_for(ProbeModifier::Ctrl, &tile_catalogue());
    let (ctrl_flags, _) = cg_flag_bits(ProbeModifier::Ctrl);
    let hit = TapHit {
        key_code: KEY_H,
        down: true,
        flags: ctrl_flags,
        tap_us: 0,
    };
    let decision = |live_slps| {
        drain_received_hit(&specs, &hit, || {
            dequeue_admission(&cache, || live_slps, || true)
        })
    };
    assert_eq!(
        decision(Some(9999)),
        Err(AdmissionRefusal::ReceiptForegroundChanged)
    );
    assert_eq!(
        decision(Some(4242)),
        Ok(RawKeyEvent {
            kind: TapKeyKind::KeyDown,
            flags: ctrl_flags,
            key_code: KEY_H,
            tap_us: 0,
        })
    );
    // Configured unscoped production runs take the same bind.
    let unscoped = TapTileFactory::new(ProbeModifier::Ctrl, tile_catalogue())
        .unwrap()
        .with_scope(TileScope::Unscoped { excluded: vec![] });
    let unscoped_cache = unscoped.admission();
    assert!(!unscoped_cache.is_unrestricted());
    unscoped_cache.publish(Ok(()), 4242);
    assert_eq!(
        unscoped_cache.verdict(),
        Ok(()),
        "grant still fresh at dequeue"
    );
    assert_eq!(
        dequeue_admission(&unscoped_cache, || Some(9999), || true),
        Err(AdmissionRefusal::ReceiptForegroundChanged)
    );
    assert_eq!(
        dequeue_admission(&unscoped_cache, || Some(4242), || true),
        Ok(())
    );
    // The unrestricted fixture/unit gate is exempt, and therefore reads no
    // foreground (its posts carry a strict per-edge oracle).
    let gate = AdmissionCache::new_unrestricted_test_gate();
    let reads = Cell::new(0u32);
    assert_eq!(
        dequeue_admission(
            &gate,
            || {
                reads.set(reads.get() + 1);
                None
            },
            || false,
        ),
        Ok(())
    );
    assert_eq!(reads.get(), 0, "fixture gate reads no foreground");
}

#[test]
fn factory_wires_one_admission_cache() {
    // The cutover: one cache for every armed chord, denied until attested;
    // the fixture gate arms the same single cache.
    use crate::input_eligibility::AdmissionRefusal;
    let tap = TapTileFactory::new(ProbeModifier::Ctrl, tile_catalogue()).unwrap();
    assert_eq!(
        tap.admission().verdict(),
        Err(AdmissionRefusal::NoAttestation)
    );
    tap.admission().publish(Ok(()), 4242);
    assert_eq!(tap.admission().verdict(), Ok(()));
    let gate = TapTileFactory::new(ProbeModifier::Ctrl, tile_catalogue())
        .unwrap()
        .with_unrestricted_test_gate();
    assert!(gate.admission().is_unrestricted());
    assert_eq!(gate.admission().verdict(), Ok(()));
}

#[test]
fn typed_consumed_refusals_split_shared_tally_and_join_partition() {
    // Rejection reasons survive the real drain/dequeue path and the real
    // shared tally: repeated cache denials and one changed foreground stay
    // distinct rows, with fixed JSON tokens and one edge-count partition.
    use crate::ffi::TapHit;
    use crate::input_eligibility::{AdmissionCache, AdmissionRefusal};
    use crate::native_input::{ConsumedRefusalCount, ConsumedRefusalTally, TapEdgeTally};

    let specs = tap_specs_for(ProbeModifier::Ctrl, &tile_catalogue());
    let (ctrl_flags, _) = cg_flag_bits(ProbeModifier::Ctrl);
    let down = TapHit {
        key_code: KEY_H,
        down: true,
        flags: ctrl_flags,
        tap_us: 0,
    };
    let tally = ConsumedRefusalTally::new();

    let denied = AdmissionCache::new_scoped();
    denied.publish_at_ms(Err(AdmissionRefusal::OutOfScope), 4242, 0);
    for _ in 0..2 {
        let reason = drain_received_hit(&specs, &down, || {
            dequeue_admission(
                &denied,
                || panic!("denied cache cannot read SLPS"),
                || panic!("denied cache cannot read topology"),
            )
        })
        .expect_err("owned down with a cached refusal");
        tally.record(reason);
    }

    let granted = AdmissionCache::new_scoped();
    granted.publish(Ok(()), 4242);
    let reason = drain_received_hit(&specs, &down, || {
        dequeue_admission(&granted, || Some(9999), || true)
    })
    .expect_err("foreground moved since the grant");
    tally.record(reason);

    let rows = tally.snapshot();
    assert_eq!(
        rows,
        vec![
            ConsumedRefusalCount {
                reason: AdmissionRefusal::OutOfScope,
                count: 2,
            },
            ConsumedRefusalCount {
                reason: AdmissionRefusal::ReceiptForegroundChanged,
                count: 1,
            },
        ]
    );
    assert_eq!(
        serde_json::to_string(&rows).unwrap(),
        "[{\"reason\":\"out-of-scope\",\"count\":2},{\"reason\":\"receipt-foreground-changed\",\"count\":1}]"
    );

    // Ups and unowned downs still forward without reaching admission or the
    // tally; independent channel loss remains a separate partition bucket.
    let up = TapHit {
        down: false,
        ..down
    };
    assert!(drain_received_hit(&specs, &up, || panic!("up cannot reach admission")).is_ok());
    let unowned = TapHit {
        key_code: 0x00,
        ..down
    };
    assert!(
        drain_received_hit(&specs, &unowned, || {
            panic!("unowned down cannot reach admission")
        })
        .is_ok()
    );
    assert_eq!(tally.snapshot(), rows);

    let consumed_refused = rows
        .iter()
        .fold(0u64, |total, row| total.saturating_add(row.count));
    assert_eq!(consumed_refused, 3);
    let channel_dropped = 4u64;
    let joined = TapEdgeTally {
        matched: 9 + 7 + consumed_refused + channel_dropped,
        dispatched: 9,
        ignored: 7,
        consumed_refused,
        channel_dropped,
        unhandled: 0,
        dispatch_closed: 0,
    };
    assert!(joined.reconciled());
    assert_eq!(joined.consumed_refused, consumed_refused);
    assert_eq!(joined.channel_dropped, 4);
}

#[test]
fn subscribed_notifier_is_opt_in_and_sticky_before_park() {
    use crate::controller_notifications::SessionHint;
    use crate::ffi::MainWakeSignal;
    // No subscription (diagnostic users): no notifier exists, so the
    // full 1 s fallback in the owner is structurally retained.
    let plain = TapTileFactory::new(ProbeModifier::Ctrl, tile_catalogue()).unwrap();
    assert!(plain.session_notifier().is_none());

    // The refusal wake builder wires without signalling at build time.
    let refusal_wake = MainWakeSignal::detached();
    let factory = TapTileFactory::new(ProbeModifier::Ctrl, tile_catalogue())
        .unwrap()
        .with_session_notifications()
        .with_refusal_wake(refusal_wake.clone());
    assert_eq!(refusal_wake.generation(), 0, "no poke before any refusal");
    let notifier = factory
        .session_notifier()
        .expect("subscribed factory hands out its notifier");
    assert!(!notifier.take_turn());
    assert_eq!(notifier.session_hint(), None);

    // Publication before the owner's park (snapshot generation first,
    // sticky flags second, signal third — the shared state's own
    // protocol): the take still sees it, so a park snapshot taken
    // before the publish can never sleep through it.
    let seen = factory.wake.generation();
    notifier.publish(Some(SessionHint::Inactive));
    assert_ne!(factory.wake.generation(), seen);
    assert!(notifier.take_turn());
    assert_eq!(notifier.session_hint(), Some(SessionHint::Inactive));
    assert!(!notifier.take_turn(), "taken once per burst");

    // Coalescing on the shared state: a directionless publish never
    // clears the sticky inactive hint; a combined unlock publish
    // supersedes it (lock→unlock bursts collapse to the latest hint,
    // never a replayed intermediate).
    notifier.publish(Some(SessionHint::Inactive));
    notifier.publish(None);
    assert!(notifier.take_turn());
    assert_eq!(notifier.session_hint(), Some(SessionHint::Inactive));
    notifier.publish(Some(SessionHint::Inactive));
    notifier.publish(Some(SessionHint::Active));
    assert!(notifier.take_turn());
    assert_eq!(notifier.session_hint(), Some(SessionHint::Active));
}

#[test]
fn session_release_action_never_enables_under_inactive_hint() {
    use crate::controller_notifications::SessionHint;
    // The one executed transition seam: a positive inactive hint
    // releases even when the gate still reads clean (the notification
    // precedes the dictionary transition) — never enable under the
    // authoritative lock hint, released or held.
    assert_eq!(
        session_release_action(Some(SessionHint::Inactive), None, false),
        SessionReleaseAction::Release { recheck: false }
    );
    assert_eq!(
        session_release_action(Some(SessionHint::Inactive), None, true),
        SessionReleaseAction::Release { recheck: false }
    );
    // An active hint never authorizes by itself: the gate decides, and
    // a contradicting gate keeps a bounded recheck (lagging
    // dictionary) instead of enabling or parking forever.
    assert_eq!(
        session_release_action(Some(SessionHint::Active), Some("session-locked"), true),
        SessionReleaseAction::Release { recheck: true }
    );
    assert_eq!(
        session_release_action(Some(SessionHint::Active), None, true),
        SessionReleaseAction::ReturnToHeld
    );
    assert_eq!(
        session_release_action(Some(SessionHint::Active), None, false),
        SessionReleaseAction::StayHeld
    );
    // Generic turns (no direction) are pure gate reads.
    assert_eq!(
        session_release_action(None, Some("lock-screen"), false),
        SessionReleaseAction::Release { recheck: false }
    );
    assert_eq!(
        session_release_action(None, None, true),
        SessionReleaseAction::ReturnToHeld
    );
    assert_eq!(
        session_release_action(None, None, false),
        SessionReleaseAction::StayHeld
    );
}

#[test]
fn released_subscribed_tap_keeps_periodic_unless_notification_backed() {
    use crate::controller_notifications::SessionHint::{Active, Inactive};

    // (subscribed, hint, gate_reason, gate_recheck, periodic)
    let cases = [
        (true, Some(Inactive), Some("session-locked"), false, false),
        (true, Some(Inactive), Some("session-unknown"), false, false),
        (true, None, Some("session-locked"), false, true),
        (true, Some(Active), Some("session-locked"), false, true),
        (true, None, Some("session-unknown"), false, true),
        (true, None, Some("secure-input-active"), false, true),
        (true, None, Some("lock-screen"), false, false),
        (true, Some(Active), Some("lock-screen"), false, false),
        (false, Some(Inactive), Some("session-locked"), false, true),
        (true, Some(Inactive), Some("session-locked"), true, true),
        (true, None, None, false, true),
    ];
    for (subscribed, hint, reason, recheck, want) in cases {
        assert_eq!(
            released_periodic_recheck(subscribed, hint, reason, recheck),
            want,
            "{subscribed} {hint:?} {reason:?} recheck={recheck}"
        );
    }
}

#[test]
fn subscribed_quiet_fallback_deadline_is_next_grid_tick_after_saved_now() {
    use std::time::{Duration, Instant};

    use crate::host_recovery_grid::HostRecoveryGrid;

    // Production scheduling arithmetic for the subscribed quiet lane,
    // exercised through the helper `TapTileSource::next` calls with the
    // `now` saved heading into the Secure-Input/enable readback.
    // Phase-independent: every expectation is relative to a tick this
    // helper itself produced, so no assumption about where the process
    // origin landed is baked in.
    let grid = HostRecoveryGrid::process(Instant::now());
    let now = Instant::now();
    let next = subscribed_fallback_deadline(grid, now);
    // First tick strictly after the saved `now`, within the 1 s bound:
    // never immediate (no busy-loop) and never extended past the bound.
    assert!(next > now, "deadline must not re-fire immediately");
    assert!(
        next <= now + HOST_EVENT_FALLBACK,
        "deadline must stay within the fallback bound"
    );
    // Jittered turns (events landing at any sub-second phase between
    // ticks) all schedule the same upcoming tick; real events returning
    // through the loop never move the stored deadline, and a turn that
    // wakes at any phase still lands on it.
    for jitter_ms in [0_u64, 1, 250, 999] {
        // A turn saved `jitter_ms` after the PREVIOUS tick (events wake
        // the loop at arbitrary sub-second phases) schedules `next`.
        let turn_now = next - HOST_EVENT_FALLBACK + Duration::from_millis(jitter_ms);
        assert_eq!(
            subscribed_fallback_deadline(grid, turn_now),
            next,
            "jitter {jitter_ms}ms past a tick schedules the upcoming tick"
        );
        // And a turn saved `jitter_ms` after `next` itself schedules
        // the tick after that — the phase never shifts the grid.
        assert_eq!(
            subscribed_fallback_deadline(grid, next + Duration::from_millis(jitter_ms)),
            next + HOST_EVENT_FALLBACK,
            "jitter {jitter_ms}ms past the tick schedules the following tick"
        );
    }
    // Exact boundary: scheduling FROM a tick yields the FOLLOWING tick,
    // exactly one interval later — never the tick itself.
    assert_eq!(
        subscribed_fallback_deadline(grid, next),
        next + HOST_EVENT_FALLBACK
    );
    // Late turn: waking 3.2s past a tick skips the missed ticks and
    // owes exactly one firing at the upcoming tick (no catch-up burst).
    assert_eq!(
        subscribed_fallback_deadline(grid, next + Duration::from_millis(3_200)),
        next + Duration::from_secs(4)
    );
}

// Keyboard-layout integration: remapped physical positions drive the
// same canonical catalogue edges downstream. The fixture moves H, M,
// and Y off their US positions and carries a digit-row glyph that
// must not move positional digits.

fn remapped_test_layout() -> crate::input_policy::KeyboardLayout {
    use crate::input_policy::KeyboardLayout;
    let letter = |table: &mut [Option<u8>; 128], code: u32, glyph: u8| {
        table[code as usize] = Some(glyph.to_ascii_lowercase());
    };
    let mut table = [None; 128];
    letter(&mut table, 0x01, b'H');
    letter(&mut table, KEY_J, b'J');
    letter(&mut table, KEY_K, b'K');
    letter(&mut table, KEY_L, b'L');
    letter(&mut table, KEY_G, b'G');
    letter(&mut table, KEY_O, b'O');
    letter(&mut table, 0x29, b'M');
    letter(&mut table, 0x06, b'Y');
    // Digit-row glyph present in the table; digit codes stay positional.
    table[0x12] = Some(b'1');
    KeyboardLayout::new(Some(table))
}

#[test]
fn keyboard_layout_remapped_physical_specs_drive_canonical_edges() {
    use crate::ffi::TapHit;
    use crate::runtime_backend::RawKeyEvent;
    use crate::runtime_input::{ToggleHolds, action_for_key_down, chord_table};

    let bindings = tile_catalogue();
    let layout = remapped_test_layout();
    let specs = tap_specs_with_layout(ProbeModifier::Ctrl, &bindings, &layout);
    let ansi_specs = tap_specs_for(ProbeModifier::Ctrl, &bindings);
    // No data compiles exactly the plain-ANSI table the diagnostics use.
    assert_eq!(
        ansi_specs,
        tap_specs_with_layout(
            ProbeModifier::Ctrl,
            &bindings,
            &crate::input_policy::KeyboardLayout::new(None)
        )
    );
    // Complete-table swap: same order, stable identities, and flags;
    // only the physical match codes move.
    assert_eq!(specs.len(), ansi_specs.len());
    for (new, old) in specs.iter().zip(ansi_specs.iter()) {
        assert_eq!(new.key_code, old.key_code);
        assert_eq!(new.want_flags, old.want_flags);
        assert_eq!(new.flags_mask, old.flags_mask);
    }
    let spec_for = |key_code: u32| {
        specs
            .iter()
            .find(|spec| spec.key_code == key_code)
            .expect("catalogue spec")
    };
    assert_eq!(spec_for(KEY_M).want_code, 0x29);
    assert_eq!(spec_for(KEY_Y).want_code, 0x06);
    assert_eq!(spec_for(KEY_H).want_code, 0x01);
    // Positional digits never move, even with a base-plane digit glyph.
    let product = crate::tile::product_catalogue();
    let product_specs = tap_specs_with_layout(ProbeModifier::Ctrl, &product, &layout);
    let digit1 = crate::desktop_shortcuts::desktop_digit_keycode(1).expect("digit 1");
    assert!(
        product_specs
            .iter()
            .filter(|spec| spec.key_code == digit1)
            .all(|spec| spec.want_code == i64::from(digit1)),
        "digit specs stay positional"
    );

    // Real callback seam (macOS): the remapped physical position
    // forwards the stable identity; the US position for that identity
    // forwards nothing under the new layout.
    #[cfg(target_os = "macos")]
    {
        use crate::ffi::TapChordTable;
        let (ctrl_flags, _) = cg_flag_bits(ProbeModifier::Ctrl);
        let callback = TapChordTable::prepare(&specs).expect("non-empty chord table");
        assert_eq!(
            callback.step(TapKeyKind::KeyDown, ctrl_flags, 0x29, true),
            Some((KEY_M, true))
        );
        assert_eq!(
            callback.step(TapKeyKind::KeyUp, ctrl_flags, 0x29, true),
            Some((KEY_M, true))
        );
        assert_eq!(
            callback.step(TapKeyKind::KeyDown, ctrl_flags, i64::from(KEY_M), true),
            None
        );
    }

    // Down/repeat/up through the real drain and runtime semantic seams.
    let (ctrl_flags, _) = cg_flag_bits(ProbeModifier::Ctrl);
    let table = chord_table(ProbeModifier::Ctrl, &bindings);
    let mut holds = ToggleHolds::new();
    let hit = |key_code: u32, down: bool| TapHit {
        key_code,
        down,
        flags: ctrl_flags,
        tap_us: 0,
    };
    // A hit forwarded under the pre-change (ANSI) specs is admitted and
    // resolved identically under the new specs: admission and semantic
    // matching consume the forwarded stable edge, never a mixed table.
    let pre_change = drain_received_hit(&ansi_specs, &hit(KEY_M, true), || Ok(()))
        .expect("pre-change hit drains");
    assert_eq!(pre_change.key_code, KEY_M);
    assert!(consumed_hit_owned(&specs, KEY_M, ctrl_flags));
    let down = drain_received_hit(&specs, &hit(KEY_M, true), || Ok(())).expect("owned down admits");
    assert_eq!(
        down,
        RawKeyEvent {
            kind: TapKeyKind::KeyDown,
            flags: ctrl_flags,
            key_code: KEY_M,
            tap_us: 0,
        }
    );
    let action = action_for_key_down(&table, down.flags, down.key_code).expect("maximize chord");
    assert_eq!(action, InputSemanticAction::ToggleMaximize);
    assert!(
        holds.consume_down(&action, down.key_code),
        "first press dispatches"
    );
    // Held auto-repeat of the same canonical down consumes, no dispatch.
    let repeat = drain_received_hit(&specs, &hit(KEY_M, true), || Ok(())).expect("repeat drains");
    let repeat_action =
        action_for_key_down(&table, repeat.flags, repeat.key_code).expect("repeat chord");
    assert!(
        !holds.consume_down(&repeat_action, repeat.key_code),
        "repeat is held"
    );
    // The canonical up releases the hold (admission is never consulted).
    let up = drain_received_hit(&specs, &hit(KEY_M, false), || {
        panic!("key-up cannot reach admission")
    })
    .expect("up forwards");
    assert_eq!(up.kind, TapKeyKind::KeyUp);
    holds.release_key_up(up.key_code);
    assert!(!holds.is_held(&InputSemanticAction::ToggleMaximize));
    assert!(
        holds.consume_down(&InputSemanticAction::ToggleMaximize, KEY_M),
        "repress dispatches again"
    );
    // A remapped letter resolves to its catalogue action and repeats.
    let h_down =
        drain_received_hit(&specs, &hit(KEY_H, true), || Ok(())).expect("letter down admits");
    let h_action = action_for_key_down(&table, h_down.flags, h_down.key_code).expect("focus chord");
    assert_eq!(
        h_action,
        InputSemanticAction::FocusStep {
            direction: InputDirection::Left
        }
    );
    assert!(holds.consume_down(&h_action, h_down.key_code));
    assert!(
        holds.consume_down(&h_action, h_down.key_code),
        "non-toggle chords repeat"
    );
    // The remapped workspace toggle resolves by stable identity too.
    let y_down =
        drain_received_hit(&specs, &hit(KEY_Y, true), || Ok(())).expect("toggle down admits");
    assert_eq!(
        action_for_key_down(&table, y_down.flags, y_down.key_code),
        Some(InputSemanticAction::ToggleWorkspaceTiling)
    );
}

#[test]
fn keyboard_layout_remap_invalidates_only_moved_toggle_holds() {
    use crate::runtime_input::ToggleHolds;

    let bindings = tile_catalogue();
    let ansi_specs = tap_specs_for(ProbeModifier::Ctrl, &bindings);
    let layout = remapped_test_layout();
    // Remapping the existing specs reproduces the from-bindings compile
    // exactly, and reports every catalogue code whose physical match
    // code moved: H, M, and Y here (O and the rest did not move).
    let (candidate, moved) =
        remap_specs_for_layout(&ansi_specs, &layout).expect("M, H, and Y move");
    assert_eq!(
        candidate,
        tap_specs_with_layout(ProbeModifier::Ctrl, &bindings, &layout)
    );
    assert_eq!(
        moved,
        (1u128 << KEY_H) | (1u128 << KEY_M) | (1u128 << KEY_Y)
    );
    assert!(remap_specs_for_layout(&candidate, &layout).is_none());
    let mut holds = ToggleHolds::new();
    for (action, key_code) in [
        (InputSemanticAction::ToggleOrientation, KEY_O),
        (InputSemanticAction::ToggleMaximize, KEY_M),
        (InputSemanticAction::ToggleWorkspaceTiling, KEY_Y),
    ] {
        assert!(holds.consume_down(&action, key_code));
    }
    // One invalidation pass resets only the moved holds; the unmoved
    // orientation hold is preserved for its real key-up.
    holds.invalidate_moved(moved);
    assert!(!holds.is_held(&InputSemanticAction::ToggleMaximize));
    assert!(!holds.is_held(&InputSemanticAction::ToggleWorkspaceTiling));
    assert!(
        holds.is_held(&InputSemanticAction::ToggleOrientation),
        "an unmoved toggle keeps its real release"
    );
    holds.release_key_up(KEY_O);
    assert!(!holds.is_held(&InputSemanticAction::ToggleOrientation));
}
