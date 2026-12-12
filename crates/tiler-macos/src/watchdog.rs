#![forbid(unsafe_code)]

//! Cancellable hard-lifetime watchdog shared by bounded native runs.
//!
//! One watcher thread enforces up to two deadlines independently of the
//! guarded thread (a stalled main still exits dirty):
//!
//! - an absolute lifetime (`arm`, or the `lifetime` of `arm_with_stop`):
//!   forcing a dirty process exit when it elapses undisarmed;
//! - an exact-run stop file (the `stop_file` of `arm_with_stop`,
//!   macOS only): the first observation fires the stop
//!   callback immediately (the tile main loop's wake poke) and records
//!   the sticky [`Watchdog::stop_observed`] read; only when a stop limit
//!   is given (unbounded runs) does it additionally bound shutdown from
//!   that first observation. Bounded runs pass no stop limit, so their
//!   absolute lifetime stays the only forced exit.
//!
//! Waits are event-driven, never periodic: a pure lifetime parks on a
//! condition variable until the deadline or an immediate cancel, and a
//! stop file on macOS parks in `kevent` on the owned run directory (see
//! `ffi::DirWatch`) with the nearest deadline as the only timeout. The
//! predicate is checked before every park, so a stop file created
//! before arming, between registration and the first park, or while
//! parked is observed exactly once in every interleaving. After the
//! first observation the stop deadline runs independently of any
//! further directory state.
//!
//! Watcher loss is never silent: a failed `kevent` wait, or a run
//! directory that stops naming the exact pinned inode (a replacement
//! directory is never followed as the exact run), fails dirty through
//! the same expiry path instead of dropping the deadline. Disarm sets
//! the cancel flag first and then wakes the parked wait (condvar notify
//! and/or the dir-watch cancel pipe), so `join` returns promptly at any
//! park point. `Drop` disarms as a backstop so early errors never leave
//! a delayed forced exit behind. Factored out of the tile controller so
//! read-only diagnostics reuse the same implementation instead of
//! duplicating it. No AX, no UI, no settings writes.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// Stop-observation callback: invoked exactly once, on the watcher
/// thread, at the first observed stop file. Supplied at arm time; tile
/// passes a closure over its `MainWakeSignal` handle calling `signal()`
/// — the stop file itself stays the sticky truth the main loop re-reads
/// on wake, so the poke only shortens the main park.
pub type StopCallback = Arc<dyn Fn() + Send + Sync>;

/// Shared watcher state: the cancel flag under its condvar (portable
/// park plus check-before-sleep) and the sticky stop-observation read.
struct WatchShared {
    cancelled: Mutex<bool>,
    cvar: Condvar,
    stop_observed: AtomicBool,
}

impl WatchShared {
    fn new() -> Self {
        Self {
            cancelled: Mutex::new(false),
            cvar: Condvar::new(),
            stop_observed: AtomicBool::new(false),
        }
    }

    fn is_cancelled(&self) -> bool {
        *self
            .cancelled
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }
}

#[cfg(target_os = "macos")]
struct StopWatch {
    watch: crate::ffi::DirWatch,
    dir: PathBuf,
    marker: std::ffi::CString,
}

pub struct Watchdog {
    shared: Arc<WatchShared>,
    thread: Option<std::thread::JoinHandle<()>>,
    /// macOS cancel-pipe handle for the stop watch (wakes the kqueue
    /// park); `None` on the portable lifetime path, which cancels via
    /// condvar.
    #[cfg(target_os = "macos")]
    dir_cancel: Option<crate::ffi::DirWatchCancel>,
    /// macOS pin-validated marker read: a duplicate handle to the exact
    /// pinned run directory plus the marker basename, for
    /// [`Watchdog::stop_requested`] reads off the watcher thread.
    #[cfg(target_os = "macos")]
    marker_pin: Option<(std::fs::File, std::ffi::CString)>,
}

impl Drop for Watchdog {
    fn drop(&mut self) {
        self.disarm();
    }
}

impl Watchdog {
    /// Absolute hard lifetime only: dirty exit at `limit` unless disarmed.
    pub fn arm(limit: Duration) -> Result<Self, String> {
        Self::start(Some(limit), None, None, None, dirty_exit)
    }

    /// One watcher for a run that has both paths: an optional absolute
    /// lifetime plus optional exact-run stop observation (macOS only).
    ///
    /// - `lifetime`: dirty expiry at this bound (bounded runs; `None` for
    ///   unbounded product runs).
    /// - `stop_file`: `<run_dir>/stop-requested` for this exact run.
    /// - `stop_limit`: dirty expiry this long after the stop file is
    ///   FIRST observed. Pass `Some` only for unbounded runs; bounded
    ///   runs pass `None` so observing stop pokes the main loop but the
    ///   only forced exit stays the absolute lifetime.
    /// - `on_stop`: fired once at first observation (see
    ///   [`StopCallback`]); the tile controller passes its main-wake
    ///   `signal()` poke here at arm time.
    pub fn arm_with_stop(
        lifetime: Option<Duration>,
        stop_file: Option<PathBuf>,
        stop_limit: Option<Duration>,
        on_stop: Option<StopCallback>,
    ) -> Result<Self, String> {
        Self::start(lifetime, stop_file, stop_limit, on_stop, dirty_exit)
    }

    /// Sticky stop read: true once the watcher has first observed the
    /// exact stop file. The main loop can take this (or one exact
    /// stop-file read) on wake instead of discovering stop only at its
    /// next cadence check.
    pub fn stop_observed(&self) -> bool {
        self.shared.stop_observed.load(Ordering::SeqCst)
    }

    /// Pin-validated stop read for the main event path (startup checks
    /// and wake turns): the sticky observation, or — on macOS with a
    /// stop watch — one live `fstatat` marker read through the pinned
    /// run-directory fd (normal regular file, nofollow), so a marker in
    /// a replacement directory at the same path never counts. Without a
    /// stop watch this is the sticky read alone.
    pub fn stop_requested(&self) -> bool {
        if self.shared.stop_observed.load(Ordering::SeqCst) {
            return true;
        }
        #[cfg(target_os = "macos")]
        if let Some((dir, name)) = &self.marker_pin {
            return crate::ffi::dir_marker_present(dir, name);
        }
        false
    }

    fn start(
        lifetime: Option<Duration>,
        stop_file: Option<PathBuf>,
        stop_limit: Option<Duration>,
        on_stop: Option<StopCallback>,
        on_expiry: impl FnOnce() + Send + 'static,
    ) -> Result<Self, String> {
        if lifetime.is_none() && stop_file.is_none() {
            return Err("watchdog needs a lifetime or a stop file".to_owned());
        }
        if stop_limit.is_some() && stop_file.is_none() {
            return Err("watchdog stop limit without a stop file".to_owned());
        }
        // Stop observation is a macOS product path (kqueue on the owned
        // run directory); there is no portable polling fallback on other
        // targets — arming a stop watch there fails closed.
        #[cfg(not(target_os = "macos"))]
        if stop_file.is_some() {
            return Err("watchdog stop observation is macOS-only".to_owned());
        }
        let shared = Arc::new(WatchShared::new());
        // macOS: register the directory watch BEFORE spawning, so an
        // unwatchable run directory fails the arm synchronously (never a
        // polling fallback) and the thread's pre-park existence check
        // already races no registration gap.
        #[cfg(target_os = "macos")]
        let (dir_watch, dir_cancel, marker_pin) = match &stop_file {
            Some(file) => {
                use std::os::unix::ffi::OsStrExt;
                let dir = file
                    .parent()
                    .filter(|path| !path.as_os_str().is_empty())
                    .ok_or_else(|| "watchdog stop file has no run directory".to_owned())?;
                let (watch, cancel) = crate::ffi::DirWatch::new(dir)?;
                let marker = file
                    .file_name()
                    .and_then(|name| std::ffi::CString::new(name.as_bytes()).ok())
                    .ok_or_else(|| "watchdog stop marker name invalid".to_owned())?;
                let pin = (watch.pinned_dir()?, marker.clone());
                (
                    Some(StopWatch {
                        watch,
                        dir: dir.to_owned(),
                        marker,
                    }),
                    Some(cancel),
                    Some(pin),
                )
            }
            None => (None, None, None),
        };
        let started = Instant::now();
        let absolute = lifetime.map(|limit| started + limit);
        let thread_shared = Arc::clone(&shared);
        let thread = std::thread::Builder::new()
            .name("hard-lifetime-watchdog".to_owned())
            .spawn(move || {
                #[cfg(target_os = "macos")]
                if let Some(watch) = dir_watch {
                    macos_stop_loop(
                        watch,
                        absolute,
                        stop_limit,
                        on_stop,
                        Arc::clone(&thread_shared),
                        on_expiry,
                    );
                    return;
                }
                #[cfg(not(target_os = "macos"))]
                drop(on_stop);
                // Without a stop watch a lifetime always exists (checked
                // at arm time); on macOS the stop branch above took the
                // watch case, so this is the pure-lifetime path.
                let absolute = absolute.expect("lifetime without stop watch");
                portable_loop(absolute, thread_shared, on_expiry);
            })
            .map_err(|e| format!("watchdog spawn: {e}"))?;
        let mut watchdog = Self {
            shared,
            thread: Some(thread),
            #[cfg(target_os = "macos")]
            dir_cancel: None,
            #[cfg(target_os = "macos")]
            marker_pin: None,
        };
        #[cfg(target_os = "macos")]
        {
            watchdog.dir_cancel = dir_cancel;
            watchdog.marker_pin = marker_pin;
        }
        Ok(watchdog)
    }

    pub fn disarm(&mut self) {
        // Flag first (under the condvar mutex, so a portable parker can
        // never miss the notify between check and sleep), then wake
        // whichever wait the thread is parked in, then join.
        *self
            .shared
            .cancelled
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = true;
        self.shared.cvar.notify_all();
        #[cfg(target_os = "macos")]
        if let Some(cancel) = &self.dir_cancel {
            cancel.wake();
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn next_deadline(absolute: Option<Instant>, stop: Option<Instant>) -> Option<Instant> {
    match (absolute, stop) {
        (Some(a), Some(s)) => Some(a.min(s)),
        (Some(a), None) => Some(a),
        (None, Some(s)) => Some(s),
        (None, None) => None,
    }
}

/// macOS stop-file loop: parks in `kevent` on the owned run directory
/// (plus the cancel pipe) with the nearest deadline as the only
/// timeout. The marker is read through the pinned directory fd
/// (`fstatat`, nofollow, regular file only) before the first park and
/// after every wake, so a replacement directory at the same path can
/// never present its marker as this run's — there is no path-based
/// check to race. A wake whose path no longer names the pinned
/// directory, or a failed wait, is watcher loss and fails dirty
/// through `on_expiry` — the deadline is never silently dropped. Once
/// stop is observed, further directory state is irrelevant: only the
/// stop/absolute deadlines remain.
#[cfg(target_os = "macos")]
fn macos_stop_loop(
    StopWatch { watch, dir, marker }: StopWatch,
    absolute: Option<Instant>,
    stop_limit: Option<Duration>,
    on_stop: Option<StopCallback>,
    shared: Arc<WatchShared>,
    on_expiry: impl FnOnce(),
) {
    let mut observed = false;
    let mut stop_deadline: Option<Instant> = None;
    loop {
        if shared.is_cancelled() {
            return;
        }
        if !observed && watch.marker_present(&marker) {
            observed = true;
            shared.stop_observed.store(true, Ordering::SeqCst);
            if let Some(callback) = &on_stop {
                callback();
            }
            stop_deadline = stop_limit.map(|limit| Instant::now() + limit);
        }
        let next = next_deadline(absolute, stop_deadline);
        if next.is_some_and(|end| Instant::now() >= end) {
            if !shared.is_cancelled() {
                on_expiry();
            }
            return;
        }
        let timeout = next.map(|end| end.saturating_duration_since(Instant::now()));
        match watch.wait(timeout) {
            Ok(crate::ffi::DirWait::Changed) => {
                if !observed && !watch.path_is_watched(&dir) {
                    eprintln!(
                        "watchdog stop watch lost: run directory is no longer the exact watched directory; forcing dirty exit"
                    );
                    if !shared.is_cancelled() {
                        on_expiry();
                    }
                    return;
                }
            }
            Ok(_) => {}
            Err(error) => {
                eprintln!("watchdog stop watch failed: {error}; forcing dirty exit");
                if !shared.is_cancelled() {
                    on_expiry();
                }
                return;
            }
        }
    }
}

/// Portable pure-lifetime loop: condvar park for the exact remaining
/// duration, re-checking cancel and expiry on every wake. There is no
/// slice and no poll: disarm's notify lands immediately, and a spurious
/// wake simply re-parks within the same remaining duration.
fn portable_loop(absolute: Instant, shared: Arc<WatchShared>, on_expiry: impl FnOnce()) {
    let mut guard = shared
        .cancelled
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    loop {
        if *guard {
            return;
        }
        if Instant::now() >= absolute {
            drop(guard);
            on_expiry();
            return;
        }
        let (next_guard, _) = shared
            .cvar
            .wait_timeout(guard, absolute.saturating_duration_since(Instant::now()))
            .unwrap_or_else(|poison| poison.into_inner());
        guard = next_guard;
    }
}

fn dirty_exit() {
    eprintln!(
        "hard lifetime or stop deadline exceeded; forcing dirty exit (windows left in place)"
    );
    std::process::exit(1);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disarm_cancels_before_the_limit() {
        let mut watchdog = Watchdog::arm(Duration::from_secs(60)).expect("arm");
        let started = Instant::now();
        watchdog.disarm();
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "disarm must wake the parked waiter immediately, not at the deadline"
        );
    }

    #[test]
    fn drop_disarms_without_explicit_call() {
        {
            let _watchdog = Watchdog::arm(Duration::from_secs(60)).expect("arm");
        }
    }

    #[test]
    fn lifetime_deadline_fires_exactly_once() {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut watchdog = Watchdog::start(
            Some(Duration::from_millis(20)),
            None,
            None,
            None,
            move || {
                let _ = tx.send(());
            },
        )
        .expect("arm");
        rx.recv_timeout(Duration::from_secs(2))
            .expect("lifetime deadline");
        assert!(
            rx.recv_timeout(Duration::from_millis(150)).is_err(),
            "expiry must fire once, then the watcher thread exits"
        );
        watchdog.disarm();
    }

    /// Test-only temporary identity: portable uniqueness from time, PID,
    /// and an atomic counter. This is not a live process nonce, so it
    /// must not use the product CSPRNG (`mint_nonce` fails closed where
    /// `/dev/urandom` is absent, e.g. Windows).
    #[cfg(target_os = "macos")]
    fn temp_run_dir() -> (PathBuf, PathBuf) {
        static TMP_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let unique = format!(
            "{}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0),
            TMP_COUNTER.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
        );
        let dir = std::env::temp_dir().join(format!("omnitiler-watchdog-{unique}"));
        std::fs::create_dir(&dir).expect("temporary directory");
        let stop = dir.join("stop-requested");
        (dir, stop)
    }

    #[cfg(target_os = "macos")]
    fn cleanup(dir: &PathBuf, stop: &PathBuf) {
        let _ = std::fs::remove_file(stop);
        let _ = std::fs::remove_dir(dir);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn stop_watcher_expires_without_controller_pumping() {
        let (dir, stop) = temp_run_dir();
        let (tx, rx) = std::sync::mpsc::channel();
        let mut watcher = Watchdog::start(
            None,
            Some(stop.clone()),
            Some(Duration::from_millis(20)),
            None,
            move || {
                let _ = tx.send(());
            },
        )
        .expect("watcher");
        assert!(rx.recv_timeout(Duration::from_millis(150)).is_err());
        std::fs::write(&stop, []).expect("stop request");
        // No controller turn drives this: the independent owner observes stop.
        rx.recv_timeout(Duration::from_secs(2))
            .expect("stop deadline");
        assert!(
            watcher.stop_observed(),
            "sticky stop read after observation"
        );
        watcher.disarm();
        cleanup(&dir, &stop);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn stop_created_before_park_is_observed_with_its_deadline() {
        let (dir, stop) = temp_run_dir();
        // The flag exists before arming: registration happens inside
        // `start`, the pre-park check must still observe it.
        std::fs::write(&stop, []).expect("pre-created stop request");
        let (stop_tx, stop_rx) = std::sync::mpsc::channel();
        let (tx, rx) = std::sync::mpsc::channel();
        let mut watcher = Watchdog::start(
            None,
            Some(stop.clone()),
            Some(Duration::from_millis(20)),
            Some(Arc::new(move || {
                let _ = stop_tx.send(());
            })),
            move || {
                let _ = tx.send(());
            },
        )
        .expect("watcher");
        stop_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("pre-existing stop fires the callback");
        rx.recv_timeout(Duration::from_secs(2))
            .expect("pre-existing stop arms its deadline");
        watcher.disarm();
        cleanup(&dir, &stop);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn stop_after_park_pokes_once_and_observe_only_keeps_lifetime() {
        let (dir, stop) = temp_run_dir();
        let (stop_tx, stop_rx) = std::sync::mpsc::channel();
        let (tx, rx) = std::sync::mpsc::channel();
        // Bounded semantics: absolute lifetime only, no stop limit.
        let mut watcher = Watchdog::start(
            Some(Duration::from_secs(60)),
            Some(stop.clone()),
            None,
            Some(Arc::new(move || {
                let _ = stop_tx.send(());
            })),
            move || {
                let _ = tx.send(());
            },
        )
        .expect("watcher");
        assert!(
            stop_rx.recv_timeout(Duration::from_millis(150)).is_err(),
            "no callback before the stop file exists"
        );
        assert!(!watcher.stop_observed());
        std::fs::write(&stop, []).expect("stop request");
        stop_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("parked watcher observes the created stop file");
        assert!(
            watcher.stop_observed(),
            "sticky stop read after observation"
        );
        assert!(
            rx.recv_timeout(Duration::from_millis(200)).is_err(),
            "observe-only stop must not newly force expiry (bounded run)"
        );
        let started = Instant::now();
        watcher.disarm();
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "disarm must cancel a parked stop watcher immediately"
        );
        assert!(
            rx.recv_timeout(Duration::from_millis(150)).is_err(),
            "no expiry may fire after disarm"
        );
        cleanup(&dir, &stop);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn cancel_wakes_parked_stop_watcher_without_expiry() {
        let (dir, stop) = temp_run_dir();
        let (tx, rx) = std::sync::mpsc::channel();
        let mut watcher = Watchdog::start(
            None,
            Some(stop.clone()),
            Some(Duration::from_secs(60)),
            None,
            move || {
                let _ = tx.send(());
            },
        )
        .expect("watcher");
        let started = Instant::now();
        watcher.disarm();
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "cancel must wake the parked stop wait (pipe), not the 60s deadline"
        );
        assert!(
            rx.recv_timeout(Duration::from_millis(150)).is_err(),
            "cancelled watcher never expires"
        );
        cleanup(&dir, &stop);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn symlink_marker_is_never_observed() {
        let (dir, stop) = temp_run_dir();
        let target = dir.join("real-target");
        std::fs::write(&target, []).expect("symlink target");
        std::os::unix::fs::symlink(&target, &stop).expect("symlink marker");
        let (stop_tx, stop_rx) = std::sync::mpsc::channel();
        let (tx, rx) = std::sync::mpsc::channel();
        let mut watcher = Watchdog::start(
            None,
            Some(stop.clone()),
            Some(Duration::from_secs(60)),
            Some(Arc::new(move || {
                let _ = stop_tx.send(());
            })),
            move || {
                let _ = tx.send(());
            },
        )
        .expect("watcher");
        assert!(
            stop_rx.recv_timeout(Duration::from_millis(250)).is_err(),
            "symlink marker must not fire the callback (nofollow)"
        );
        assert!(
            rx.recv_timeout(Duration::from_millis(50)).is_err(),
            "symlink marker must not arm the stop deadline"
        );
        assert!(!watcher.stop_observed());
        assert!(
            !watcher.stop_requested(),
            "pin-validated read rejects symlink"
        );
        watcher.disarm();
        let _ = std::fs::remove_file(&target);
        cleanup(&dir, &stop);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn replaced_directory_fails_dirty_and_is_never_followed() {
        let (dir, stop) = temp_run_dir();
        let moved = dir.with_extension("moved");
        let (stop_tx, stop_rx) = std::sync::mpsc::channel();
        let (tx, rx) = std::sync::mpsc::channel();
        let mut watcher = Watchdog::start(
            None,
            Some(stop.clone()),
            Some(Duration::from_secs(60)),
            Some(Arc::new(move || {
                let _ = stop_tx.send(());
            })),
            move || {
                let _ = tx.send(());
            },
        )
        .expect("watcher");
        // Replace the pinned inode at the same path and publish stop
        // inside the replacement: the watcher must fail dirty (watcher
        // loss), never follow the replacement as the exact run.
        std::fs::rename(&dir, &moved).expect("rename run dir away");
        std::fs::create_dir(&dir).expect("replacement run dir");
        std::fs::write(&stop, []).expect("stop in replacement");
        rx.recv_timeout(Duration::from_secs(2))
            .expect("replaced directory is explicit dirty failure");
        assert!(
            stop_rx.recv_timeout(Duration::from_millis(150)).is_err(),
            "replacement stop must not fire the exact-run callback"
        );
        assert!(!watcher.stop_observed());
        watcher.disarm();
        cleanup(&dir, &stop);
        let _ = std::fs::remove_dir(&moved);
    }
}
