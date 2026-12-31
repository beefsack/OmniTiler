#![forbid(unsafe_code)]
//! Event-driven owner-wait regressions: deadline selection, directory-watch
//! rearm ordering, ledger name-only vs settings full-mask scoping,
//! extra-handle wakes, atomic request publishing, and async completion
//! signals.
//!
//! All hermetic: own temp directories and handles only, no live tiler run,
//! no desktop mutation (icon lookups use HWND 0, which refuses before any
//! native call).

use super::dir_watch::DirWatch;
use super::observe::pump_wait_with_intent;
use super::run_loop_wait::{
    EdgeDrain, OWNER_WAIT_SOURCE_ORDER, OwnerDeadlines, OwnerTimeout, OwnerWaitDiag,
    OwnerWaitSource, log_wake_attribution, loop_exit_cause, owner_deadline_source, owner_deadlines,
    suppress_wake_detail,
};
use super::{OwnerWaitCounts, WaitWake, pump_waits_line};

fn diag(
    source: OwnerWaitSource,
    requested_ms: u32,
    elapsed_ms: u64,
    already_due: bool,
) -> OwnerWaitDiag {
    OwnerWaitDiag {
        staged: source == OwnerWaitSource::Staged,
        staged_source: None,
        source,
        requested_ms,
        elapsed_ms,
        already_due,
    }
}
use std::time::{Duration, Instant};

fn idle_deadlines() -> OwnerDeadlines {
    OwnerDeadlines {
        restore_until: None,
        pending_until: None,
        pager_maintenance_at: None,
        pager_retry_at: None,
        pager_icon_retry_at: None,
        hint_retry_at: None,
        hint_observe_backoff_until: None,
        gaming_due_at: None,
        monitor_due_at: None,
        run_end: None,
        raw_retry_at: None,
        degraded_poll: false,
    }
}

#[test]
fn healthy_idle_selects_infinite() {
    // No armed retry, no restore, unbounded run:
    // the wait blocks (Win32 INFINITE), replacing the old 100ms poll.
    let now = Instant::now();
    assert_eq!(
        owner_deadline_source(now, &idle_deadlines()).requested_ms,
        u32::MAX
    );
}

#[test]
fn loop_exit_names_its_initiator() {
    // The single `loop-exit` cause matches the loop-head order: an
    // exact-owner stop file wins over a tray Stop pick, which wins over
    // a latched terminal stop (session end / quit / console), which wins
    // over bounded-run expiry; healthy idle reports no exit.
    assert_eq!(loop_exit_cause(false, false, None, false), None);
    assert_eq!(loop_exit_cause(true, false, None, false), Some("stop-file"));
    assert_eq!(loop_exit_cause(false, true, None, false), Some("tray-stop"));
    assert_eq!(loop_exit_cause(false, false, None, true), Some("deadline"));
    assert_eq!(
        loop_exit_cause(false, false, Some("session-end"), false),
        Some("session-end")
    );
    assert_eq!(
        loop_exit_cause(false, false, Some("console-control"), false),
        Some("console-control")
    );
    assert_eq!(
        loop_exit_cause(false, false, Some("quit"), false),
        Some("quit")
    );
    assert_eq!(
        loop_exit_cause(true, true, Some("session-end"), true),
        Some("stop-file")
    );
    assert_eq!(
        loop_exit_cause(false, true, Some("session-end"), true),
        Some("tray-stop")
    );
    assert_eq!(
        loop_exit_cause(false, false, Some("session-end"), true),
        Some("session-end")
    );
}

#[test]
fn each_armed_deadline_bounds_the_wait() {
    // Every retained period arms the wait with its own specific reason;
    // nothing falls back to an arbitrary poll.
    let now = Instant::now();
    let mut deadlines = idle_deadlines();
    deadlines.restore_until = Some(now + Duration::from_millis(2000));
    let timeout = owner_deadline_source(now, &deadlines).requested_ms;
    assert!((1900..=2000).contains(&timeout), "{timeout}");
    // Absent hide-ack bound: the pending gesture finish wakes its service
    // turn at the deadline instead of stranding (the timeout path still
    // refuses with no drop; see the pending-drop timeout test).
    let mut deadlines = idle_deadlines();
    deadlines.pending_until = Some(now + Duration::from_millis(500));
    let timeout = owner_deadline_source(now, &deadlines).requested_ms;
    assert!((400..=500).contains(&timeout), "{timeout}");
    // Visible-pager maintenance bound: creation retry and topmost
    // recovery share one deadline while strips show, without polling
    // while hidden.
    let mut deadlines = idle_deadlines();
    deadlines.pager_maintenance_at = Some(now + Duration::from_secs(2));
    assert!((1900..=2000).contains(&owner_deadline_source(now, &deadlines).requested_ms));
    let mut deadlines = idle_deadlines();
    deadlines.pager_retry_at = Some(now + Duration::from_secs(5));
    assert!((4900..=5000).contains(&owner_deadline_source(now, &deadlines).requested_ms));
    let mut deadlines = idle_deadlines();
    deadlines.pager_icon_retry_at = Some(now + Duration::from_secs(5));
    assert!((4900..=5000).contains(&owner_deadline_source(now, &deadlines).requested_ms));
    let mut deadlines = idle_deadlines();
    deadlines.gaming_due_at = Some(now + Duration::from_secs(300));
    let timeout = owner_deadline_source(now, &deadlines).requested_ms;
    assert!(timeout > 299_000 && timeout <= 300_000, "{timeout}");
    let mut deadlines = idle_deadlines();
    deadlines.monitor_due_at = Some(now + Duration::from_secs(2));
    assert!((1900..=2000).contains(&owner_deadline_source(now, &deadlines).requested_ms));
    let mut deadlines = idle_deadlines();
    deadlines.run_end = Some(now + Duration::from_secs(7));
    assert!((6900..=7000).contains(&owner_deadline_source(now, &deadlines).requested_ms));
}

#[test]
fn deadline_selects_the_minimum_and_caps_degraded_poll() {
    // Minimum wins across armed inputs; the degraded watch fallback caps
    // (never extends) the wait.
    let now = Instant::now();
    let mut deadlines = idle_deadlines();
    deadlines.restore_until = Some(now + Duration::from_millis(2000));
    deadlines.run_end = Some(now + Duration::from_millis(500));
    let timeout = owner_deadline_source(now, &deadlines).requested_ms;
    assert!((400..=500).contains(&timeout), "{timeout}");
    // The pending-finish bound wins over later armed inputs.
    let mut deadlines = idle_deadlines();
    deadlines.pending_until = Some(now + Duration::from_millis(250));
    deadlines.run_end = Some(now + Duration::from_secs(5));
    deadlines.pager_maintenance_at = Some(now + Duration::from_secs(2));
    let timeout = owner_deadline_source(now, &deadlines).requested_ms;
    assert!((150..=250).contains(&timeout), "{timeout}");
    // Past-due deadlines expire immediately (zero), never negative wrap.
    let mut deadlines = idle_deadlines();
    deadlines.restore_until = Some(now - Duration::from_secs(1));
    assert_eq!(owner_deadline_source(now, &deadlines).requested_ms, 0);
    // Degraded poll bounds an otherwise infinite wait...
    let mut deadlines = idle_deadlines();
    deadlines.degraded_poll = true;
    assert_eq!(
        owner_deadline_source(now, &deadlines).requested_ms,
        super::run_loop_wait::DEGRADED_POLL_MS as u32
    );
    // ...and caps (never extends) an earlier armed deadline.
    let mut deadlines = idle_deadlines();
    deadlines.restore_until = Some(now + Duration::from_millis(2000));
    deadlines.degraded_poll = true;
    assert_eq!(
        owner_deadline_source(now, &deadlines).requested_ms,
        super::run_loop_wait::DEGRADED_POLL_MS as u32
    );
}

fn unique_temp_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "tiler-owner-wait-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");
    dir
}

fn write_file(dir: &std::path::Path, name: &str, body: &str) {
    std::fs::write(dir.join(name), body).expect("write temp file");
}

/// Append-only write mirroring `log_json_at` (open-append-write per line).
fn append_file(dir: &std::path::Path, name: &str, body: &str) {
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join(name))
        .expect("open temp file for append");
    writeln!(file, "{body}").expect("append temp file");
}

/// Settle a watch to quiet: repeated rearm plus a short sleep absorbs the
/// trailing change records one file write can generate (create, size,
/// last-write arrive separately). Returns true once the handle reads
/// clear. A genuinely stuck (always-signaled) handle never settles here.
fn settle_watch(watch: &DirWatch) -> bool {
    for _ in 0..200 {
        if !watch.rearm() {
            return false;
        }
        if !watch.pending() {
            // One more beat: a record landing right after the probe must
            // re-signal instead of hiding.
            std::thread::sleep(Duration::from_millis(10));
            if !watch.pending() {
                return true;
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    false
}

#[test]
fn dir_write_signals_and_settles_to_quiet() {
    // Basic contract: a file create signals the name-only ledger watch;
    // after the turn's rearm the handle settles back to quiet (no spin),
    // ready for the next change.
    let dir = unique_temp_dir("signal");
    let watch = DirWatch::watched_names(&dir).expect("watch temp dir");
    assert!(!watch.pending());
    write_file(&dir, "stop.request", "hello");
    assert!(watch.pending(), "write signals the watch");
    assert!(settle_watch(&watch), "watch settles to quiet after rearm");
    assert!(!watch.pending(), "no spin once settled");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn rearm_before_inspect_keeps_concurrent_writes() {
    // The race-safe ordering: rearm first, then inspect; a write landing
    // between the rearm and the inspection re-signals and is observed by
    // the next wait instead of being lost. (The losing order, inspect
    // then rearm, would drop exactly this write.)
    let dir = unique_temp_dir("race");
    let watch = DirWatch::watched(&dir).expect("watch temp dir");
    write_file(&dir, "workspace.request", "first");
    assert!(watch.pending());
    // Turn processing: rearm BEFORE inspection.
    assert!(watch.rearm());
    // Concurrent write lands between the rearm and the inspection.
    write_file(&dir, "workspace.request", "second");
    // Inspection still sees the latest content...
    let seen = std::fs::read_to_string(dir.join("workspace.request")).expect("read");
    assert_eq!(seen, "second");
    // ...and the concurrent write re-signaled, so the next wait returns
    // immediately instead of losing it.
    assert!(watch.pending(), "concurrent write survives the rearm");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn burst_coalesces_and_own_delete_recovers_without_spin() {
    // A burst of writes coalesces to pending signals (consume-once
    // inspection still sees the latest), and the owner's own consume
    // delete re-signals, then settles back to quiet after its spare
    // turns: delayed records, never a spin. Runs under the name-only
    // ledger mask: the burst's creates plus the consume delete are name
    // events, so coalescing holds where the owner actually watches.
    let dir = unique_temp_dir("burst");
    let watch = DirWatch::watched_names(&dir).expect("watch temp dir");
    for index in 0..8 {
        write_file(&dir, "settings.json", &format!("{{\"revision\":{index}}}"));
    }
    assert!(watch.pending(), "burst signals");
    assert!(watch.rearm());
    let seen = std::fs::read_to_string(dir.join("settings.json")).expect("read");
    assert!(seen.contains("\"revision\":7"), "latest wins, {seen}");
    // Own consume-before-dispatch delete: signals, then settles quiet.
    std::fs::remove_file(dir.join("settings.json")).expect("own delete");
    assert!(watch.pending(), "own delete signals");
    assert!(
        settle_watch(&watch),
        "watch settles quiet after the spare turns"
    );
    assert!(!watch.pending(), "no spin once settled");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn missing_directory_reports_none_for_degraded_poll() {
    // No wedge, no spin: an unwatched directory reports `None` and the
    // caller degrades to the bounded poll with a reason.
    let missing = std::env::temp_dir().join(format!(
        "tiler-owner-wait-absent-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    assert!(!missing.exists());
    assert!(DirWatch::watched(&missing).is_none());
    assert!(DirWatch::watched_names(&missing).is_none());
}

fn wake_signaled(handle: &std::os::windows::io::OwnedHandle) -> bool {
    crate::ffi::event_signaled(handle)
}

fn auto_event() -> std::os::windows::io::OwnedHandle {
    crate::ffi::create_auto_reset_event().expect("event created")
}

#[test]
fn extra_notify_handle_wakes_and_consumes_without_touching_peers() {
    // Pre-wait signal (offered before the wait) returns immediately with
    // the notify reason and a full turn; bursts coalesce to one wake and
    // the peer wakes stay pending.
    use std::os::windows::io::{AsHandle as _, AsRawHandle as _};
    let intent = auto_event();
    let ack = auto_event();
    let notify = auto_event();
    crate::ffi::signal_event(&notify);
    let raw = notify.as_handle().as_raw_handle();
    let woke = pump_wait_with_intent(0, Some(&intent), Some(&ack), std::slice::from_ref(&raw));
    assert!(woke.notify, "extra handle reports notify");
    assert!(woke.full_turn(), "notify always takes a full turn");
    assert!(!woke.input && !woke.ack, "no reason confusion");
    assert!(!wake_signaled(&notify), "auto-reset consumes the notify");
    assert!(!wake_signaled(&intent), "peer intent untouched");
    assert!(!wake_signaled(&ack), "peer ack untouched");
    // Quiet extras: no notify reason (genuine timeout, ambient message,
    // or the pre-existing failed fallback, as on a quiet desktop).
    let woke = pump_wait_with_intent(0, Some(&intent), Some(&ack), std::slice::from_ref(&raw));
    assert!(!woke.notify);
    assert!(woke.timeout || woke.message || woke.failed);
}

#[test]
fn dir_watch_drives_the_extra_handle_end_to_end() {
    // The name-only ledger watch handle plugs into the wait set: a file
    // write offered before the wait returns immediately with notify (the
    // stop / request wake path).
    let dir = unique_temp_dir("waitset");
    let watch = DirWatch::watched_names(&dir).expect("watch temp dir");
    // Borrow the raw notification handle without taking ownership: the
    // watch keeps arming it while the wait only observes.
    let raw = watch.raw() as _;
    write_file(&dir, crate::lifecycle::STOP_REQUEST_FILE, "stop");
    let woke = pump_wait_with_intent(0, None, None, std::slice::from_ref(&raw));
    assert!(woke.notify, "stop-file write wakes the wait set");
    assert!(woke.full_turn());
    assert!(watch.rearm());
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn icon_service_completion_handle_signals_on_result() {
    // HWND 0 refuses before any native call (hermetic, no desktop
    // effects): the finished lookup still signals completion so results
    // never strand behind an idle wait.
    let service = crate::pager_icons_sys::PagerIconService::try_new().expect("icon worker spawns");
    let handle = service.completion_handle().expect("completion event");
    let signaled = || crate::ffi::event_signaled(handle);
    assert!(!signaled(), "no spurious completion wake");
    service.request(vec![crate::native_guards::WindowKey {
        hwnd: 0,
        pid: 0,
        creation: "test-none".to_owned(),
    }]);
    let start = Instant::now();
    let mut drained = 0;
    let mut saw_signal = false;
    while drained == 0 && start.elapsed() < Duration::from_secs(10) {
        if signaled() {
            saw_signal = true;
        }
        drained = service.drain().len();
        if drained == 0 {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    assert_eq!(drained, 1, "refused lookup still completes");
    // The signal may have landed between the last probe and the drain
    // (auto-reset holds it until observed): one final probe closes that.
    saw_signal |= signaled();
    assert!(saw_signal, "completion signaled the owner wait");
}

fn wait_monitor_idle(monitor: &crate::gaming::GamingMonitor) {
    let start = Instant::now();
    while monitor.in_flight() {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "worker pass did not finish"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn gaming_completion_survives_owner_teardown() {
    // The detached worker may complete after owner teardown: the hint
    // closure owns a shared event clone, so the handle stays valid until
    // the last clone drops (never a use-after-close on a reused HANDLE),
    // and detaching first keeps a delayed pass safe and quiet.
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    let entered = Arc::new(AtomicBool::new(false));
    let release = Arc::new(AtomicBool::new(false));
    let probe: crate::gaming::ProbeFn = Arc::new({
        let entered = Arc::clone(&entered);
        let release = Arc::clone(&release);
        move || {
            entered.store(true, Ordering::SeqCst);
            while !release.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(1));
            }
            crate::gaming::GamingSnapshot::unknown()
        }
    });
    let monitor = crate::gaming::GamingMonitor::new(probe);
    let event = Arc::new(auto_event());
    let observer = Arc::clone(&event);
    let owned = Arc::clone(&event);
    monitor.set_completion_notify(Some(Arc::new(move || {
        crate::ffi::signal_event(&owned);
    })));
    // Owner teardown drops its clone while the pass is still blocked.
    drop(event);
    monitor.request_refresh(crate::gaming::RefreshReason::Startup);
    let start = Instant::now();
    while !entered.load(Ordering::SeqCst) {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "pass never started"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
    release.store(true, Ordering::SeqCst);
    wait_monitor_idle(&monitor);
    // The worker-held clone signaled a live handle: exactly the
    // use-after-teardown path that a raw captured HANDLE would break.
    let signaled = crate::ffi::event_signaled(&observer);
    assert!(signaled, "delayed completion signals a live handle");
    assert_eq!(monitor.drain_logs().len(), 2);
    // Detach then run again: safe, quiet, still completes.
    monitor.set_completion_notify(None);
    monitor.request_refresh(crate::gaming::RefreshReason::Recheck);
    wait_monitor_idle(&monitor);
    assert_eq!(monitor.drain_logs().len(), 2);
}

#[test]
fn trace_throttle_never_arms_the_wait() {
    // Diagnostics must not wake the owner: `OwnerDeadlines` carries no
    // trace member at all (compile-enforced by construction above), so
    // even a long-overdue reporting throttle still selects INFINITE here.
    // The throttle lives only as elapsed time on naturally occurring
    // turns plus one final read-only flush at loop exit.
    let now = Instant::now();
    assert_eq!(
        owner_deadline_source(now, &idle_deadlines()).requested_ms,
        u32::MAX
    );
    // Every other retained deadline still bounds the wait on its own, so
    // removing the trace member took nothing else with it.
    let mut deadlines = idle_deadlines();
    deadlines.run_end = Some(now + Duration::from_secs(7));
    assert!((6900..=7000).contains(&owner_deadline_source(now, &deadlines).requested_ms));
}

#[test]
fn pump_waits_line_carries_the_full_split_without_a_monitor_check() {
    // The report builder takes no monitor input at all: periodic lines
    // ride whatever natural turn is due, and the final flush needs no
    // monitor event. Owner notify/input/ack/msg/timeout/failed plus the
    // ack-only subset all arrive, alongside the existing input/render
    // snapshots; scope/excludes markers are unchanged. Counter
    // accounting is preserved: genuine timeout stays separate from
    // failed, and ack-only stays a subset of waits.
    let mut ow = OwnerWaitCounts::default();
    ow.note_wait(
        WaitWake {
            input: true,
            ack: true,
            message: true,
            notify: true,
            timeout: false,
            failed: false,
        },
        diag(OwnerWaitSource::Pager, 2000, 2001, false),
    );
    ow.note_ack_only();
    ow.note_wait(
        WaitWake {
            input: false,
            ack: false,
            message: false,
            notify: false,
            timeout: true,
            failed: false,
        },
        diag(OwnerWaitSource::Pager, 2000, 2000, false),
    );
    ow.note_wait(
        WaitWake {
            input: false,
            ack: false,
            message: false,
            notify: false,
            timeout: false,
            failed: true,
        },
        diag(OwnerWaitSource::NoneIdle, u32::MAX, 0, false),
    );
    let line = pump_waits_line(&ow, (11, 9, 2, 3, 4, 5), (8, 1, 2, 3, 2, 6), None);
    assert_eq!(line["event"], "pump-waits");
    assert_eq!(line["owner_waits"], 3);
    assert_eq!(line["owner_ack_only"], 1);
    assert_eq!(line["owner_input"], 1);
    assert_eq!(line["owner_ack"], 1);
    assert_eq!(line["owner_msg"], 1);
    assert_eq!(line["owner_notify"], 1);
    assert_eq!(line["owner_timeout"], 1);
    assert_eq!(line["owner_failed"], 1);
    assert_eq!(line["input_turns"], 11);
    assert_eq!(line["input_waits"], 9);
    assert_eq!(line["input_work"], 2);
    assert_eq!(line["input_msg"], 3);
    assert_eq!(line["input_timeout"], 4);
    assert_eq!(line["input_failed"], 5);
    assert_eq!(line["render_waits"], 8);
    assert_eq!(line["render_work"], 1);
    assert_eq!(line["render_msg"], 2);
    assert_eq!(line["render_timeout"], 3);
    assert_eq!(line["render_failed"], 2);
    assert_eq!(line["render_acks"], 6);
    assert_eq!(line["scope"], "outer-only-plus-native-waits");
    assert_eq!(
        line["excludes"],
        "focus-proof-nested-waits,stop-short-circuit"
    );
    assert_eq!(line["owner_wait_staged"], 0);
    assert_eq!(line["owner_zero_future_subms"], 0);
    assert_eq!(line["owner_zero_already_due"], 0);
    assert_eq!(line["owner_early_timeouts"], 0);
    assert_eq!(line["owner_wake_detail_suppressed"], 0);
    let src_order: Vec<String> = line["owner_src_order"]
        .as_array()
        .expect("src order array")
        .iter()
        .map(|v| v.as_str().expect("src name").to_owned())
        .collect();
    assert_eq!(
        src_order,
        OWNER_WAIT_SOURCE_ORDER
            .iter()
            .map(|s| s.to_string())
            .collect::<Vec<_>>()
    );
    let src_timeouts = line["owner_src_timeouts"]
        .as_array()
        .expect("src timeouts array");
    assert_eq!(src_timeouts.len(), OWNER_WAIT_SOURCE_ORDER.len());
    for (index, value) in src_timeouts.iter().enumerate() {
        let want = if index == OwnerWaitSource::Pager as usize {
            1
        } else {
            0
        };
        assert_eq!(*value, want, "src bucket {index}");
    }
    assert!(
        line.get("flushed").is_none(),
        "periodic lines carry no marker"
    );
    // Pure builder, no double-drain side effects: a second call over the
    // same inputs reports identically.
    assert_eq!(
        pump_waits_line(&ow, (11, 9, 2, 3, 4, 5), (8, 1, 2, 3, 2, 6), None),
        line
    );
}

#[test]
fn pump_waits_final_flush_is_observable_with_no_work() {
    // A quiet run (zero waits, zero snapshots, no monitor event ever)
    // still leaves one measurable accumulated line at clean loop exit,
    // marked `end-of-run` so it diffs honestly against periodic lines.
    let ow = OwnerWaitCounts::default();
    let line = pump_waits_line(
        &ow,
        (0, 0, 0, 0, 0, 0),
        (0, 0, 0, 0, 0, 0),
        Some("end-of-run"),
    );
    assert_eq!(line["event"], "pump-waits");
    assert_eq!(line["owner_waits"], 0);
    assert_eq!(line["owner_ack_only"], 0);
    assert_eq!(line["owner_timeout"], 0);
    assert_eq!(line["owner_failed"], 0);
    assert_eq!(line["input_turns"], 0);
    assert_eq!(line["render_acks"], 0);
    assert_eq!(line["flushed"], "end-of-run");
}

#[test]
fn ledger_name_watch_ignores_own_log_appends() {
    // The live self-wake: the owner's per-turn trace-log appends land in
    // the watched ledger dir. Under the name-only ledger mask, content
    // appends to an existing log never signal, so trace turns stop waking
    // the owner through its own log.
    let dir = unique_temp_dir("logself");
    let watch = DirWatch::watched_names(&dir).expect("watch temp dir");
    // The log's initial create is a name event (one bounded startup wake);
    // settle past it like the loop's first turn does.
    append_file(&dir, "run-test.log", "{\"event\":\"tile-start\"}");
    assert!(watch.pending(), "initial create still signals once");
    assert!(settle_watch(&watch), "settles past the create");
    // Steady-state appends: none may signal.
    for turn in 0..5 {
        append_file(
            &dir,
            "run-test.log",
            &format!("{{\"event\":\"tick\",\"tick\":{turn}}}"),
        );
        std::thread::sleep(Duration::from_millis(20));
        assert!(!watch.pending(), "own log append must not wake the owner");
    }
    // A quiet beat: a delayed record would have landed by now (the
    // positive tests observe signals immediately).
    std::thread::sleep(Duration::from_millis(100));
    assert!(!watch.pending(), "no delayed self-signal");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn settings_watch_still_catches_in_place_rewrite() {
    // Mask contrast: the settings watch keeps content flags because
    // external editors may save in place with no rename. The same
    // content-only change that the ledger mask ignores must signal here.
    let dir = unique_temp_dir("settingsself");
    let watch = DirWatch::watched(&dir).expect("watch temp dir");
    write_file(&dir, "settings.json", "{\"revision\":1}");
    assert!(watch.pending(), "create signals");
    assert!(settle_watch(&watch), "settles past the create");
    write_file(&dir, "settings.json", "{\"revision\":2}");
    assert!(
        watch.pending(),
        "in-place content change still wakes settings"
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn ledger_name_watch_catches_atomic_publish_and_consume_delete() {
    // Request path end to end under the ledger mask: atomic publish (temp
    // plus rename, mirroring `cmd_workspace`) wakes with the body already
    // complete and visible, and the owner's consume delete wakes at most
    // one bounded spare turn before settling quiet (no loop: inspection
    // creates no files).
    let dir = unique_temp_dir("atomicreq");
    let watch = DirWatch::watched_names(&dir).expect("watch temp dir");
    crate::storage::publish_no_overwrite(&dir, "workspace.request", b"{\"v\":1}", "test")
        .expect("atomic publish");
    assert!(watch.pending(), "atomic publish wakes the ledger watch");
    // Rearm-before-inspect: the body is complete at signal time, never
    // partial (rename atomicity), so the consume path sees it whole.
    assert!(watch.rearm());
    let seen = std::fs::read_to_string(dir.join("workspace.request")).expect("read");
    assert_eq!(seen, "{\"v\":1}", "published body complete at signal time");
    std::fs::remove_file(dir.join("workspace.request")).expect("consume delete");
    assert!(
        watch.pending(),
        "consume delete wakes at most one spare turn"
    );
    assert!(settle_watch(&watch), "settles quiet: no self-wake loop");
    assert!(!watch.pending());
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn hint_retry_deadline_bounds_the_wait_and_past_due_is_immediate() {
    // B3: an armed unproven retry bounds the wait with its own cause;
    // a future deadline never reads as a zero collect, and a past-due
    // deadline (refresh not yet consumed) expires immediately once.
    let now = Instant::now();
    let mut deadlines = idle_deadlines();
    deadlines.hint_retry_at = Some(now + Duration::from_millis(250));
    let sel = owner_deadline_source(now, &deadlines);
    assert_eq!(sel.source, OwnerWaitSource::HintRetry);
    assert!(
        (150..=250).contains(&sel.requested_ms),
        "{}",
        sel.requested_ms
    );
    assert!(!sel.already_due);
    let mut deadlines = idle_deadlines();
    deadlines.hint_retry_at = Some(now - Duration::from_secs(1));
    let sel = owner_deadline_source(now, &deadlines);
    assert_eq!(sel.source, OwnerWaitSource::HintRetry);
    assert_eq!(sel.requested_ms, 0);
    assert!(sel.already_due);
    // The enumeration-failure backoff arms the same bounded cause: one
    // bounded wait replaces a zero re-collect while results remain.
    let mut deadlines = idle_deadlines();
    deadlines.hint_observe_backoff_until =
        Some(now + Duration::from_millis(super::run_loop_wait::HINT_OBSERVE_BACKOFF_MS));
    let sel = owner_deadline_source(now, &deadlines);
    assert_eq!(sel.source, OwnerWaitSource::HintRetry);
    assert!(
        (1..=super::run_loop_wait::HINT_OBSERVE_BACKOFF_MS as u32).contains(&sel.requested_ms),
        "{}",
        sel.requested_ms
    );
    // A later run-end never masks an earlier hint retry.
    let mut deadlines = idle_deadlines();
    deadlines.hint_retry_at = Some(now + Duration::from_millis(100));
    deadlines.run_end = Some(now + Duration::from_secs(7));
    let sel = owner_deadline_source(now, &deadlines);
    assert_eq!(sel.source, OwnerWaitSource::HintRetry);
    assert!((1..=100).contains(&sel.requested_ms));
}

#[test]
fn pager_retry_deadlines_gate_on_eligibility_and_rearm_on_recovery() {
    // Prior failure: `pager_retry_at` / `pager_icon_retry_at` were copied
    // into the armed deadlines unconditionally. While disabled, suspended
    // or suppressed the retry could not be serviced (`pager_sync_due`
    // refuses every present leg), yet a retained past-due timestamp kept
    // selecting a zero wait, so the owner woke, did no pager work, and
    // re-selected zero forever instead of parking behind a natural wake.
    // (A due icon retry behind the creation retry-wait is not a
    // production state: the icon deadline is set only downstream of a
    // successful overlay creation and production never clears the
    // overlays, so it always reaches `ensure_icon_service` through the
    // drain on an eligible turn; see the invariant at that call site.)
    let now = Instant::now();
    let future = now + Duration::from_secs(5);
    let mut state = super::rmax03_adapter_tests::test_state();
    state.pager_native_dirty = false;
    state.pager_taskbar_dirty = false;
    state.pager_gate_dirty = false;
    state.pager_present_dirty = false;
    state.pager_areas_fp = super::pager_host::areas_fingerprint(&[]);
    state.pager_retry_at = Some(future);
    state.pager_icon_retry_at = Some(future);

    // Eligible and both services absent: both retries arm the wait.
    let deadlines = owner_deadlines(&state, now, None, None, None, None, false);
    assert_eq!(deadlines.pager_retry_at, Some(future));
    assert_eq!(deadlines.pager_icon_retry_at, Some(future));

    // Ineligible states arm neither deadline, and the stored timestamps
    // are retained (deadline gating never clears them): recovery re-arms
    // the very same instants instead of losing the retry.
    state.taskbar_pager = false;
    let deadlines = owner_deadlines(&state, now, None, None, None, None, false);
    assert_eq!(
        deadlines.pager_retry_at, None,
        "disabled pager arms no retry"
    );
    assert_eq!(deadlines.pager_icon_retry_at, None);
    state.taskbar_pager = true;

    state.suspended = true;
    let deadlines = owner_deadlines(&state, now, None, None, None, None, false);
    assert_eq!(
        deadlines.pager_retry_at, None,
        "suspended pager arms no retry"
    );
    assert_eq!(deadlines.pager_icon_retry_at, None);
    state.suspended = false;

    state.pager_suppress_last = Some("elevated".to_owned());
    let deadlines = owner_deadlines(&state, now, None, None, None, None, false);
    assert_eq!(
        deadlines.pager_retry_at, None,
        "suppressed pager arms no retry"
    );
    assert_eq!(deadlines.pager_icon_retry_at, None);
    state.pager_suppress_last = None;
    assert_eq!(state.pager_retry_at, Some(future), "timestamp retained");
    assert_eq!(state.pager_icon_retry_at, Some(future));

    // A live icon service clears only the icon leg: the retry timestamp
    // arms a wait only while its service is absent.
    state.pager_icon_service =
        Some(crate::pager_icons_sys::PagerIconService::try_new().expect("icon worker spawns"));
    let deadlines = owner_deadlines(&state, now, None, None, None, None, false);
    assert_eq!(deadlines.pager_retry_at, Some(future));
    assert_eq!(deadlines.pager_icon_retry_at, None);
    state.pager_icon_service = None;

    // Re-eligibility: the retained due timestamp re-arms at once. The
    // pager legs are deliberately not filtered to the future (unlike the
    // hint legs), so a retry that came due behind the ineligible stretch
    // selects an immediate wait and the recovery turn services it.
    state.pager_icon_retry_at = Some(now);
    let deadlines = owner_deadlines(&state, now, None, None, None, None, false);
    let sel = owner_deadline_source(now, &deadlines);
    assert_eq!(sel.source, OwnerWaitSource::IconRetry);
    assert_eq!(sel.requested_ms, 0);
    assert!(sel.already_due);
    // And a future retry bounds the wait again rather than staging.
    state.pager_icon_retry_at = Some(future);
    let deadlines = owner_deadlines(&state, now, None, None, None, None, false);
    assert_eq!(deadlines.pager_icon_retry_at, Some(future));
    assert!(!super::pager_host::pager_sync_pending(&state, &[], now));
}

#[test]
fn raw_retry_deadline_bounds_idle_wait_until_the_retry_tick() {
    // Regression: the 5 s retry must bound the idle wait, else it
    // strands until an unrelated wake.
    let mut state = super::rmax03_adapter_tests::test_state();
    state.cursor_wake = super::cursor_wake::CursorWake::test_passive();
    let base = Instant::now();
    // No demand yet: nothing owed, wait stays infinite.
    assert_eq!(state.cursor_wake.retry_deadline(base), None);
    state.cursor_wake.configure(true, false, 0, false, base);
    let armed = base + Duration::from_secs(5);
    // set_mode signalled; inactive passive service retries in 5 s.
    assert_eq!(state.cursor_wake.retry_deadline(base), Some(armed));
    state.cursor_wake.service(base);
    assert_eq!(state.cursor_wake.retry_deadline(base), Some(armed));
    // The owner wait ends at the armed deadline with its own cause.
    let deadlines = owner_deadlines(&state, base, None, None, None, None, false);
    let sel = owner_deadline_source(base, &deadlines);
    assert_eq!(sel.source, OwnerWaitSource::RawRetry);
    assert!(
        (4900..=5000).contains(&sel.requested_ms),
        "{}",
        sel.requested_ms
    );
    assert!(!sel.already_due);
    // Before the deadline: no re-kick/re-arm.
    state.cursor_wake.service(base + Duration::from_secs(1));
    assert_eq!(
        state
            .cursor_wake
            .retry_deadline(base + Duration::from_secs(1)),
        Some(armed)
    );
    // At the deadline: immediate.
    let deadlines = owner_deadlines(&state, armed, None, None, None, None, false);
    let sel = owner_deadline_source(armed, &deadlines);
    assert_eq!(sel.source, OwnerWaitSource::RawRetry);
    assert_eq!(sel.requested_ms, 0);
    assert!(sel.already_due);
    // Tick intake promotes the due retry past the idle gate.
    assert!(!super::run_loop_tick::raw_retry_due(
        &state,
        armed - Duration::from_millis(1)
    ));
    assert!(super::run_loop_tick::raw_retry_due(&state, armed));
    // Genuine failure: a due service kick re-arms another 5 s.
    state.cursor_wake.service(armed);
    assert_eq!(
        state.cursor_wake.retry_deadline(armed),
        Some(armed + Duration::from_secs(5))
    );
    // Mode off, no release owed: nothing armed.
    state.cursor_wake.configure(false, false, 0, true, armed);
    assert_eq!(state.cursor_wake.retry_deadline(armed), None);
    let deadlines = owner_deadlines(&state, armed, None, None, None, None, false);
    assert_eq!(deadlines.raw_retry_at, None);
}

#[test]
fn raw_retry_due_tick_services_suspended_release() {
    // Expiry turn: promotion must enter the suspended lane to re-arm.
    let mut fx = super::pending_drop_tests::pd_fixture(false);
    let due = Instant::now();
    fx.state.cursor_wake = super::cursor_wake::CursorWake::test_suspended_release_pending(due);
    assert_eq!(fx.state.cursor_wake.retry_deadline(due), Some(due));
    assert!(!super::run_loop_tick::raw_retry_due(
        &fx.state,
        due - Duration::from_millis(1)
    ));
    assert!(super::run_loop_tick::raw_retry_due(&fx.state, due));
    super::pending_seams::inject_pending_observe(Vec::new(), Vec::new(), false);
    super::pending_seams::inject_pending_suspend(Some(true));
    super::pending_seams::inject_pending_elevated(Some(false));
    let mut areas = fx.areas.clone();
    let mut fulls = areas.iter().map(|a| a.full).collect::<Vec<_>>();
    let mut monitor_retry_pending = false;
    let mut monitor = areas[0].clone();
    let mut monitor_count = areas.len();
    let log_path = fx.state.log_path.clone();
    let mut owner_work =
        super::owner_work::OwnerWorkGuard::begin(false, &log_path, 0, fx.state.tick, None);
    let ow_counts = OwnerWaitCounts::default();
    let mut snap_primed = false;
    let location_wake =
        std::sync::Arc::new(crate::ffi::create_auto_reset_event().expect("location wake"));
    let location_sink = super::observe::LocationEventSink::new(location_wake, false);
    let flow = super::run_loop_tick::run_active_tick(
        &mut fx.state,
        &fx.me,
        &fx.dir,
        &fx.store,
        &mut areas,
        &mut fulls,
        &mut monitor,
        &mut monitor_count,
        due,
        false,
        &mut monitor_retry_pending,
        false,
        false,
        false,
        &log_path,
        &mut owner_work,
        &ow_counts,
        false,
        &mut snap_primed,
        0,
        0,
        0,
        0,
        Vec::new(),
        false,
        &mut None,
        &location_sink,
    );
    super::pending_seams::clear_pending_seams();
    assert!(
        matches!(flow, super::run_loop_tick::TickFlow::Suspended),
        "due retry promoted past the idle gate into the suspended lane"
    );
    assert_eq!(
        fx.state.cursor_wake.retry_deadline(due),
        Some(due + Duration::from_secs(5)),
        "suspended service site kicked and re-armed the release retry"
    );
    let _ = std::fs::remove_dir_all(&fx.dir);
}

#[test]
fn hint_wait_selection_uses_one_now_for_staged_and_deadline() {
    // Spot-check regressions, both folded into one sampled instant:
    // (a) a retry still future at `now` never stages, and the deadline
    // scan at the same `now` arms it (never omitted from both, never
    // an unbounded sleep past its due instant); (b) a due retry behind
    // an active enumeration-failure backoff never stages either, and
    // the scan arms the backoff instead of a zero re-collect.
    let mut state = super::rmax03_adapter_tests::test_state();
    let key = crate::native_guards::WindowKey {
        hwnd: 701_900,
        pid: 9902,
        creation: "proc-waitnow".to_owned(),
    };
    state.member_tokens.insert(key.clone(), "w-now".to_owned());
    state.member_tags.insert(key.clone(), "tag-now".to_owned());
    let mut entry = super::hints::HintEntry::new("w-now".to_owned(), "tag-now".to_owned());
    entry.retry_attempts = 1;
    state.hint_entries.insert(key, entry);
    // Settle the pager gate so only the hint legs can stage here.
    state.pager_native_dirty = false;
    state.pager_gate_dirty = false;
    state.pager_present_dirty = false;
    state.pager_areas_fp = super::pager_host::areas_fingerprint(&[]);
    state.pager_presented_rev = state.world.last_reply().map(|reply| reply.presentation.rev);
    let now = Instant::now();
    // (a) future retry: staged refuses, deadline arms.
    state
        .hint_entries
        .values_mut()
        .for_each(|entry| entry.retry_at = Some(now + Duration::from_millis(250)));
    assert_eq!(
        super::run_loop_wait::staged_source_with_hint(&state, &None, false, &[], None, now),
        None,
        "a future retry never stages a zero-collect"
    );
    let mut deadlines = idle_deadlines();
    deadlines.hint_retry_at = super::rows::hint_retry_at(&state).filter(|at| *at > now);
    let sel = owner_deadline_source(now, &deadlines);
    assert_eq!(sel.source, OwnerWaitSource::HintRetry);
    assert!(
        (150..=250).contains(&sel.requested_ms),
        "{}",
        sel.requested_ms
    );
    assert!(!sel.already_due);
    // Deadline expiring exactly at the sampled instant: the staged leg
    // owns it (due stages), so the pair still never sleeps past due.
    state
        .hint_entries
        .values_mut()
        .for_each(|entry| entry.retry_at = Some(now));
    assert_eq!(
        super::run_loop_wait::staged_source_with_hint(&state, &None, false, &[], None, now),
        Some("hint-retry"),
        "a retry due at the sampled instant stages exactly once"
    );
    // (b) due retry behind an armed backoff: staged refuses, the
    // backoff deadline arms the next bounded wait (no zero spin).
    let backoff = Some(now + Duration::from_millis(super::run_loop_wait::HINT_OBSERVE_BACKOFF_MS));
    assert_eq!(
        super::run_loop_wait::staged_source_with_hint(&state, &None, false, &[], backoff, now),
        None,
        "a due retry behind the backoff never zero-collects"
    );
    let mut deadlines = idle_deadlines();
    deadlines.hint_retry_at = super::rows::hint_retry_at(&state).filter(|at| *at > now);
    deadlines.hint_observe_backoff_until = backoff.filter(|until| *until > now);
    let sel = owner_deadline_source(now, &deadlines);
    assert_eq!(sel.source, OwnerWaitSource::HintRetry);
    assert!(
        (1..=super::run_loop_wait::HINT_OBSERVE_BACKOFF_MS as u32).contains(&sel.requested_ms),
        "{}",
        sel.requested_ms
    );
    assert!(!sel.already_due);
    // Blocked state: neither leg stages and the caller disarms both
    // deadlines (builder gates on `hint_collection_blocked`).
    state.suspended = true;
    assert!(super::run_loop_wait::hint_collection_blocked(&state));
    assert_eq!(
        super::run_loop_wait::staged_source_with_hint(&state, &None, false, &[], None, now),
        None,
        "suspended never stages hint work"
    );
}

#[test]
fn deadline_source_selects_winner_ties_and_idle() {
    // Deterministic cause for every requested timeout: the earliest armed
    // deadline wins, ties resolve to the earliest-listed deadline, and a
    // fully idle set reports `NoneIdle` with an infinite request.
    let now = Instant::now();
    let sel = owner_deadline_source(now, &idle_deadlines());
    assert_eq!(sel.source, OwnerWaitSource::NoneIdle);
    assert_eq!(sel.requested_ms, u32::MAX);
    assert!(!sel.already_due);
    // Winner takes the cause, not just the duration.
    let mut deadlines = idle_deadlines();
    deadlines.pager_maintenance_at = Some(now + Duration::from_secs(2));
    deadlines.run_end = Some(now + Duration::from_secs(7));
    let sel = owner_deadline_source(now, &deadlines);
    assert_eq!(sel.source, OwnerWaitSource::Pager);
    assert!((1900..=2000).contains(&sel.requested_ms));
    assert!(!sel.already_due);
    // Tie: same instant on two deadlines keeps the earliest-listed one
    // (`restore` precedes `run_end` in selection order).
    let mut deadlines = idle_deadlines();
    let at = now + Duration::from_secs(3);
    deadlines.restore_until = Some(at);
    deadlines.run_end = Some(at);
    let sel = owner_deadline_source(now, &deadlines);
    assert_eq!(sel.source, OwnerWaitSource::Restore);
    // Degraded poll caps the duration and takes the cause only when it
    // strictly reduces the wait.
    let mut deadlines = idle_deadlines();
    deadlines.run_end = Some(now + Duration::from_secs(7));
    deadlines.degraded_poll = true;
    let sel = owner_deadline_source(now, &deadlines);
    assert_eq!(sel.source, OwnerWaitSource::DegradedPoll);
    assert_eq!(
        sel.requested_ms,
        super::run_loop_wait::DEGRADED_POLL_MS as u32
    );
    // Past-due deadline: zero request attributed to its own cause and marked
    // already due, never to `Staged` (staged collects are forced by the
    // caller, never by this function).
    let mut deadlines = idle_deadlines();
    deadlines.restore_until = Some(now - Duration::from_secs(1));
    let sel = owner_deadline_source(now, &deadlines);
    assert_eq!(sel.source, OwnerWaitSource::Restore);
    assert_eq!(sel.requested_ms, 0);
    assert!(sel.already_due);
    // Sub-millisecond remainder rounds up to a 1 ms request on its own
    // cause, marked as a future deadline rather than already due.
    let mut deadlines = idle_deadlines();
    deadlines.gaming_due_at = Some(now + Duration::from_micros(500));
    let sel = owner_deadline_source(now, &deadlines);
    assert_eq!(sel.source, OwnerWaitSource::Gaming);
    assert_eq!(sel.requested_ms, 1);
    assert!(!sel.already_due);
}

#[test]
fn deadline_durations_round_up_without_changing_contracts() {
    // Conversion-only change: future durations round UP to whole
    // milliseconds (at most 1 ms of quantization), already-due stays 0,
    // unarmed stays INFINITE, and the degraded cap is unchanged.
    let now = Instant::now();
    // Exact milliseconds are unchanged (no added millisecond).
    let mut deadlines = idle_deadlines();
    deadlines.pager_maintenance_at = Some(now + Duration::from_millis(2000));
    let sel = owner_deadline_source(now, &deadlines);
    assert_eq!(sel.requested_ms, 2000);
    assert!(!sel.already_due);
    // Fractional near-2 s remainder rounds up to the full 2 s, never past.
    let mut deadlines = idle_deadlines();
    deadlines.pager_maintenance_at =
        Some(now + Duration::from_millis(1999) + Duration::from_micros(500));
    let sel = owner_deadline_source(now, &deadlines);
    assert_eq!(sel.requested_ms, 2000);
    assert!(!sel.already_due);
    // Past-due stays an immediate zero, flagged already due.
    let mut deadlines = idle_deadlines();
    deadlines.restore_until = Some(now - Duration::from_millis(250));
    let sel = owner_deadline_source(now, &deadlines);
    assert_eq!(sel.requested_ms, 0);
    assert!(sel.already_due);
    // Far-future deadlines clamp to `u32::MAX` without wrapping.
    let mut deadlines = idle_deadlines();
    deadlines.run_end = Some(now + Duration::from_millis(u64::from(u32::MAX) + 10_000));
    let sel = owner_deadline_source(now, &deadlines);
    assert_eq!(sel.requested_ms, u32::MAX);
    assert!(!sel.already_due);
    // Degraded cap still bounds (never extends) with its own cause.
    let mut deadlines = idle_deadlines();
    deadlines.degraded_poll = true;
    let sel = owner_deadline_source(now, &deadlines);
    assert_eq!(sel.source, OwnerWaitSource::DegradedPoll);
    assert_eq!(
        sel.requested_ms,
        super::run_loop_wait::DEGRADED_POLL_MS as u32
    );
}

#[test]
fn deadline_durations_round_up_at_nanosecond_resolution() {
    // Every future deadline rounds up: even 1 ns requests 1 ms, and 1 ms
    // plus 1 ns requests 2 ms. Exact milliseconds stay exact.
    let now = Instant::now();
    for nanos in [1u64, 999, 1_000_001] {
        let mut deadlines = idle_deadlines();
        deadlines.gaming_due_at = Some(now + Duration::from_nanos(nanos));
        let sel = owner_deadline_source(now, &deadlines);
        assert_eq!(sel.source, OwnerWaitSource::Gaming);
        assert!(!sel.already_due, "{nanos}ns must read as future");
        let want = nanos.div_ceil(1_000_000) as u32;
        assert_eq!(sel.requested_ms, want, "{nanos}ns");
    }
    let mut deadlines = idle_deadlines();
    deadlines.gaming_due_at = Some(now + Duration::from_millis(1));
    let sel = owner_deadline_source(now, &deadlines);
    assert_eq!(sel.requested_ms, 1);
    assert!(!sel.already_due);
}

#[test]
fn deadline_selection_is_deterministic_across_armed_sets() {
    // The diagnostic cause rides the single selection scan: every armed
    // combination reports a non-staged cause with a matching duration.
    let now = Instant::now();
    let mixed = |build: &dyn Fn(&mut OwnerDeadlines)| -> OwnerTimeout {
        let mut deadlines = idle_deadlines();
        build(&mut deadlines);
        let sel = owner_deadline_source(now, &deadlines);
        assert_ne!(sel.source, OwnerWaitSource::Staged);
        sel
    };
    let sel = mixed(&|_d| {});
    assert_eq!(sel.source, OwnerWaitSource::NoneIdle);
    assert_eq!(sel.requested_ms, u32::MAX);
    let sel = mixed(&|d| {
        d.pending_until = Some(now + Duration::from_millis(500));
        d.pager_maintenance_at = Some(now + Duration::from_secs(2));
    });
    assert_eq!(sel.source, OwnerWaitSource::Pending);
    let sel = mixed(&|d| {
        d.pager_retry_at = Some(now + Duration::from_secs(5));
        d.pager_icon_retry_at = Some(now + Duration::from_secs(5));
    });
    // Equal instants: `pager_retry` precedes `icon_retry` in order.
    assert_eq!(sel.source, OwnerWaitSource::PagerRetry);
    let sel = mixed(&|d| {
        d.monitor_due_at = Some(now + Duration::from_secs(2));
    });
    assert_eq!(sel.source, OwnerWaitSource::Monitor);
    assert!((1900..=2000).contains(&sel.requested_ms));
    let sel = mixed(&|d| {
        d.monitor_due_at = Some(now + Duration::from_secs(2));
        d.degraded_poll = true;
    });
    assert_eq!(sel.source, OwnerWaitSource::DegradedPoll);
    assert_eq!(
        sel.requested_ms,
        super::run_loop_wait::DEGRADED_POLL_MS as u32
    );
}

#[test]
fn timeout_attribution_separates_staged_source_zero_and_early() {
    // One bucket per cause: staged zero-collects never inflate a deadline
    // bucket, zero requests split into future sub-millisecond remainders
    // versus already-due deadlines, and returns arriving before the
    // requested duration flag as early.
    let mut ow = OwnerWaitCounts::default();
    // Genuine pager-maintenance expiry: full duration elapsed.
    ow.note_wait(
        WaitWake {
            input: false,
            ack: false,
            message: false,
            notify: false,
            timeout: true,
            failed: false,
        },
        diag(OwnerWaitSource::Pager, 2000, 2000, false),
    );
    // Staged zero-timeout collect expiring immediately: `Staged` bucket,
    // never `early` (zero was requested) and never in either zero split
    // (staged is its own cause, not a floored deadline).
    ow.note_wait(
        WaitWake {
            input: false,
            ack: false,
            message: false,
            notify: false,
            timeout: true,
            failed: false,
        },
        diag(OwnerWaitSource::Staged, 0, 0, false),
    );
    // Future sub-millisecond remainder expiry: zero requested with the
    // deadline still ahead at selection.
    ow.note_wait(
        WaitWake {
            input: false,
            ack: false,
            message: false,
            notify: false,
            timeout: true,
            failed: false,
        },
        diag(OwnerWaitSource::Restore, 0, 0, false),
    );
    // Already-due deadline expiry: zero requested with the deadline past.
    ow.note_wait(
        WaitWake {
            input: false,
            ack: false,
            message: false,
            notify: false,
            timeout: true,
            failed: false,
        },
        diag(OwnerWaitSource::Restore, 0, 0, true),
    );
    // Early return: timeout flagged before the requested duration elapsed.
    ow.note_wait(
        WaitWake {
            input: false,
            ack: false,
            message: false,
            notify: false,
            timeout: true,
            failed: false,
        },
        diag(OwnerWaitSource::Pager, 2000, 1500, false),
    );
    // Non-timeout staged wait: staged denominator only, no timeout bucket.
    ow.note_wait(
        WaitWake {
            input: false,
            ack: false,
            message: true,
            notify: false,
            timeout: false,
            failed: false,
        },
        diag(OwnerWaitSource::Staged, 0, 0, false),
    );
    assert_eq!(ow.waits, 6);
    assert_eq!(ow.timeout, 5);
    assert_eq!(ow.wait_staged, 2);
    assert_eq!(ow.src_timeouts[OwnerWaitSource::Pager as usize], 2);
    assert_eq!(ow.src_timeouts[OwnerWaitSource::Staged as usize], 1);
    assert_eq!(ow.src_timeouts[OwnerWaitSource::Restore as usize], 2);
    assert_eq!(
        ow.src_timeouts.iter().sum::<u64>(),
        5,
        "every timeout lands in exactly one cause bucket"
    );
    assert_eq!(ow.zero_future_subms, 1);
    assert_eq!(ow.zero_already_due, 1);
    assert_eq!(ow.early_timeouts, 1);
}

#[test]
fn publish_replace_overwrites_without_partial() {
    // Stop-request semantics: repeated publishes replace (never refuse),
    // and readers always see one complete body (old or new, never a mix).
    let dir = unique_temp_dir("stopreplace");
    crate::storage::publish_replace(&dir, "stop.request", b"creation-1", "test")
        .expect("first stop publish");
    assert_eq!(
        std::fs::read_to_string(dir.join("stop.request")).expect("read"),
        "creation-1"
    );
    crate::storage::publish_replace(&dir, "stop.request", b"creation-2", "test")
        .expect("repeated stop replaces, never refuses");
    assert_eq!(
        std::fs::read_to_string(dir.join("stop.request")).expect("read"),
        "creation-2"
    );
    std::fs::remove_dir_all(&dir).ok();
}

fn message_only_wake() -> WaitWake {
    WaitWake {
        input: false,
        ack: false,
        message: true,
        notify: false,
        timeout: false,
        failed: false,
    }
}

fn empty_drain() -> EdgeDrain {
    EdgeDrain {
        woke: false,
        batch_total: 0,
        wakes: 0,
        starts: 0,
        ends: 0,
        filtered_overlay: 0,
        foreground: Vec::new(),
        kind_foreground: 0,
        kind_visibility: 0,
        kind_other: 0,
        kind_unknown: 0,
        kind_location: 0,
        kind_create: 0,
        kind_destroy: 0,
        kind_show: 0,
        kind_hide: 0,
        taskbar: 0,
        pager_edge: false,
        foreground_detail: Vec::new(),
        foreground_omitted: 0,
    }
}

#[test]
fn suppresses_only_empty_unstaged_message_detail() {
    let d = diag(OwnerWaitSource::Pager, 2000, 0, false);
    assert!(suppress_wake_detail(
        message_only_wake(),
        &d,
        &empty_drain()
    ));
    let blocked = diag(OwnerWaitSource::Pager, 2000, 5000, false);
    assert!(suppress_wake_detail(
        message_only_wake(),
        &blocked,
        &empty_drain()
    ));
    let mut overlay_only = empty_drain();
    overlay_only.batch_total = 3;
    assert!(suppress_wake_detail(
        message_only_wake(),
        &blocked,
        &overlay_only
    ));
    let staged = diag(OwnerWaitSource::Staged, 0, 0, false);
    assert!(!suppress_wake_detail(
        message_only_wake(),
        &staged,
        &empty_drain()
    ));
    let due = diag(OwnerWaitSource::Pager, 0, 0, true);
    assert!(!suppress_wake_detail(
        message_only_wake(),
        &due,
        &empty_drain()
    ));
    for wait in [
        WaitWake {
            message: false,
            ..message_only_wake()
        },
        WaitWake {
            input: true,
            ..message_only_wake()
        },
        WaitWake {
            ack: true,
            ..message_only_wake()
        },
        WaitWake {
            notify: true,
            ..message_only_wake()
        },
        WaitWake {
            timeout: true,
            ..message_only_wake()
        },
        WaitWake {
            failed: true,
            ..message_only_wake()
        },
        WaitWake {
            input: false,
            ack: false,
            message: false,
            notify: false,
            timeout: false,
            failed: false,
        },
    ] {
        assert!(!suppress_wake_detail(wait, &d, &empty_drain()));
    }
}

#[test]
fn any_effective_hook_evidence_retains_the_row() {
    let d = diag(OwnerWaitSource::Pager, 2000, 7, false);
    let mut woke = empty_drain();
    woke.woke = true;
    assert!(!suppress_wake_detail(message_only_wake(), &d, &woke));
    for build in [
        (1u64, 0u64, 0u64, 0u64),
        (0, 1, 0, 0),
        (0, 0, 1, 0),
        (0, 0, 0, 1),
    ] {
        let mut drain = empty_drain();
        drain.wakes = build.0;
        drain.starts = build.1;
        drain.ends = build.2;
        drain.taskbar = build.3;
        assert!(!suppress_wake_detail(message_only_wake(), &d, &drain));
    }
    for set in [
        (1u64, 0, 0, 0, 0, 0, 0, 0, 0),
        (0, 1, 0, 0, 0, 0, 0, 0, 0),
        (0, 0, 1, 0, 0, 0, 0, 0, 0),
        (0, 0, 0, 1, 0, 0, 0, 0, 0),
        (0, 0, 0, 0, 1, 0, 0, 0, 0),
        (0, 0, 0, 0, 0, 1, 0, 0, 0),
        (0, 0, 0, 0, 0, 0, 1, 0, 0),
        (0, 0, 0, 0, 0, 0, 0, 1, 0),
        (0, 0, 0, 0, 0, 0, 0, 0, 1),
    ] {
        let mut drain = empty_drain();
        drain.kind_foreground = set.0;
        drain.kind_visibility = set.1;
        drain.kind_other = set.2;
        drain.kind_unknown = set.3;
        drain.kind_location = set.4;
        drain.kind_create = set.5;
        drain.kind_destroy = set.6;
        drain.kind_show = set.7;
        drain.kind_hide = set.8;
        assert!(!suppress_wake_detail(message_only_wake(), &d, &drain));
    }
    let mut drain = empty_drain();
    drain.foreground = vec![11];
    assert!(!suppress_wake_detail(message_only_wake(), &d, &drain));
    let mut drain = empty_drain();
    drain.foreground_detail = vec![super::observe::ForegroundEdgeMeta {
        hwnd: 11,
        event_ms: 1,
        thread: 2,
        queued_mono_ms: 3,
        drain_mono_ms: 4,
        delivery: super::observe::DeliverySnapshot::Unknown,
    }];
    assert!(!suppress_wake_detail(message_only_wake(), &d, &drain));
    let mut drain = empty_drain();
    drain.foreground_omitted = 1;
    assert!(!suppress_wake_detail(message_only_wake(), &d, &drain));
}

#[test]
fn suppressed_detail_counts_exactly_and_leaves_totals_unchanged() {
    let mut ow = OwnerWaitCounts::default();
    for _ in 0..3 {
        ow.note_wait(
            message_only_wake(),
            diag(OwnerWaitSource::NoneIdle, u32::MAX, 12, false),
        );
    }
    assert_eq!(ow.wake_detail_suppressed, 0);
    ow.note_suppressed_detail();
    ow.note_suppressed_detail();
    assert_eq!(ow.wake_detail_suppressed, 2);
    assert!(ow.wake_detail_suppressed <= ow.waits);
    assert_eq!((ow.waits, ow.msg, ow.timeout, ow.failed), (3, 3, 0, 0));
    let line = pump_waits_line(
        &ow,
        (0, 0, 0, 0, 0, 0),
        (0, 0, 0, 0, 0, 0),
        Some("end-of-run"),
    );
    assert_eq!(line["owner_wake_detail_suppressed"], 2);
    assert_eq!(line["owner_waits"], 3);
    assert_eq!(line["flushed"], "end-of-run");
    let mut saturated = OwnerWaitCounts {
        wake_detail_suppressed: u64::MAX,
        ..OwnerWaitCounts::default()
    };
    saturated.note_suppressed_detail();
    assert_eq!(saturated.wake_detail_suppressed, u64::MAX);
}

#[test]
fn retained_detail_carries_the_stamped_elapsed() {
    let dir = unique_temp_dir("stamped-detail");
    let log_path = dir.join("wake.jsonl");
    let state = super::rmax03_adapter_tests::test_state();
    let diag = diag(OwnerWaitSource::Pager, 2000, 1234, false);
    let mut drain = empty_drain();
    drain.woke = true;
    assert!(!suppress_wake_detail(message_only_wake(), &diag, &drain));
    let owner = crate::owner_log::OwnerLog::proof_at(&log_path);
    log_wake_attribution(&state, message_only_wake(), diag, &drain, &owner);
    owner.shutdown();
    let text = std::fs::read_to_string(&log_path).expect("detail line");
    let value: serde_json::Value = serde_json::from_str(text.trim()).expect("json line");
    assert_eq!(value["event"], "wake-attribution");
    assert_eq!(value["elapsed_ms"], 1234);
    assert_eq!(value["requested_ms"], 2000);
    std::fs::remove_dir_all(&dir).ok();
}
