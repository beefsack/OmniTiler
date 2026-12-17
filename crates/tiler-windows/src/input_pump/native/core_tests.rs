#![forbid(unsafe_code)]
use super::*;
use crate::input_handoff::{
    InboxItem, InputSnapshot, SharedSnapshot, TaggedBatch, global_esc_clock,
};
use crate::snapkey::{KeyboardConfig, SnapClassify, SnapOrigin};
use std::collections::HashMap;

fn test_channels() -> (
    std::sync::MutexGuard<'static, ()>,
    Arc<InputChannels>,
    Arc<PumpSignals>,
) {
    // Every core test holds the tray latch lock for its whole scope
    // (the guard is returned and bound on the CALLER's stack — never
    // stored in production signal/channel types) and starts from a
    // reset latch: `install_due`/`next_timer` admission consults the
    // live packed latch state, so a parallel latch test's transient
    // blocked state must never gate (or un-gate) this test's steps.
    let latch_guard = crate::ffi::tray::TERMINAL_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    crate::ffi::tray::reset_landmark_for_test();
    let channels = Arc::new(InputChannels::new());
    let (tx, _rx) = sync_channel(16);
    (
        latch_guard,
        Arc::clone(&channels),
        Arc::new(PumpSignals::new(tx)),
    )
}

fn snapshot_with(policy_generation: u64, takeover: bool) -> SharedSnapshot {
    Arc::new(InputSnapshot {
        generation: policy_generation,
        keyboard: KeyboardConfig {
            takeover,
            allow_win_l: false,
        },
        bindings: std::sync::Arc::new(crate::settings::build_bindings(
            &crate::settings::Settings::default(),
        )),
        snap_origins: HashMap::new(),
        active: takeover,
        trace: false,
    })
}

#[test]
fn install_retry_reports_then_readies_on_keyboard() {
    // Keyboard fails twice then succeeds: no readiness until it
    // installs; every failure is reported with its backoff.
    let (_latch_guard, channels, signals) = test_channels();
    let backend = super::super::FakeBackend::new(vec![false, false, true], true);
    let mut core = PumpCore::new(
        backend,
        Arc::clone(&channels),
        Arc::clone(&signals),
        KeyboardConfig {
            takeover: true,
            allow_win_l: false,
        },
    );
    // First turn: the install attempt runs (keyboard fails).
    assert!(!core.step());
    assert!(!signals.is_ready());
    assert_eq!(core.keyboard_failures, 1);
    assert!(core.keyboard_hook.is_none());
    // Backoff (5s) blocks immediate retry: force due.
    core.keyboard_retry_at = Some(Instant::now());
    assert!(!core.step());
    assert_eq!(core.keyboard_failures, 2);
    core.keyboard_retry_at = Some(Instant::now());
    assert!(!core.step());
    assert!(core.keyboard_hook.is_some());
    assert!(signals.is_ready());
}

#[test]
fn retry_uses_latest_snapshot_policy_not_spawn_config() {
    // A policy snapshot arriving while install keeps failing must be
    // the config of the eventual install, never the stale spawn init.
    // Serial guard: the step applies generations to the
    // process-global fence, which races guarded fence tests.
    let _guard = crate::input_handoff::fence_test_serial();
    let (_latch_guard, channels, signals) = test_channels();
    let backend = super::super::FakeBackend::new(vec![false, true], true);
    let mut core = PumpCore::new(
        backend,
        Arc::clone(&channels),
        Arc::clone(&signals),
        KeyboardConfig::disabled(),
    );
    assert!(!core.step());
    assert!(core.keyboard_hook.is_none());
    channels
        .inbox
        .push(InboxItem::Snapshot(snapshot_with(1, true)))
        .expect("fits");
    core.keyboard_retry_at = Some(Instant::now());
    assert!(!core.step());
    assert!(core.keyboard_hook.is_some());
    assert!(core.backend.keyboard_configs.contains(&KeyboardConfig {
        takeover: true,
        allow_win_l: false,
    }));
}

#[test]
fn inbox_controls_apply_in_fifo_order() {
    // Snapshot, ClearEsc, snapshot through the real step with a
    // hook-free TLS fixture (no hooks, no native calls): policies
    // must apply in order and the Esc clear must not disturb them.
    // Serial guard: the step applies generations to the
    // process-global fence.
    let _guard = crate::input_handoff::fence_test_serial();
    crate::snapkey::sys::test_ensure_state(KeyboardConfig {
        takeover: true,
        allow_win_l: false,
    });
    let (_latch_guard, channels, signals) = test_channels();
    let backend = super::super::FakeBackend::new(vec![true], true);
    let mut core = PumpCore::new(
        backend,
        Arc::clone(&channels),
        Arc::clone(&signals),
        KeyboardConfig {
            takeover: true,
            allow_win_l: false,
        },
    );
    assert!(!core.step());
    let mut first = snapshot_with(1, true);
    Arc::get_mut(&mut first)
        .expect("unique")
        .snap_origins
        .insert(
            7,
            crate::snapkey::SnapOrigin {
                hwnd: 7,
                token: "t".to_owned(),
                pid: 1,
                creation: "c".to_owned(),
            },
        );
    channels
        .inbox
        .push(InboxItem::Snapshot(first))
        .expect("fits");
    channels.inbox.push(InboxItem::ClearEsc).expect("fits");
    channels
        .inbox
        .push(InboxItem::Snapshot(snapshot_with(2, false)))
        .expect("fits");
    assert!(!core.step());
    // The second snapshot's changed policy (takeover off) applied and
    // its empty origin map replaced the first.
    assert!(crate::snapkey::sys::test_keyboard_origins().is_empty());
    assert_eq!(
        channels
            .applied_policy_gen
            .load(std::sync::atomic::Ordering::SeqCst),
        2
    );
    crate::snapkey::sys::test_clear_state();
}

#[test]
fn recover_hook_rebinds_and_reapplies_retained_snapshot() {
    // Landmark recovery through the real step: the carried hook
    // handle rebinds in place (one attempt), the retained snapshot
    // reapplies over the discarded state (origins restored), and the
    // hook stays installed. Serial guards: the step applies
    // generations to the process-global fence, and the recovery epoch
    // allocates above every plain epoch recorded so far.
    let _guard = crate::input_handoff::fence_test_serial();
    let _epoch_guard = crate::input_handoff::landmark_epoch_test_serial();
    let epoch = crate::input_handoff::landmark_epoch_test_allocate();
    crate::snapkey::sys::test_clear_state();
    let (_latch_guard, channels, signals) = test_channels();
    let backend = super::super::FakeBackend::new(vec![true], true);
    let mut core = PumpCore::new(
        backend,
        Arc::clone(&channels),
        Arc::clone(&signals),
        KeyboardConfig {
            takeover: true,
            allow_win_l: false,
        },
    );
    assert!(!core.step());
    assert!(core.keyboard_hook.is_some());
    let mut snap = snapshot_with(21, true);
    Arc::get_mut(&mut snap)
        .expect("unique")
        .snap_origins
        .insert(
            7,
            SnapOrigin {
                hwnd: 7,
                token: "t".to_owned(),
                pid: 1,
                creation: "c".to_owned(),
            },
        );
    channels
        .inbox
        .push(InboxItem::Snapshot(snap))
        .expect("fits");
    assert!(!core.step());
    assert!(crate::snapkey::sys::test_keyboard_origins().contains_key(&7));
    core.backend.rebind_script.push_back(true);
    channels
        .inbox
        .push(InboxItem::RecoverHook(epoch))
        .expect("fits");
    assert!(!core.step());
    assert_eq!(core.backend.rebind_attempts, 1);
    assert!(core.keyboard_hook.is_some(), "rebind keeps the hook live");
    assert!(
        crate::snapkey::sys::test_keyboard_origins().contains_key(&7),
        "retained snapshot reapplies after the rebind discard"
    );
    assert!(signals.is_ready());
    assert!(signals.hook_ready(), "live rebind re-arms readiness");
    crate::snapkey::sys::test_clear_state();
}

#[test]
fn failed_rebind_schedules_install_retry_then_recovers() {
    // A failed landmark rebind (Absent: evicted or failed reinstall)
    // drops the stale handle and arms the normal install-retry
    // backoff; the next due install recovers. Serial guards: the
    // step applies generations to the process-global fence, and the
    // recovery epoch allocates above every plain epoch so far.
    let _guard = crate::input_handoff::fence_test_serial();
    let _epoch_guard = crate::input_handoff::landmark_epoch_test_serial();
    let epoch = crate::input_handoff::landmark_epoch_test_allocate();
    crate::snapkey::sys::test_clear_state();
    let (_latch_guard, channels, signals) = test_channels();
    let backend = super::super::FakeBackend::new(vec![true, true], true);
    let mut core = PumpCore::new(
        backend,
        Arc::clone(&channels),
        Arc::clone(&signals),
        KeyboardConfig {
            takeover: true,
            allow_win_l: false,
        },
    );
    assert!(!core.step());
    assert!(core.keyboard_hook.is_some());
    core.backend.rebind_script.push_back(false);
    channels
        .inbox
        .push(InboxItem::RecoverHook(epoch))
        .expect("fits");
    assert!(!core.step());
    assert_eq!(core.backend.rebind_attempts, 1);
    assert!(
        core.keyboard_hook.is_none(),
        "failed rebind drops the handle"
    );
    assert!(
        !signals.hook_ready(),
        "a failed rebind must drop hook readiness (no stale armed claim)"
    );
    assert_eq!(core.keyboard_failures, 1);
    assert!(core.keyboard_retry_at.is_some());
    core.keyboard_retry_at = Some(Instant::now());
    assert!(!core.step());
    assert!(core.keyboard_hook.is_some(), "install retry recovers");
    assert_eq!(core.backend.keyboard_attempts, 2);
    crate::snapkey::sys::test_clear_state();
}

#[test]
fn discard_carried_drops_queued_batch_and_origins_keeps_hook() {
    // Plain landmark discard (suspend/lock/disconnect): queued snap
    // work and cached origins drop, the hook stays installed, and no
    // rebind is attempted. Serial guards: the step applies
    // generations to the process-global fence, and the plain epoch
    // allocates above every epoch recorded so far.
    let _guard = crate::input_handoff::fence_test_serial();
    let _epoch_guard = crate::input_handoff::landmark_epoch_test_serial();
    crate::snapkey::sys::test_clear_state();
    crate::snapkey::sys::test_ensure_state(KeyboardConfig {
        takeover: true,
        allow_win_l: false,
    });
    let (_latch_guard, channels, signals) = test_channels();
    let backend = super::super::FakeBackend::new(vec![true], true);
    let mut core = PumpCore::new(
        backend,
        Arc::clone(&channels),
        Arc::clone(&signals),
        KeyboardConfig {
            takeover: true,
            allow_win_l: false,
        },
    );
    assert!(!core.step());
    let mut snap = snapshot_with(22, true);
    Arc::get_mut(&mut snap)
        .expect("unique")
        .snap_origins
        .insert(
            7,
            SnapOrigin {
                hwnd: 7,
                token: "t".to_owned(),
                pid: 1,
                creation: "c".to_owned(),
            },
        );
    channels
        .inbox
        .push(InboxItem::Snapshot(snap))
        .expect("fits");
    assert!(!core.step());
    assert!(crate::snapkey::sys::test_keyboard_origins().contains_key(&7));
    assert!(crate::snapkey::sys::test_push_queued(dummy_snap()));
    let epoch = crate::input_handoff::landmark_epoch_test_allocate();
    channels
        .inbox
        .push(InboxItem::DiscardCarried(epoch))
        .expect("fits");
    assert!(!core.step());
    assert_eq!(
        core.backend.rebind_attempts, 0,
        "plain discard never rebinds"
    );
    assert!(core.keyboard_hook.is_some(), "plain discard keeps the hook");
    assert!(
        !signals.hook_ready(),
        "blocked suspend/lock must not claim armed readiness"
    );
    assert!(
        crate::snapkey::sys::test_keyboard_origins().is_empty(),
        "cached origins clear across the landmark"
    );
    crate::snapkey::sys::test_clear_state();
}

#[test]
fn stale_recovery_after_plain_landmark_degrades_to_discard() {
    // Causal freshness through the REAL latch seam: a genuine resume
    // is noted and consumed into `RecoverHook`, then a newer real
    // suspend is noted in the latch (not yet consumed by any intake)
    // and its `DiscardCarried` queues behind the recovery. The pump
    // claim loads the packed snapshot once — generation past the
    // recovery epoch, non-effective — so the recovery degrades to a
    // plain discard and never rebinds, even though it applies first.
    use crate::tray::LandmarkKind as K;
    let _guard = crate::input_handoff::fence_test_serial();
    crate::snapkey::sys::test_clear_state();
    crate::snapkey::sys::test_ensure_state(KeyboardConfig {
        takeover: true,
        allow_win_l: false,
    });
    let (_latch_guard, channels, signals) = test_channels();
    let mut core = PumpCore::new(
        super::super::FakeBackend::new(vec![true], true),
        Arc::clone(&channels),
        Arc::clone(&signals),
        KeyboardConfig {
            takeover: true,
            allow_win_l: false,
        },
    );
    assert!(!core.step());
    assert!(core.keyboard_hook.is_some());
    // Real suspend -> real resume (effective, consumed as intake
    // would), then a NEWER real suspend noted after the recovery
    // was queued.
    crate::tray_sys::note_landmark(K::PowerSuspend);
    crate::tray_sys::note_landmark(K::PowerResume);
    let (recovery_epoch, _, effective) = crate::tray_sys::take_landmark().expect("resume latched");
    assert!(effective);
    crate::tray_sys::note_landmark(K::PowerSuspend);
    let (plain_epoch, _, plain_effective) =
        crate::ffi::tray::take_landmark().expect("suspend latched");
    assert!(!plain_effective);
    assert!(plain_epoch > recovery_epoch);
    // Recovery first, then the superseding plain landmark, one drain.
    channels
        .inbox
        .push(InboxItem::RecoverHook(recovery_epoch))
        .expect("fits");
    channels
        .inbox
        .push(InboxItem::DiscardCarried(plain_epoch))
        .expect("fits");
    assert!(!core.step());
    assert_eq!(
        core.backend.rebind_attempts, 0,
        "a stale recovery after a newer suspend/lock must never rebind"
    );
    assert!(core.keyboard_hook.is_some(), "plain discard keeps the hook");
    assert_eq!(core.backend.keyboard_attempts, 1, "no duplicate install");
    assert!(
        !signals.hook_ready(),
        "the superseding plain landmark drops readiness too"
    );
    crate::ffi::tray::reset_landmark_for_test();
    crate::snapkey::sys::test_clear_state();
}

#[test]
fn duplicate_resume_preserves_one_rebind_and_readiness() {
    // Review regression through the real latch: suspend (discard),
    // resume (effective, pending), then a DUPLICATE resume note. The
    // duplicate changes no blocker, so the latch ignores it: the one
    // pending recovery survives, exactly one rebind happens, and a
    // further duplicate after the rebind leaves readiness untouched.
    use crate::tray::LandmarkKind as K;
    let _guard = crate::input_handoff::fence_test_serial();
    crate::snapkey::sys::test_clear_state();
    let (_latch_guard, channels, signals) = test_channels();
    let mut core = PumpCore::new(
        super::super::FakeBackend::new(vec![true], true),
        Arc::clone(&channels),
        Arc::clone(&signals),
        KeyboardConfig {
            takeover: true,
            allow_win_l: false,
        },
    );
    assert!(!core.step());
    assert!(core.keyboard_hook.is_some());
    // Real suspend consumed into a plain discard.
    crate::tray_sys::note_landmark(K::PowerSuspend);
    let (plain_epoch, _, _) = crate::tray_sys::take_landmark().expect("suspend latched");
    channels
        .inbox
        .push(InboxItem::DiscardCarried(plain_epoch))
        .expect("fits");
    assert!(!core.step());
    assert!(!signals.hook_ready(), "blocked discard drops readiness");
    // Real resume, then an identical duplicate resume note.
    crate::tray_sys::note_landmark(K::PowerResume);
    crate::tray_sys::note_landmark(K::PowerResume);
    let (epoch, _, effective) = crate::tray_sys::take_landmark().expect("resume latched");
    assert!(
        effective,
        "the single pending recovery survives the duplicate"
    );
    core.backend.rebind_script.push_back(true);
    channels
        .inbox
        .push(InboxItem::RecoverHook(epoch))
        .expect("fits");
    assert!(!core.step());
    assert_eq!(
        core.backend.rebind_attempts, 1,
        "exactly one rebind for the real resume"
    );
    assert!(signals.hook_ready(), "rebind re-arms readiness");
    // Duplicate resume AFTER the rebind: ignored, readiness preserved.
    crate::tray_sys::note_landmark(K::PowerResume);
    assert!(
        crate::tray_sys::take_landmark().is_none(),
        "duplicate after rebind latches nothing"
    );
    assert!(!core.step());
    assert_eq!(core.backend.rebind_attempts, 1, "no second rebind");
    assert!(
        signals.hook_ready(),
        "duplicate after rebind keeps the hook ready"
    );
    crate::ffi::tray::reset_landmark_for_test();
    crate::snapkey::sys::test_clear_state();
}

#[test]
fn install_retry_does_not_install_while_blocked() {
    // A due install retry (after a failed rebind) must not actually
    // install while a plain landmark bars arming: the retry stays
    // due, no attempt is made, and the first genuine recovery turn
    // installs it.
    use crate::tray::LandmarkKind as K;
    let _guard = crate::input_handoff::fence_test_serial();
    crate::snapkey::sys::test_clear_state();
    let (_latch_guard, channels, signals) = test_channels();
    let mut core = PumpCore::new(
        super::super::FakeBackend::new(vec![true, true], true),
        Arc::clone(&channels),
        Arc::clone(&signals),
        KeyboardConfig {
            takeover: true,
            allow_win_l: false,
        },
    );
    assert!(!core.step());
    assert!(core.keyboard_hook.is_some());
    // Failed rebind (Absent) arms the install retry; make it due.
    let epoch = crate::input_handoff::landmark_epoch_test_allocate();
    core.backend.rebind_script.push_back(false);
    channels
        .inbox
        .push(InboxItem::RecoverHook(epoch))
        .expect("fits");
    assert!(!core.step());
    assert!(core.keyboard_hook.is_none());
    assert!(core.keyboard_retry_at.is_some());
    core.keyboard_retry_at = Some(Instant::now());
    // Real suspend bars arming: the due retry must NOT install.
    crate::tray_sys::note_landmark(K::PowerSuspend);
    let (plain_epoch, _, _) = crate::tray_sys::take_landmark().expect("suspend latched");
    channels
        .inbox
        .push(InboxItem::DiscardCarried(plain_epoch))
        .expect("fits");
    assert!(!core.step());
    assert_eq!(
        core.backend.keyboard_attempts, 1,
        "blocked retry makes no install attempt"
    );
    assert!(
        core.keyboard_hook.is_none(),
        "still uninstalled while blocked"
    );
    assert!(!signals.hook_ready());
    // Real resume: recovery clears the bar (no hook to rebind) and
    // the same turn's due retry installs.
    crate::tray_sys::note_landmark(K::PowerResume);
    let (resume_epoch, _, effective) = crate::tray_sys::take_landmark().expect("resume latched");
    assert!(effective);
    channels
        .inbox
        .push(InboxItem::RecoverHook(resume_epoch))
        .expect("fits");
    assert!(!core.step());
    assert_eq!(
        core.backend.keyboard_attempts, 2,
        "retry installs after recovery"
    );
    assert!(core.keyboard_hook.is_some());
    assert!(signals.hook_ready());
    crate::ffi::tray::reset_landmark_for_test();
    crate::snapkey::sys::test_clear_state();
}

#[test]
fn absent_rebind_after_discard_recovers_via_retry() {
    // Real discard -> real resume whose rebind reads Absent: the
    // recovery clears the pump-local bar even though the handle
    // drops, so the retry it arms actually installs when due
    // (previously the stale bar stranded it forever).
    use crate::tray::LandmarkKind as K;
    let _guard = crate::input_handoff::fence_test_serial();
    crate::snapkey::sys::test_clear_state();
    let (_latch_guard, channels, signals) = test_channels();
    let mut core = PumpCore::new(
        super::super::FakeBackend::new(vec![true, true], true),
        Arc::clone(&channels),
        Arc::clone(&signals),
        KeyboardConfig {
            takeover: true,
            allow_win_l: false,
        },
    );
    assert!(!core.step());
    assert!(core.keyboard_hook.is_some());
    // Real suspend consumed into a plain discard: bar set.
    crate::tray_sys::note_landmark(K::PowerSuspend);
    let (plain_epoch, _, _) = crate::tray_sys::take_landmark().expect("suspend latched");
    channels
        .inbox
        .push(InboxItem::DiscardCarried(plain_epoch))
        .expect("fits");
    assert!(!core.step());
    assert!(!signals.hook_ready());
    // Real resume; the rebind reads Absent and arms the retry.
    crate::tray_sys::note_landmark(K::PowerResume);
    let (epoch, _, effective) = crate::tray_sys::take_landmark().expect("resume latched");
    assert!(effective);
    core.backend.rebind_script.push_back(false);
    channels
        .inbox
        .push(InboxItem::RecoverHook(epoch))
        .expect("fits");
    assert!(!core.step());
    assert_eq!(core.backend.rebind_attempts, 1);
    assert!(
        core.keyboard_hook.is_none(),
        "absent rebind drops the handle"
    );
    assert!(
        core.keyboard_retry_at.is_some(),
        "absent rebind arms the retry"
    );
    assert!(!signals.hook_ready());
    // Due retry installs: the Absent recovery cleared the bar.
    core.keyboard_retry_at = Some(Instant::now());
    assert!(!core.step());
    assert_eq!(
        core.backend.keyboard_attempts, 2,
        "retry installs after Absent"
    );
    assert!(core.keyboard_hook.is_some());
    assert!(signals.hook_ready(), "installed hook re-arms readiness");
    crate::ffi::tray::reset_landmark_for_test();
    crate::snapkey::sys::test_clear_state();
}

#[test]
fn absent_rebind_superseded_during_rebind_keeps_install_barred_until_next_recovery() {
    // Absent must respect the same post-rebind supersession claim as
    // Live and the no-handle path (`latest > epoch || blocked()`):
    // a suspend noted DURING the native rebind supersedes this
    // recovery epoch, so the Absent arm drops the handle and arms
    // the install retry but leaves the pump-local bar set. The
    // distinguisher is lifecycle ordering, not the latch alone:
    // once that suspend is resumed in the latch (interactive again,
    // generation past the epoch) but BEFORE the newer recovery
    // reaches this inbox, a due retry still must not install — only
    // applying that newer `RecoverHook` clears the bar. (The
    // current-unblocked Absent control is
    // `absent_rebind_after_discard_recovers_via_retry` above.)
    use crate::tray::LandmarkKind as K;
    let _guard = crate::input_handoff::fence_test_serial();
    crate::snapkey::sys::test_clear_state();
    let (_latch_guard, channels, signals) = test_channels();
    let mut backend = super::super::FakeBackend::new(vec![true, true], true);
    backend.during_rebind = Some(|| crate::tray_sys::note_landmark(K::PowerSuspend));
    let mut core = PumpCore::new(
        backend,
        Arc::clone(&channels),
        Arc::clone(&signals),
        KeyboardConfig {
            takeover: true,
            allow_win_l: false,
        },
    );
    assert!(!core.step());
    assert!(core.keyboard_hook.is_some());
    assert!(signals.hook_ready());
    // Real discard -> real resume; the rebind reads Absent and a
    // suspend lands during the native rebind.
    crate::tray_sys::note_landmark(K::PowerSuspend);
    let (plain_epoch, _, _) = crate::tray_sys::take_landmark().expect("suspend latched");
    channels
        .inbox
        .push(InboxItem::DiscardCarried(plain_epoch))
        .expect("fits");
    assert!(!core.step());
    assert!(!signals.hook_ready());
    crate::tray_sys::note_landmark(K::PowerResume);
    let (epoch, _, effective) = crate::tray_sys::take_landmark().expect("resume latched");
    assert!(effective);
    core.backend.rebind_script.push_back(false);
    channels
        .inbox
        .push(InboxItem::RecoverHook(epoch))
        .expect("fits");
    assert!(!core.step());
    assert_eq!(core.backend.rebind_attempts, 1);
    assert!(
        core.keyboard_hook.is_none(),
        "absent rebind drops the handle"
    );
    assert!(core.keyboard_retry_at.is_some(), "absent rebind arms retry");
    assert!(
        core.landmark_unready,
        "suspend during the Absent rebind supersedes it: the bar stays set"
    );
    assert!(
        crate::tray_sys::landmark_snapshot()
            .is_some_and(|(latest, _, _, state)| latest > epoch && state.blocked()),
        "the during-rebind suspend is latched blocked past the epoch"
    );
    assert!(!signals.hook_ready());
    // Resume noted in the latch but its RecoverHook not yet applied
    // here: the latch is interactive again, so only the pump-local
    // bar can bar the due retry. It must bar it.
    crate::tray_sys::note_landmark(K::PowerResume);
    let (resume_epoch, _, effective) =
        crate::tray_sys::take_landmark().expect("later resume latched");
    assert!(effective);
    assert!(resume_epoch > epoch);
    assert!(
        crate::tray_sys::landmark_snapshot()
            .is_some_and(|(latest, _, _, state)| latest == resume_epoch && !state.blocked()),
        "latch is interactive again; generation still supersedes the epoch"
    );
    core.keyboard_retry_at = Some(Instant::now());
    assert!(!core.step());
    assert_eq!(
        core.backend.keyboard_attempts, 1,
        "superseded Absent retry must not install before the newer recovery applies"
    );
    assert!(core.keyboard_hook.is_none());
    assert!(core.landmark_unready);
    assert!(!signals.hook_ready());
    // Applying the newer recovery clears the bar (no-handle path)
    // and the preserved due retry installs on the same turn.
    channels
        .inbox
        .push(InboxItem::RecoverHook(resume_epoch))
        .expect("fits");
    assert!(!core.step());
    assert_eq!(
        core.backend.keyboard_attempts, 2,
        "retry installs once the genuine recovery applies"
    );
    assert!(core.keyboard_hook.is_some());
    assert!(signals.hook_ready());
    crate::ffi::tray::reset_landmark_for_test();
    crate::snapkey::sys::test_clear_state();
}

#[test]
fn recovery_without_hook_preserves_install_backoff() {
    // Recovery with no handle to rebind clears the bar but preserves
    // the EXISTING install backoff untouched: no early install, no
    // stranded retry — the due turn installs.
    let _guard = crate::input_handoff::fence_test_serial();
    crate::snapkey::sys::test_clear_state();
    let (_latch_guard, channels, signals) = test_channels();
    let mut core = PumpCore::new(
        super::super::FakeBackend::new(vec![false, true], true),
        Arc::clone(&channels),
        Arc::clone(&signals),
        KeyboardConfig {
            takeover: true,
            allow_win_l: false,
        },
    );
    // Initial install fails: backoff armed in the future.
    assert!(!core.step());
    assert_eq!(core.backend.keyboard_attempts, 1);
    assert!(core.keyboard_hook.is_none());
    let retry_before = core.keyboard_retry_at.expect("backoff armed");
    assert!(retry_before > Instant::now(), "backoff is in the future");
    // Plain discard bars arming; a recovery with no handle clears
    // the bar WITHOUT touching the backoff deadline.
    let epoch = crate::input_handoff::landmark_epoch_test_allocate();
    channels
        .inbox
        .push(InboxItem::DiscardCarried(epoch))
        .expect("fits");
    assert!(!core.step());
    let epoch = crate::input_handoff::landmark_epoch_test_allocate();
    channels
        .inbox
        .push(InboxItem::RecoverHook(epoch))
        .expect("fits");
    assert!(!core.step());
    assert_eq!(
        core.backend.keyboard_attempts, 1,
        "preserved backoff: no early install attempt"
    );
    assert_eq!(
        core.keyboard_retry_at,
        Some(retry_before),
        "existing retry deadline untouched by the no-handle recovery"
    );
    assert_eq!(
        core.next_timer(),
        Some(retry_before),
        "the preserved deadline is the armed wake"
    );
    // The due turn installs (bar cleared, not stranded).
    core.keyboard_retry_at = Some(Instant::now());
    assert!(!core.step());
    assert_eq!(core.backend.keyboard_attempts, 2, "retry installs when due");
    assert!(core.keyboard_hook.is_some());
    assert!(signals.hook_ready());
    crate::snapkey::sys::test_clear_state();
}

#[test]
fn install_retry_waits_for_packed_blocked_state() {
    // Live packed admission: a suspend noted in the latch blocks a
    // due install retry even though NO discard reached this inbox
    // (pump-local bar still clear), and no retry deadline is armed
    // while blocked (no spin). A packed resume admits it again.
    use crate::tray::LandmarkKind as K;
    let _guard = crate::input_handoff::fence_test_serial();
    crate::snapkey::sys::test_clear_state();
    let (_latch_guard, channels, signals) = test_channels();
    let mut core = PumpCore::new(
        super::super::FakeBackend::new(vec![false, true], true),
        Arc::clone(&channels),
        Arc::clone(&signals),
        KeyboardConfig {
            takeover: true,
            allow_win_l: false,
        },
    );
    assert!(!core.step());
    assert_eq!(core.backend.keyboard_attempts, 1);
    core.keyboard_retry_at = Some(Instant::now());
    // Packed suspend only: nothing pushed, local bar clear.
    crate::tray_sys::note_landmark(K::PowerSuspend);
    assert!(!core.step());
    assert_eq!(
        core.backend.keyboard_attempts, 1,
        "packed-blocked retry makes no install attempt"
    );
    assert!(core.keyboard_hook.is_none());
    assert_eq!(
        core.next_timer(),
        None,
        "no retry timeout armed while packed-blocked (no spin)"
    );
    assert!(!signals.hook_ready());
    // Packed resume admits the due retry again.
    crate::tray_sys::note_landmark(K::PowerResume);
    assert!(!core.step());
    assert_eq!(
        core.backend.keyboard_attempts, 2,
        "packed resume admits the retry"
    );
    assert!(core.keyboard_hook.is_some());
    assert!(signals.hook_ready());
    assert_eq!(core.next_timer(), None, "installed pump idles");
    crate::ffi::tray::reset_landmark_for_test();
    crate::snapkey::sys::test_clear_state();
}

#[test]
fn retained_rebind_keeps_handle_never_duplicate_installs() {
    // A real unhook failure (Retained): the possibly-live handle goes
    // back untouched, no install-retry is armed, and no duplicate
    // install ever happens beside it. Serial guards: fence + epoch.
    let _guard = crate::input_handoff::fence_test_serial();
    let _epoch_guard = crate::input_handoff::landmark_epoch_test_serial();
    let epoch = crate::input_handoff::landmark_epoch_test_allocate();
    crate::snapkey::sys::test_clear_state();
    let (_latch_guard, channels, signals) = test_channels();
    let mut core = PumpCore::new(
        super::super::FakeBackend::new(vec![true, true], true),
        Arc::clone(&channels),
        Arc::clone(&signals),
        KeyboardConfig {
            takeover: true,
            allow_win_l: false,
        },
    );
    assert!(!core.step());
    assert!(core.keyboard_hook.is_some());
    core.backend.rebind_retained_script.push_back(true);
    channels
        .inbox
        .push(InboxItem::RecoverHook(epoch))
        .expect("fits");
    assert!(!core.step());
    assert_eq!(core.backend.rebind_attempts, 1);
    assert!(
        core.keyboard_hook.is_some(),
        "retained rebind keeps the possibly-live handle"
    );
    assert!(
        core.keyboard_retry_at.is_none(),
        "no install retry beside a retained handle"
    );
    assert_eq!(
        core.backend.keyboard_attempts, 1,
        "never a duplicate install beside a retained hook"
    );
    assert_eq!(core.keyboard_failures, 1);
    // The retained failure must NOT be re-armed by mere hook
    // presence: further plain steps keep readiness dropped while
    // the handle stays put and no duplicate install appears.
    assert!(
        !signals.hook_ready(),
        "retained rebind failure drops readiness"
    );
    assert!(!core.step());
    assert!(
        !signals.hook_ready(),
        "hook presence alone never re-asserts readiness after Retained"
    );
    assert_eq!(
        core.backend.keyboard_attempts, 1,
        "still no duplicate install"
    );
    assert!(
        core.keyboard_hook.is_some(),
        "retained handle still carried"
    );
    // Only a genuine later rebind success re-arms: real suspend ->
    // real resume through the latch, Live rebind this time.
    use crate::tray::LandmarkKind as K;
    crate::tray_sys::note_landmark(K::PowerSuspend);
    crate::tray_sys::note_landmark(K::PowerResume);
    let (epoch, _, effective) = crate::tray_sys::take_landmark().expect("resume latched");
    assert!(effective);
    core.backend.rebind_script.push_back(true);
    channels
        .inbox
        .push(InboxItem::RecoverHook(epoch))
        .expect("fits");
    assert!(!core.step());
    assert_eq!(
        core.backend.rebind_attempts, 2,
        "later recovery retries the rebind"
    );
    assert!(
        signals.hook_ready(),
        "genuine Live rebind re-arms readiness"
    );
    assert_eq!(core.keyboard_failures, 0, "live rebind clears failures");
    crate::ffi::tray::reset_landmark_for_test();
    crate::snapkey::sys::test_clear_state();
}

#[test]
fn suspend_during_native_rebind_prevents_readiness_publication() {
    use crate::tray::LandmarkKind as K;

    let _fence = crate::input_handoff::fence_test_serial();
    let (_latch, channels, signals) = test_channels();
    let mut backend = super::super::FakeBackend::new(vec![true], true);
    backend.during_rebind = Some(|| crate::tray_sys::note_landmark(K::PowerSuspend));
    let mut core = PumpCore::new(
        backend,
        Arc::clone(&channels),
        Arc::clone(&signals),
        KeyboardConfig::disabled(),
    );
    assert!(!core.step());
    assert!(signals.hook_ready());
    crate::tray_sys::note_landmark(K::PowerSuspend);
    assert!(
        !signals.hook_ready(),
        "latch blocks health before owner intake"
    );
    crate::tray_sys::note_landmark(K::PowerResume);
    let (epoch, _, effective) = crate::tray_sys::take_landmark().expect("resume latched");
    assert!(effective);
    channels
        .inbox
        .push(InboxItem::RecoverHook(epoch))
        .expect("fits");
    assert!(!core.step());
    assert_eq!(core.backend.rebind_attempts, 1);
    assert!(
        !signals.is_ready(),
        "superseded rebind must not publish readiness"
    );
    assert!(!signals.hook_ready());
    crate::tray_sys::note_landmark(K::PowerResume);
    let (epoch, _, effective) = crate::tray_sys::take_landmark().expect("later resume latched");
    assert!(effective);
    channels
        .inbox
        .push(InboxItem::RecoverHook(epoch))
        .expect("fits");
    assert!(!core.step());
    assert!(signals.hook_ready());
    crate::ffi::tray::reset_landmark_for_test();
}

#[test]
fn retained_snapshot_reapplies_after_initial_install() {
    // Snapshot applied while TLS is absent (install pending), then
    // the keyboard hook installs through the real step: the retained
    // snapshot must restore origins/gates onto the fresh empty hook
    // state. Without the reapply the install would leave empty state
    // with change-gated publication never republishing it. Serial
    // guard: the step applies generations to the process-global fence.
    let _guard = crate::input_handoff::fence_test_serial();
    crate::snapkey::sys::test_clear_state();
    let (_latch_guard, channels, signals) = test_channels();
    let backend = super::super::FakeBackend::new(vec![true], true);
    let mut core = PumpCore::new(
        backend,
        Arc::clone(&channels),
        Arc::clone(&signals),
        KeyboardConfig::disabled(),
    );
    let mut snap = snapshot_with(11, true);
    Arc::get_mut(&mut snap)
        .expect("unique")
        .snap_origins
        .insert(
            7,
            SnapOrigin {
                hwnd: 7,
                token: "t".to_owned(),
                pid: 1,
                creation: "c".to_owned(),
            },
        );
    channels
        .inbox
        .push(InboxItem::Snapshot(snap))
        .expect("fits");
    assert!(!core.step());
    assert!(core.keyboard_hook.is_some());
    // The install used the retained policy, not the stale spawn init.
    assert!(core.backend.keyboard_configs.contains(&KeyboardConfig {
        takeover: true,
        allow_win_l: false,
    }));
    assert!(crate::snapkey::sys::test_keyboard_origins().contains_key(&7));
    assert_eq!(
        channels
            .applied_policy_gen
            .load(std::sync::atomic::Ordering::SeqCst),
        11
    );
    crate::snapkey::sys::test_clear_state();
}

#[test]
fn retained_snapshot_reapplies_after_install_retry() {
    // Keyboard install fails while a snapshot waits; the later retry
    // through the real step must still restore the retained snapshot
    // (origins plus gate). Serial guard: the step applies generations
    // to the process-global fence.
    let _guard = crate::input_handoff::fence_test_serial();
    crate::snapkey::sys::test_clear_state();
    let (_latch_guard, channels, signals) = test_channels();
    let backend = super::super::FakeBackend::new(vec![false, true], true);
    let mut core = PumpCore::new(
        backend,
        Arc::clone(&channels),
        Arc::clone(&signals),
        KeyboardConfig::disabled(),
    );
    let mut snap = snapshot_with(21, true);
    Arc::get_mut(&mut snap)
        .expect("unique")
        .snap_origins
        .insert(
            7,
            SnapOrigin {
                hwnd: 7,
                token: "t".to_owned(),
                pid: 1,
                creation: "c".to_owned(),
            },
        );
    channels
        .inbox
        .push(InboxItem::Snapshot(snap))
        .expect("fits");
    assert!(!core.step());
    assert!(core.keyboard_hook.is_none());
    assert_eq!(core.keyboard_failures, 1);
    assert!(!signals.is_ready());
    // Keyboard retry due now: recovery installs and reapplies the
    // retained origins.
    core.keyboard_retry_at = Some(Instant::now());
    assert!(!core.step());
    assert!(core.keyboard_hook.is_some());
    assert!(signals.is_ready());
    assert!(crate::snapkey::sys::test_keyboard_origins().contains_key(&7));
    crate::snapkey::sys::test_clear_state();
}

#[test]
fn revert_snapshot_advances_ack_with_equal_content() {
    // Owner revert after a refused policy change reuses the armed
    // generation with content equal to the applied policy: the ack
    // must still advance, or the fence would stay pending forever
    // while the classifier is already back on the desired policy.
    // Serial guard: the step applies generations to the
    // process-global fence.
    let _guard = crate::input_handoff::fence_test_serial();
    crate::snapkey::sys::test_ensure_state(KeyboardConfig {
        takeover: true,
        allow_win_l: false,
    });
    let (_latch_guard, channels, signals) = test_channels();
    let backend = super::super::FakeBackend::new(vec![true], true);
    let mut core = PumpCore::new(
        backend,
        Arc::clone(&channels),
        Arc::clone(&signals),
        KeyboardConfig {
            takeover: true,
            allow_win_l: false,
        },
    );
    assert!(!core.step());
    channels
        .inbox
        .push(InboxItem::Snapshot(snapshot_with(5, true)))
        .expect("fits");
    assert!(!core.step());
    assert_eq!(
        channels
            .applied_policy_gen
            .load(std::sync::atomic::Ordering::SeqCst),
        5
    );
    // Revert: same policy content as applied, reused armed gen 6.
    channels
        .inbox
        .push(InboxItem::Snapshot(snapshot_with(6, true)))
        .expect("fits");
    assert!(!core.step());
    assert_eq!(
        channels
            .applied_policy_gen
            .load(std::sync::atomic::Ordering::SeqCst),
        6
    );
    crate::snapkey::sys::test_clear_state();
}

#[test]
fn stalled_clear_esc_applies_and_resumes_through_pump_seam() {
    // Production sender plus production pump step: a stalled
    // transport carrying the suspend-clear obligation applies it
    // through the pump (latched Esc edge cleared, origins untouched),
    // then a resume snapshot restores; the cycle repeats. Proves
    // bounded lossless delivery end to end: no lost suspend clears.
    // Serial guard: the step applies generations (and `ClearEsc`
    // global edges) process-globally, racing fence/edge tests.
    let _guard = crate::input_handoff::fence_test_serial();
    use crate::input_handoff::INBOX_CAP;
    use crate::snapkey::VK_ESCAPE;
    use crate::snapkey::sys::{take_esc_edge, test_drive_llproc};
    crate::snapkey::sys::test_clear_state();
    let (_latch_guard, channels, signals) = test_channels();
    let backend = super::super::FakeBackend::new(vec![true], true);
    let mut core = PumpCore::new(
        backend,
        Arc::clone(&channels),
        Arc::clone(&signals),
        KeyboardConfig {
            takeover: true,
            allow_win_l: false,
        },
    );
    assert!(!core.step());
    assert!(signals.is_ready());
    let mut sender = super::super::InboxSender::new(Arc::clone(&channels.inbox));
    for cycle in 0..2u64 {
        // Publish origins and apply through the real step.
        let mut snap = snapshot_with(100 + cycle, true);
        for hwnd in [7u64, 8] {
            let origin = SnapOrigin {
                hwnd,
                token: "t".to_owned(),
                pid: 1,
                creation: "c".to_owned(),
            };
            Arc::get_mut(&mut snap)
                .expect("unique")
                .snap_origins
                .insert(hwnd, origin.clone());
        }
        channels
            .inbox
            .push(InboxItem::Snapshot(snap))
            .expect("fits");
        assert!(!core.step());
        assert!(crate::snapkey::sys::test_keyboard_origins().contains_key(&7));
        // Latch the suspend-clear edge through the real callback, prove
        // latched, re-latch for the cycle.
        test_drive_llproc(VK_ESCAPE, 0, 0, 0);
        assert!(take_esc_edge());
        test_drive_llproc(VK_ESCAPE, 0, 0, 0);
        // Stall the inbox, then absorb the suspend-clear obligation.
        for _ in 0..INBOX_CAP {
            channels.inbox.push(InboxItem::ClearEsc).expect("fits");
        }
        sender.offer(InboxItem::ClearEsc).expect("buffered");
        // Drain through real pump steps interleaved with sender
        // retries; ends with a step so the inbox is fully applied.
        for _ in 0..16 {
            sender.flush();
            assert!(!core.step());
        }
        assert_eq!(sender.pending_len(), 0);
        assert_eq!(sender.safety_len(), 0);
        assert!(!sender.admission_closed);
        assert!(channels.inbox.is_empty());
        // Origins survive the suspend clear...
        assert!(crate::snapkey::sys::test_keyboard_origins().contains_key(&7));
        // ...and the latched suspend clear applied, not lost.
        assert!(!take_esc_edge());
    }
    crate::snapkey::sys::test_clear_state();
}

#[test]
fn policy_change_drains_stale_once_with_ack() {
    // A real policy change through the step drains the classifier
    // queue exactly once and publishes the ack generation + count.
    // Serial guard: the step applies generations to the
    // process-global fence.
    let _guard = crate::input_handoff::fence_test_serial();
    crate::snapkey::sys::test_ensure_state(KeyboardConfig {
        takeover: true,
        allow_win_l: false,
    });
    let (_latch_guard, channels, signals) = test_channels();
    let backend = super::super::FakeBackend::new(vec![true], true);
    let mut core = PumpCore::new(
        backend,
        Arc::clone(&channels),
        Arc::clone(&signals),
        KeyboardConfig {
            takeover: true,
            allow_win_l: false,
        },
    );
    assert!(!core.step());
    channels
        .inbox
        .push(InboxItem::Snapshot(snapshot_with(1, true)))
        .expect("fits");
    assert!(!core.step());
    assert_eq!(
        channels
            .applied_policy_gen
            .load(std::sync::atomic::Ordering::SeqCst),
        1
    );
    // Map-only republish (same policy): no drain, generation held.
    channels
        .inbox
        .push(InboxItem::Snapshot(snapshot_with(1, true)))
        .expect("fits");
    assert!(!core.step());
    assert_eq!(
        channels
            .applied_policy_gen
            .load(std::sync::atomic::Ordering::SeqCst),
        1
    );
    crate::snapkey::sys::test_clear_state();
}

#[test]
fn pending_stall_preserves_tagged_order() {
    // Queued snap intent behind an occupied outbox waits in the real
    // queue and arrives tagged after release; a parked batch keeps
    // its original generation when it finally offers. Serial guard:
    // the step applies generations to the process-global fence.
    let _guard = crate::input_handoff::fence_test_serial();
    crate::snapkey::sys::test_ensure_state(KeyboardConfig {
        takeover: true,
        allow_win_l: false,
    });
    let (_latch_guard, channels, signals) = test_channels();
    let backend = super::super::FakeBackend::new(vec![true], true);
    let mut core = PumpCore::new(
        backend,
        Arc::clone(&channels),
        Arc::clone(&signals),
        KeyboardConfig {
            takeover: true,
            allow_win_l: false,
        },
    );
    assert!(!core.step());
    channels
        .inbox
        .push(InboxItem::Snapshot(snapshot_with(1, true)))
        .expect("fits");
    assert!(!core.step());
    channels
        .snap_outbox
        .put(TaggedBatch::new(1, vec![dummy_snap()]))
        .expect("occupy");
    assert!(crate::snapkey::sys::test_push_queued(dummy_snap()));
    // Occupied: the queued intent waits in the real queue.
    assert!(!core.step());
    assert!(core.pending_snap.is_none());
    channels.snap_outbox.take().expect("release");
    assert!(!core.step());
    let batch = channels.snap_outbox.take().expect("offered");
    assert_eq!(batch.generation, 1);
    assert_eq!(batch.items.len(), 1);
    // Parked batches keep their drain-time generation on retry.
    core.pending_snap = Some(TaggedBatch::new(1, Vec::new()));
    channels
        .snap_outbox
        .put(TaggedBatch::new(1, Vec::new()))
        .expect("occupy");
    assert!(!core.step());
    assert!(core.pending_snap.is_some());
    channels.snap_outbox.take().expect("release");
    assert!(!core.step());
    assert!(core.pending_snap.is_none());
    let batch = channels.snap_outbox.take().expect("offered");
    assert_eq!(batch.generation, 1);
    crate::snapkey::sys::test_clear_state();
}

#[test]
fn stop_unhook_failure_retries_bounded_then_reports_unclean() {
    // Permanent unhook failure: bounded creator-side retry, then an
    // unclean terminal report (never claims clean, never hangs).
    let (_latch_guard, channels, signals) = test_channels();
    let backend = super::super::FakeBackend::new(vec![true], true);
    let mut core = PumpCore::new(
        backend,
        Arc::clone(&channels),
        Arc::clone(&signals),
        KeyboardConfig {
            takeover: true,
            allow_win_l: false,
        },
    );
    assert!(!core.step());
    channels
        .stop_flag
        .store(true, std::sync::atomic::Ordering::SeqCst);
    core.backend.unhook_script.clear();
    for _ in 0..4 {
        core.backend.unhook_script.push_back(false);
    }
    let report = core.shutdown();
    assert!(!report.clean && !report.unhook_ok);
}

/// Test-only owner handle over a fake pump thread: the thread runs
/// no hooks, installs nothing, and only returns a [`StopReport`]
/// (or blocks/panics as scripted), so stop-seam behavior is
/// exercised with zero native effects.
fn test_handle(thread: Option<std::thread::JoinHandle<StopReport>>) -> InputHandle {
    let (fail_tx, fail_rx) = sync_channel(16);
    let mut handle = InputHandle {
        channels: Arc::new(InputChannels::new()),
        signals: Arc::new(PumpSignals::new(fail_tx)),
        failures: fail_rx,
        lifecycle: PumpLifecycle::new(),
        thread,
        stop_report: None,
        keyboard_config: KeyboardConfig {
            takeover: true,
            allow_win_l: false,
        },
    };
    handle.lifecycle.start().expect("fresh handle starts");
    handle.request_stop().expect("stop requested");
    handle
}

#[test]
fn second_wait_returns_cached_report_without_panic() {
    // Terminal waits are idempotent: a second bounded wait returns
    // the stored report instead of joining a consumed handle.
    let _serial = crate::input_handoff::pump_slot_test_serial();
    let thread = std::thread::Builder::new()
        .name("fake-input-stop".to_owned())
        .spawn(|| StopReport {
            unhook_ok: true,
            clean: true,
        })
        .expect("fake thread spawns");
    let mut handle = test_handle(Some(thread));
    handle.signals.note_stopped(true);
    let first = handle.wait_stopped(Duration::from_secs(10));
    assert!(first.clean && first.unhook_ok);
    let second = handle.wait_stopped(Duration::from_secs(10));
    assert_eq!(second, first);
    crate::input_handoff::pump_slot_release();
}

#[test]
fn ack_with_stalled_thread_stays_bounded_then_completes() {
    // An ack published before the thread finishes must not block
    // the owner past the bound: the handle is retained and the
    // call reports unclean; a later wait still joins cleanly.
    let _serial = crate::input_handoff::pump_slot_test_serial();
    let (gate_tx, gate_rx) = std::sync::mpsc::channel::<()>();
    let thread = std::thread::Builder::new()
        .name("fake-input-stall".to_owned())
        .spawn(move || {
            let _ = gate_rx.recv();
            StopReport {
                unhook_ok: true,
                clean: true,
            }
        })
        .expect("fake thread spawns");
    let mut handle = test_handle(Some(thread));
    handle.signals.note_stopped(true);
    let started = Instant::now();
    let first = handle.wait_stopped(Duration::from_millis(100));
    let elapsed = started.elapsed();
    assert!(!first.clean, "stalled thread must not report clean");
    assert!(
        elapsed < Duration::from_secs(10),
        "stop wait stayed bounded, took {elapsed:?}"
    );
    assert!(
        handle.thread.is_some(),
        "stalled handle retained for a later wait"
    );
    drop(gate_tx);
    let second = handle.wait_stopped(Duration::from_secs(10));
    assert!(second.clean && second.unhook_ok);
    crate::input_handoff::pump_slot_release();
}

#[test]
fn join_panic_reports_unclean_not_clean() {
    // A thread that acks then panics must not report clean from
    // the ack alone: the failed join folds into the report.
    let _serial = crate::input_handoff::pump_slot_test_serial();
    let (fail_tx, fail_rx) = sync_channel(16);
    let signals = Arc::new(PumpSignals::new(fail_tx));
    let thread_signals = Arc::clone(&signals);
    let thread = std::thread::Builder::new()
        .name("fake-input-panic".to_owned())
        .spawn(move || -> StopReport {
            thread_signals.note_stopped(true);
            panic!("simulated pump panic");
        })
        .expect("fake thread spawns");
    let mut handle = InputHandle {
        channels: Arc::new(InputChannels::new()),
        signals,
        failures: fail_rx,
        lifecycle: PumpLifecycle::new(),
        thread: Some(thread),
        stop_report: None,
        keyboard_config: KeyboardConfig {
            takeover: true,
            allow_win_l: false,
        },
    };
    handle.lifecycle.start().expect("fresh handle starts");
    handle.request_stop().expect("stop requested");
    let report = handle.wait_stopped(Duration::from_secs(10));
    assert!(
        !report.clean,
        "panicked thread must not report clean, got {report:?}"
    );
    assert!(
        handle.lifecycle.state() == crate::input_handoff::PumpState::Stopping,
        "unclean stop retains Stopping, never frees the slot"
    );
    crate::input_handoff::pump_slot_release();
}

#[test]
fn failed_ack_retains_slot_and_refuses_overlap() {
    // A failed unhook ack reports unclean and keeps the process
    // slot, so no overlapping worker can start; a clean stop
    // releases it.
    let _serial = crate::input_handoff::pump_slot_test_serial();
    assert!(!crate::input_handoff::pump_slot_reserved());
    assert!(crate::input_handoff::pump_slot_try_reserve());
    let thread = std::thread::Builder::new()
        .name("fake-input-fail".to_owned())
        .spawn(|| StopReport {
            unhook_ok: false,
            clean: false,
        })
        .expect("fake thread spawns");
    let mut handle = test_handle(Some(thread));
    handle.signals.note_stopped(false);
    let report = handle.wait_stopped(Duration::from_secs(10));
    assert!(!report.clean && !report.unhook_ok);
    assert!(
        crate::input_handoff::pump_slot_reserved(),
        "unclean stop retains the slot"
    );
    assert!(
        !crate::input_handoff::pump_slot_try_reserve(),
        "no overlapping worker while retained"
    );
    crate::input_handoff::pump_slot_release();
    assert!(crate::input_handoff::pump_slot_try_reserve());
    let thread = std::thread::Builder::new()
        .name("fake-input-clean".to_owned())
        .spawn(|| StopReport {
            unhook_ok: true,
            clean: true,
        })
        .expect("fake thread spawns");
    let mut handle = test_handle(Some(thread));
    handle.signals.note_stopped(true);
    let report = handle.wait_stopped(Duration::from_secs(10));
    assert!(report.clean && report.unhook_ok);
    assert!(
        !crate::input_handoff::pump_slot_reserved(),
        "clean stop releases the slot"
    );
}

#[test]
fn missing_ack_with_failed_thread_reports_unclean() {
    // No ack, already-finished thread: the bounded wait joins and
    // folds the thread's own unhook failure, never claiming clean.
    let _serial = crate::input_handoff::pump_slot_test_serial();
    let thread = std::thread::Builder::new()
        .name("fake-input-noack".to_owned())
        .spawn(|| StopReport {
            unhook_ok: false,
            clean: false,
        })
        .expect("fake thread spawns");
    let mut handle = test_handle(Some(thread));
    let report = handle.wait_stopped(Duration::from_secs(10));
    assert!(!report.clean && !report.unhook_ok);
    crate::input_handoff::pump_slot_release();
}

#[test]
fn esc_clocks_are_process_singletons() {
    // No per-handle mismatch possible: callbacks and the owner share
    // these exact atomics for the process lifetime (monotonic, so
    // parallel tests can only advance them further).
    let before = global_esc_clock().load();
    global_esc_clock().bump();
    global_esc_clock().bump();
    assert!(global_esc_clock().load() >= before.wrapping_add(2));
    let _ = SnapClassify::new(KeyboardConfig::disabled());
}

fn wake_signaled(channels: &InputChannels) -> bool {
    let Some(handle) = channels.intent_wake() else {
        panic!("intent wake missing");
    };
    crate::ffi::event_signaled(handle)
}

fn dummy_snap() -> crate::snapkey::QueuedSnapEvent {
    use crate::snapkey::{QueuedIntent, QueuedSnapEvent, SnapEdge, SnapOp};
    use tiler_core::directional::Direction;
    QueuedSnapEvent::Intent(QueuedIntent {
        op: SnapOp::Focus,
        direction: Direction::Left,
        edge: SnapEdge::Down,
        origin: None,
        consumed: true,
        announce: true,
        stamp: crate::snapkey::PressStamp::default(),
        tick: Instant::now(),
    })
}

fn installed_core(
    channels: &Arc<InputChannels>,
    signals: &Arc<PumpSignals>,
) -> PumpCore<super::super::FakeBackend> {
    let backend = super::super::FakeBackend::new(vec![true], true);
    let mut core = PumpCore::new(
        backend,
        Arc::clone(channels),
        Arc::clone(signals),
        KeyboardConfig {
            takeover: true,
            allow_win_l: false,
        },
    );
    assert!(!core.step());
    assert!(core.keyboard_hook.is_some());
    assert!(!wake_signaled(channels));
    core
}

#[test]
fn intent_wake_created_nonsignaled() {
    // Lifecycle happy path: fresh channels carry a non-signaled
    // auto-reset wake (no spurious owner wake).
    let (_latch_guard, channels, _signals) = test_channels();
    assert!(channels.intent_wake().is_some());
    assert!(!wake_signaled(&channels));
}

#[test]
fn snap_offer_signals_single_publication() {
    // Publication: one accepted snap batch leaves one pending wake
    // for the owner wait; the first probe consumes it (auto-reset)
    // and the second finds nothing.
    crate::snapkey::sys::test_ensure_state(KeyboardConfig {
        takeover: true,
        allow_win_l: false,
    });
    let (_latch_guard, channels, signals) = test_channels();
    let mut core = installed_core(&channels, &signals);
    assert!(crate::snapkey::sys::test_push_queued(dummy_snap()));
    assert!(!core.step());
    assert!(channels.snap_outbox.occupied());
    assert!(wake_signaled(&channels));
    assert!(!wake_signaled(&channels));
    channels.snap_outbox.take().expect("batch");
    crate::snapkey::sys::test_clear_state();
}

#[test]
fn take_republish_interleaving_delivers_next_wake() {
    // Interleaving: offer/wake, consume wake, take batch, publish
    // another batch, and the next wake plus data arrive. A notify
    // landing after the take (owner already drained) is a harmless
    // extra wake: the following drain finds no data and the signal
    // does not stick.
    crate::snapkey::sys::test_ensure_state(KeyboardConfig {
        takeover: true,
        allow_win_l: false,
    });
    let (_latch_guard, channels, signals) = test_channels();
    let mut core = installed_core(&channels, &signals);
    assert!(crate::snapkey::sys::test_push_queued(dummy_snap()));
    assert!(!core.step());
    assert!(wake_signaled(&channels));
    assert_eq!(channels.snap_outbox.take().expect("batch").items.len(), 1);
    assert!(crate::snapkey::sys::test_push_queued(dummy_snap()));
    assert!(!core.step());
    assert!(wake_signaled(&channels));
    assert_eq!(channels.snap_outbox.take().expect("batch").items.len(), 1);
    // Take-before-notify: extra wake with empty outboxes drains to
    // nothing and leaves no stuck signal.
    channels.notify_intent();
    assert!(wake_signaled(&channels));
    assert!(channels.snap_outbox.take().is_none());
    assert!(!wake_signaled(&channels));
    crate::snapkey::sys::test_clear_state();
}

#[test]
fn occupied_snap_waits_without_wake_and_retry_signals() {
    // Occupied outboxes skip draining (items wait in the real queue,
    // no wake); the drain after release wakes, as does a parked
    // pending retry once space frees.
    crate::snapkey::sys::test_ensure_state(KeyboardConfig {
        takeover: true,
        allow_win_l: false,
    });
    let (_latch_guard, channels, signals) = test_channels();
    let mut core = installed_core(&channels, &signals);
    channels
        .snap_outbox
        .put(TaggedBatch::new(0, vec![dummy_snap()]))
        .expect("occupy");
    assert!(crate::snapkey::sys::test_push_queued(dummy_snap()));
    assert!(!core.step());
    assert!(!wake_signaled(&channels));
    let filler = channels.snap_outbox.take().expect("release");
    assert_eq!(filler.items.len(), 1);
    assert!(!core.step());
    assert!(channels.snap_outbox.occupied());
    assert!(wake_signaled(&channels));
    let batch = channels.snap_outbox.take().expect("batch");
    assert_eq!(batch.items.len(), 1);
    // Thread-local parked batch: refused retry stays silent, the
    // retry after release wakes.
    core.pending_snap = Some(TaggedBatch::new(1, vec![dummy_snap()]));
    channels
        .snap_outbox
        .put(TaggedBatch::new(1, vec![dummy_snap()]))
        .expect("occupy");
    assert!(!core.step());
    assert!(core.pending_snap.is_some());
    assert!(!wake_signaled(&channels));
    channels.snap_outbox.take().expect("release");
    assert!(!core.step());
    assert!(core.pending_snap.is_none());
    assert!(wake_signaled(&channels));
    channels.snap_outbox.take().expect("batch");
    crate::snapkey::sys::test_clear_state();
}

#[test]
fn chord_transition_signals_with_empty_batches_and_steady_stays_quiet() {
    // Modifier-only traffic queues no batch, yet a bare Win+Shift
    // transition must still wake the owner; steady levels must not. Drives
    // the real callback (no hooks, no `SendInput`: Win-up is never driven,
    // Shift carries no mask obligation) and asserts the wake arrives with
    // the outbox empty, so it is the transition-only path, not a batch.
    use windows_sys::Win32::UI::WindowsAndMessaging::LLKHF_UP;
    crate::snapkey::sys::test_ensure_state(KeyboardConfig {
        takeover: true,
        allow_win_l: false,
    });
    let (_latch_guard, channels, signals) = test_channels();
    let mut core = installed_core(&channels, &signals);
    assert_eq!(crate::snapkey::sys::chord_levels(), (false, false));
    crate::snapkey::sys::test_drive_llproc(crate::snapkey::VK_LWIN, 0, 0, 0);
    assert_eq!(crate::snapkey::sys::chord_levels(), (true, false));
    assert!(!core.step());
    // Win alone leaves the chord quiet: no batch, no transition wake.
    assert!(!wake_signaled(&channels));
    assert!(!channels.snap_outbox.occupied());
    crate::snapkey::sys::test_drive_llproc(crate::snapkey::VK_SHIFT, 0, 0, 0);
    assert_eq!(crate::snapkey::sys::chord_levels(), (true, true));
    assert!(!core.step());
    // Transition with empty outboxes: the wake is transition-only.
    assert!(wake_signaled(&channels));
    assert!(!wake_signaled(&channels));
    assert!(!channels.snap_outbox.occupied());
    // Steady hold: no repeated wake.
    assert!(!core.step());
    assert!(!wake_signaled(&channels));
    crate::snapkey::sys::test_drive_llproc(crate::snapkey::VK_SHIFT, 0, LLKHF_UP, 0);
    assert_eq!(crate::snapkey::sys::chord_levels(), (true, false));
    assert!(!core.step());
    assert!(wake_signaled(&channels));
    assert!(!wake_signaled(&channels));
    assert!(!channels.snap_outbox.occupied());
    crate::snapkey::sys::test_clear_state();
}

#[test]
fn esc_edge_signals_once_without_stealing_the_owner_latch() {
    // An Esc down queues no batch, yet it must wake the owner once so an
    // open gesture latches promptly; the pump consumes only its own
    // thread-local edge while the process-global latch stays set for the
    // owner drain, so a second step stays quiet. Serial guard: the global
    // edge assertions race concurrent pump `ClearEsc` applies and sibling
    // Esc tests.
    use std::sync::atomic::Ordering;
    let _guard = crate::input_handoff::fence_test_serial();
    crate::snapkey::sys::test_ensure_state(KeyboardConfig {
        takeover: true,
        allow_win_l: false,
    });
    let (_latch_guard, channels, signals) = test_channels();
    let mut core = installed_core(&channels, &signals);
    crate::snapkey::sys::test_drive_llproc(crate::snapkey::VK_ESCAPE, 1, 0, 0);
    assert!(!core.step());
    assert!(wake_signaled(&channels), "cancel edge wakes the owner");
    assert!(channels.snap_outbox.take().is_none());
    assert!(
        crate::input_handoff::global_esc_edge().load(Ordering::SeqCst),
        "owner latch survives the pump drain"
    );
    // Edge consumed pump-side: no repeated wake while the owner latch
    // pends its own drain.
    assert!(!core.step());
    assert!(!wake_signaled(&channels));
    assert!(
        crate::input_handoff::global_esc_edge().load(Ordering::SeqCst),
        "still latched for the owner"
    );
    // Owner-side consumption (as the tick drain does) quiets everything.
    crate::input_handoff::global_esc_edge().store(false, Ordering::SeqCst);
    crate::snapkey::sys::clear_esc_edge();
    assert!(!core.step());
    assert!(!wake_signaled(&channels));
    crate::snapkey::sys::test_clear_state();
}

#[test]
fn stalled_retry_wakes_once_on_capacity_freed() {
    // Refusal then drain: a full inbox refuses the owner's snapshot
    // (stalled retry, no owner wake pending), the pump's next successful
    // drain signals exactly one wake, and the freed capacity accepts the
    // retry with no unrelated event and no repeat signal. Serial
    // guard: the inbox holds `ClearEsc` (process-global edges) plus a
    // snapshot generation applied process-globally, racing fence/edge
    // tests.
    use std::sync::atomic::Ordering;
    let _guard = crate::input_handoff::fence_test_serial();
    crate::snapkey::sys::test_ensure_state(KeyboardConfig {
        takeover: true,
        allow_win_l: false,
    });
    let (_latch_guard, channels, signals) = test_channels();
    let mut core = installed_core(&channels, &signals);
    // Fill the inbox to its cap through the real bounded push.
    for _ in 0..crate::input_handoff::INBOX_CAP {
        let mut slot = None;
        assert!(
            channels
                .inbox
                .try_push(crate::input_handoff::InboxItem::ClearEsc, &mut slot)
        );
    }
    // Owner-side sender over the same inbox: the first snapshot buffers
    // and closes admission, the second refuses (mirrors the production
    // `offer_input_snapshot` refusal that arms `retry_gen`).
    let mut sender = crate::input_pump::InboxSender::new(Arc::clone(&channels.inbox));
    let snapshot = || crate::input_handoff::InboxItem::Snapshot(snapshot_with(1, true));
    assert!(sender.offer(snapshot()).is_ok(), "first buffers");
    assert!(
        sender.offer(snapshot()).is_err(),
        "second refuses while full"
    );
    assert!(sender.flush() > 0, "flush still outstanding");
    // Owner arms the stalled flag as `offer_input_snapshot` does.
    channels.inbox_stalled.store(true, Ordering::SeqCst);
    // Pump drains the full inbox: exactly one wake, no unrelated event.
    assert!(!core.step());
    assert!(wake_signaled(&channels), "capacity-freed wakes the retry");
    assert!(!wake_signaled(&channels), "bursts coalesce to one wake");
    // Freed capacity accepts the retry; the flag clears so the next
    // drain stays quiet.
    assert_eq!(sender.flush(), 0, "drain freed the inbox");
    assert!(sender.offer(snapshot()).is_ok(), "retry accepted");
    channels.inbox_stalled.store(false, Ordering::SeqCst);
    assert!(!core.step());
    assert!(!wake_signaled(&channels), "no repeat signal once clear");
    crate::snapkey::sys::test_clear_state();
}

#[test]
fn stalled_retry_survives_drain_between_refusal_and_flag_store() {
    // Exact lost-wake interleaving: the owner's offer refuses (inbox
    // full), then a pump drain lands BEFORE the owner stores the stalled
    // flag (room freed with no signal — the old loss). The owner then
    // settles the flag and nudges the pump in production order
    // (`offer_input_snapshot`: store, then `notify_work` on refusal), and
    // the nudged step must still wake the retry with no unrelated event.
    // Serial guard: the inbox holds `ClearEsc` plus a snapshot
    // generation applied process-globally (and the retry step applies
    // it), racing fence/edge tests.
    use std::sync::atomic::Ordering;
    let _guard = crate::input_handoff::fence_test_serial();
    crate::snapkey::sys::test_ensure_state(KeyboardConfig {
        takeover: true,
        allow_win_l: false,
    });
    let (_latch_guard, channels, signals) = test_channels();
    let mut core = installed_core(&channels, &signals);
    for _ in 0..crate::input_handoff::INBOX_CAP {
        let mut slot = None;
        assert!(
            channels
                .inbox
                .try_push(crate::input_handoff::InboxItem::ClearEsc, &mut slot)
        );
    }
    let mut sender = crate::input_pump::InboxSender::new(Arc::clone(&channels.inbox));
    let snapshot = || crate::input_handoff::InboxItem::Snapshot(snapshot_with(1, true));
    assert!(sender.offer(snapshot()).is_ok(), "first buffers");
    assert!(
        sender.offer(snapshot()).is_err(),
        "second refuses while full"
    );
    // Adversarial drain between refusal and flag establishment: empties
    // the inbox with no signal, since the flag is not yet set.
    let drained = channels.inbox.try_drain().expect("drain succeeds");
    assert!(!drained.is_empty(), "drain actually freed room");
    assert!(!wake_signaled(&channels), "pre-flag drain signals nothing");
    // Owner resumes in production order: settle the flag, then nudge.
    channels.inbox_stalled.store(true, Ordering::SeqCst);
    channels.notify_work();
    // Nudged pump step: the drain succeeds (empty but successful) and
    // observes the armed flag, so exactly one wake follows.
    assert!(!core.step());
    assert!(wake_signaled(&channels), "nudged drain recovers the retry");
    assert!(!wake_signaled(&channels), "bursts coalesce to one wake");
    // Retry accepted on the freed capacity; quiet after.
    assert_eq!(sender.flush(), 0, "retry flushes into freed room");
    assert!(sender.offer(snapshot()).is_ok(), "retry accepted");
    channels.inbox_stalled.store(false, Ordering::SeqCst);
    assert!(!core.step());
    assert!(!wake_signaled(&channels), "no repeat signal once clear");
    crate::snapkey::sys::test_clear_state();
}

fn work_signaled(channels: &InputChannels) -> bool {
    let Some(handle) = channels.work_wake() else {
        panic!("work wake missing");
    };
    crate::ffi::event_signaled(handle)
}

#[test]
fn work_wake_created_nonsignaled() {
    // Owner-to-input direction: fresh channels carry a non-signaled
    // auto-reset work wake (no spurious pump wake).
    let (_latch_guard, channels, _signals) = test_channels();
    assert!(channels.work_wake().is_some());
    assert!(!work_signaled(&channels));
}

#[test]
fn wait_reason_splits_work_message_and_retry_timeout() {
    // Native return-code split (no desktop): work wake, queued
    // messages, and the genuine deadline (`WAIT_TIMEOUT` 258) map
    // distinctly; `WAIT_FAILED` and any unrecognized code count as
    // `Failed`, never merged into timeout.
    use super::super::{InputWaitReason, classify_input_wait};
    assert_eq!(classify_input_wait(0, true), InputWaitReason::Work);
    assert_eq!(classify_input_wait(1, true), InputWaitReason::Message);
    assert_eq!(classify_input_wait(258, true), InputWaitReason::Timeout);
    assert_eq!(classify_input_wait(0, false), InputWaitReason::Message);
    assert_eq!(classify_input_wait(258, false), InputWaitReason::Timeout);
    assert_eq!(
        classify_input_wait(0xFFFF_FFFF, true),
        InputWaitReason::Failed
    );
    assert_eq!(
        classify_input_wait(0xFFFF_FFFF, false),
        InputWaitReason::Failed
    );
    assert_eq!(classify_input_wait(7, true), InputWaitReason::Failed);
}

#[test]
fn step_counts_native_waits_by_reason_with_turns_equal() {
    // Wait-return evidence through the production step: scripted
    // work/message/timeout/failed returns accumulate by reason and the
    // completed-turn count stays equal (no stop short-circuit here).
    // Timeout holds the genuine deadline only; failures stay separate.
    use super::super::InputWaitReason;
    let (_latch_guard, channels, signals) = test_channels();
    let mut core = installed_core(&channels, &signals);
    let base_turns = channels.diag.snapshot().turns;
    core.backend.wait_script.push_back(InputWaitReason::Work);
    core.backend.wait_script.push_back(InputWaitReason::Message);
    core.backend.wait_script.push_back(InputWaitReason::Timeout);
    core.backend.wait_script.push_back(InputWaitReason::Failed);
    assert!(!core.step());
    assert!(!core.step());
    assert!(!core.step());
    assert!(!core.step());
    let diag = channels.diag.snapshot();
    assert_eq!(diag.turns, base_turns + 4);
    assert_eq!(diag.waits, base_turns + 4);
    assert_eq!(diag.wait_work, 1);
    assert_eq!(diag.wait_msg, 1);
    // installed_core's setup turn plus the four scripted turns: the
    // setup wait defaults to timeout.
    assert_eq!(diag.wait_timeout, base_turns + 1);
    assert_eq!(diag.wait_failed, 1);
}

#[test]
fn next_timer_idles_without_deadline_and_retries_on_deadline() {
    // Deadline evidence through the production step: fully installed
    // idles with `u32::MAX` (INFINITE); a failed install schedules
    // its backoff as the wait deadline; recovery idles again.
    let (_latch_guard, channels, signals) = test_channels();
    let backend = super::super::FakeBackend::new(vec![false], true);
    let mut core = PumpCore::new(
        backend,
        Arc::clone(&channels),
        Arc::clone(&signals),
        KeyboardConfig {
            takeover: true,
            allow_win_l: false,
        },
    );
    assert!(!core.step());
    assert!(core.keyboard_hook.is_none());
    let due = core.next_timer().expect("keyboard retry pending");
    let secs = due.saturating_duration_since(Instant::now()).as_secs();
    assert!(
        (9..=10).contains(&secs),
        "keyboard backoff is 10s after the first failure, got {secs}s"
    );
    let waited = core
        .backend
        .pump_timeouts
        .last()
        .copied()
        .expect("wait recorded");
    assert!(
        (9900..=10000).contains(&waited),
        "wait matches the retry deadline, got {waited}ms"
    );
    // Recovery installs and the pump idles with no deadline.
    core.keyboard_retry_at = Some(Instant::now());
    core.backend.keyboard_script.push_back(true);
    assert!(!core.step());
    assert!(core.keyboard_hook.is_some());
    assert_eq!(core.next_timer(), None);
    assert_eq!(
        core.backend.pump_timeouts.last().copied(),
        Some(u32::MAX),
        "fully idle waits indefinitely"
    );
    crate::snapkey::sys::test_clear_state();
}

#[test]
fn publish_after_wait_race_applies_without_loss() {
    // Publish-after-wait race: a work signal offered before the pump
    // wait stays pending (auto-reset), so the inbox control the owner
    // just published is never lost behind an idle wait.
    let _guard = crate::input_handoff::fence_test_serial();
    crate::snapkey::sys::test_ensure_state(KeyboardConfig {
        takeover: true,
        allow_win_l: false,
    });
    let (_latch_guard, channels, signals) = test_channels();
    let mut core = installed_core(&channels, &signals);
    channels.inbox.push(InboxItem::ClearEsc).expect("fits");
    channels.notify_work();
    assert!(work_signaled(&channels), "publish wakes the idle pump");
    assert!(!core.step());
    assert!(channels.inbox.is_empty(), "published control applied");
    crate::snapkey::sys::test_clear_state();
}

#[test]
fn drain_wakes_parked_retry_after_backpressure() {
    // Saturation/backpressure: an occupied outbox parks the retry
    // silently; the owner drain wakes the pump so the retained event
    // does not strand behind an idle wait.
    crate::snapkey::sys::test_ensure_state(KeyboardConfig {
        takeover: true,
        allow_win_l: false,
    });
    let (_latch_guard, channels, signals) = test_channels();
    let mut core = installed_core(&channels, &signals);
    channels
        .snap_outbox
        .put(TaggedBatch::new(0, vec![dummy_snap()]))
        .expect("occupy");
    assert!(crate::snapkey::sys::test_push_queued(dummy_snap()));
    assert!(!core.step());
    assert!(!work_signaled(&channels), "no spurious wake while stalled");
    channels.snap_outbox.take().expect("owner drain");
    channels.notify_work();
    assert!(work_signaled(&channels), "drain wakes the pump");
    assert!(!core.step());
    assert!(channels.snap_outbox.occupied());
    channels.snap_outbox.take().expect("batch");
    crate::snapkey::sys::test_clear_state();
}

#[test]
fn stop_wakes_idle_pump() {
    // Stop path: the flag plus the work signal (what `request_stop`
    // publishes) makes the next turn report stop promptly.
    let (_latch_guard, channels, signals) = test_channels();
    let mut core = installed_core(&channels, &signals);
    assert_eq!(core.next_timer(), None, "installed pump idles");
    channels
        .stop_flag
        .store(true, std::sync::atomic::Ordering::SeqCst);
    channels.notify_work();
    assert!(work_signaled(&channels), "stop wakes the idle pump");
    assert!(core.step(), "stop reports promptly");
}

#[test]
fn pre_wait_callback_work_transfers_before_blocking() {
    // S1: callbacks delivered during the pre-wait drain queue
    // classifier work; the pre-wait transfer must offer it before
    // the wait blocks, or the final callback strands behind an idle
    // wait with nothing left to wake the pump. The fake asserts the
    // queues are empty at wait time, so the old drain-before-INFINITE
    // ordering fails loudly here with no external wake.
    crate::snapkey::sys::test_ensure_state(KeyboardConfig {
        takeover: true,
        allow_win_l: false,
    });
    let (_latch_guard, channels, signals) = test_channels();
    let mut core = installed_core(&channels, &signals);
    core.backend.assert_transferred_before_wait = true;
    core.backend.snap_on_drain.push(dummy_snap());
    assert!(!core.step());
    assert!(channels.snap_outbox.occupied());
    assert_eq!(
        core.backend.pump_timeouts.last().copied(),
        Some(u32::MAX),
        "installed pump still idles after transferring"
    );
    channels.snap_outbox.take().expect("batch");
    crate::snapkey::sys::test_clear_state();
}

#[test]
fn inbox_contention_arms_bounded_retry_without_loss() {
    // S2: inbox `try_drain` WouldBlock (owner mid-offer) arms one
    // short retry instead of stranding; the control applies on the
    // next turn once released. Bounded queues preserved throughout.
    let _guard = crate::input_handoff::fence_test_serial();
    crate::snapkey::sys::test_ensure_state(KeyboardConfig {
        takeover: true,
        allow_win_l: false,
    });
    let (_latch_guard, channels, signals) = test_channels();
    let mut core = installed_core(&channels, &signals);
    channels.inbox.push(InboxItem::ClearEsc).expect("fits");
    {
        let _held = channels.inbox.test_lock_held();
        assert!(channels.inbox.try_drain().is_none());
        assert!(!core.step());
        let due = core.next_timer().expect("contention retry armed");
        assert!(
            due.saturating_duration_since(Instant::now())
                <= super::super::CONTENTION_RETRY + Duration::from_millis(50),
            "retry is bounded and short, got {due:?}"
        );
        let waited = core
            .backend
            .pump_timeouts
            .last()
            .copied()
            .expect("wait recorded");
        assert!(
            waited <= super::super::CONTENTION_RETRY.as_millis() as u32,
            "wait matches the contention retry, got {waited}ms"
        );
    }
    assert!(!core.step());
    assert!(channels.inbox.is_empty(), "control applied, never lost");
    assert_eq!(core.next_timer(), None, "clean turn clears the retry");
    crate::snapkey::sys::test_clear_state();
}

#[test]
fn outbox_contention_parks_and_retries_without_loss() {
    // S2: outbox `try_occupied` WouldBlock on a free outbox (owner
    // mid-take) skips the drain but arms the retry; queued records
    // wait in the real queue under their own bound and offer next
    // turn. A parked pending batch under contention re-parks and
    // then offers; terminals never strand.
    crate::snapkey::sys::test_ensure_state(KeyboardConfig {
        takeover: true,
        allow_win_l: false,
    });
    let (_latch_guard, channels, signals) = test_channels();
    let mut core = installed_core(&channels, &signals);
    assert!(crate::snapkey::sys::test_push_queued(dummy_snap()));
    channels.snap_outbox.test_with_lock_held(|| {
        assert!(!core.step());
    });
    assert!(
        core.pending_snap.is_none(),
        "nothing drained, nothing parked"
    );
    assert!(
        core.next_timer().is_some(),
        "unknown occupancy arms the retry"
    );
    assert!(!core.step());
    assert!(channels.snap_outbox.occupied(), "retained event offered");
    // Parked pending under contention: re-parks, then offers.
    core.pending_snap = Some(TaggedBatch::new(1, vec![dummy_snap()]));
    channels.snap_outbox.test_with_lock_held(|| {
        assert!(!core.step());
    });
    assert!(core.pending_snap.is_some(), "contended retry re-parks");
    assert!(core.next_timer().is_some());
    channels.snap_outbox.take().expect("owner drain");
    assert!(!core.step());
    assert!(core.pending_snap.is_none(), "parked batch offered");
    assert_eq!(core.next_timer(), None, "clean turn clears the retry");
    channels.snap_outbox.take().expect("batch");
    crate::snapkey::sys::test_clear_state();
}
