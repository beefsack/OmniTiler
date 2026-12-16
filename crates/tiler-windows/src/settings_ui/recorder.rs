#![forbid(unsafe_code)]
//! Relayed chord recorder for the binding editor (Settings UI side).
//!
//! One short-lived worker thread owns every blocking pipe call
//! (`Begin`/`End`/drain); the UI thread only starts the session, asks it
//! to cancel, and picks up the finished outcome when the worker posts
//! its dedicated wake message to the owned window (command entry is the
//! sole backstop for a wake dropped during an owned modal). The worker
//! never polls: it blocks on a condvar whose wakeups are the
//! recorded-key handler, the disconnect handler, a cancel request, or
//! the single lease-length deadline — except while a pipe call itself
//! blocks (connect waits on the kernel WaitNamedPipe budget; a Begin
//! reply waits on the daemon), during which cancellation only takes
//! effect when the call returns. The window keeps the single handle
//! until that worker publishes its outcome, so rapid start/cancel can
//! never accumulate detached workers behind a blocking call: re-arm is
//! refused until the prior attempt is drained. Publication happens
//! only after all transport cleanup, and the UI side never joins —
//! taking the outcome detaches the worker's post-publication tail
//! (the payload-free wake post and thread exit) by dropping the
//! handle; a late wake then drains nothing.
//!
//! Boundary (D4.1): the daemon relays only chords its classifier already
//! consumed as bound Win chords (verified foreground + lease, relayed
//! mode only). Unbound, OS-grabbed, or offline presses never reach this
//! module, so the manual editor beside the Record button stays the
//! fallback for everything else, and a recorded chord lands in that same
//! editor with the same staged (unsaved-until-Apply) semantics as a
//! typed chord. No key identity is ever logged: outcomes carry static
//! status text, and the chord text itself only appears in the editor the
//! user asked to fill.

use std::num::NonZeroU64;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::HWND;

use tiler_settings::daemon_control::{
    CapturePauseMode, DaemonControlClient, RecordedKeyEventV1, RecordedKeyV1,
};

use crate::daemon_control_pipe::PipeDaemonControlClient;
use crate::settings::{Chord, render_chord};

/// Lease length for one recording attempt: the wire maximum, so a single
/// bounded wait covers the whole attempt with no renewal traffic.
pub(super) const RECORDING_TTL_MS: u32 = 10_000;

/// Terminal result of one recording attempt. `Recorded` carries the
/// canonical chord text for the manual editor; every other variant is a
/// plain fallback signal. Status text never echoes a chord.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum RecorderOutcome {
    Recorded(String),
    Cancelled,
    TimedOut,
    Offline,
    Unavailable,
    UnsupportedMode,
}

impl RecorderOutcome {
    /// Static status-line text for the outcome (no key identity).
    #[must_use]
    pub(super) const fn status_text(&self) -> &'static str {
        match self {
            Self::Recorded(_) => {
                "Recorded chord placed in the editor (unsaved). Press Set rebind to stage it, then Apply to save; type manually to override."
            }
            Self::Cancelled => {
                "Recording cancelled. Type the chord manually in the editor if needed."
            }
            Self::TimedOut => {
                "No relayed chord arrived in time. Only an already-bound Win chord is relayed; type the chord manually instead."
            }
            Self::Offline => {
                "Daemon control pipe unavailable (offline or disconnected); recording skipped. Type the chord manually instead."
            }
            Self::Unavailable => {
                "Recording was refused or failed. Type the chord manually instead."
            }
            Self::UnsupportedMode => {
                "Daemon did not offer relayed capture. Type the chord manually instead."
            }
        }
    }
}

#[derive(Default)]
struct RecorderFlags {
    cancelled: bool,
    disconnected: bool,
    /// Bumped (under this mutex) by every recorded-key wake. Bridges
    /// the client queue — drained outside the lock — to the condvar:
    /// the worker snapshots it before draining and re-checks it before
    /// waiting, closing the lost-wakeup window between the two.
    wake_seq: u64,
}

struct RecorderShared {
    flags: Mutex<RecorderFlags>,
    ready: Condvar,
    outcome: Mutex<Option<RecorderOutcome>>,
    /// Owned Settings window handle (`0` = none) the worker posts its
    /// finish wake to. Immutable for the attempt's life.
    wake_hwnd: usize,
    /// Cleared before the window is destroyed (and on handle drop), so a
    /// finishing worker stops posting to a dying instance.
    wake_enabled: AtomicBool,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// Handle to the one live recording attempt (at most one per window).
/// `App` retains the handle until the worker publishes its outcome
/// (all transport work already complete at that point), so rapid
/// start/cancel cannot pile up detached workers behind a blocking
/// Begin/connect. `take_finished` only observes the publication and
/// converts the outcome; it never joins — the publishing worker's
/// remaining tail is just the payload-free `PostMessageW` and thread
/// exit, and the handle is dropped (detaching that completed-transport
/// worker) as soon as the outcome is consumed. A late wake posted
/// after the handle is gone is harmless: it drains nothing.
pub(super) struct RecorderHandle {
    shared: Arc<RecorderShared>,
}

impl RecorderHandle {
    pub(super) fn start(hwnd: HWND) -> Self {
        let shared = Arc::new(RecorderShared {
            flags: Mutex::new(RecorderFlags::default()),
            ready: Condvar::new(),
            outcome: Mutex::new(None),
            wake_hwnd: hwnd as usize,
            wake_enabled: AtomicBool::new(!hwnd.is_null()),
        });
        let worker_shared = shared.clone();
        // A spawn failure is an unavailable recorder, never a UI block:
        // publish the outcome immediately and spawn nothing.
        let spawned = std::thread::Builder::new()
            .name("omnitiler-settings-recorder".to_owned())
            .spawn(move || run_recorder(worker_shared))
            .is_ok();
        if !spawned {
            *lock(&shared.outcome) = Some(RecorderOutcome::Unavailable);
        }
        Self { shared }
    }

    /// Whether the attempt is still running (no outcome published yet).
    pub(super) fn is_active(&self) -> bool {
        lock(&self.shared.outcome).is_none()
    }

    /// Stop posting the finish wake (window destroying or handle gone).
    /// The worker checks this before every post; the outcome itself
    /// stays available to the window's backstop drains while it lives.
    pub(super) fn disable_wake(&self) {
        self.shared.wake_enabled.store(false, Ordering::SeqCst);
    }

    /// Signal cancellation. Never blocks on pipe I/O: the worker wakes,
    /// ends the lease on its own thread, and publishes `Cancelled`.
    pub(super) fn request_cancel(&self) {
        let mut flags = lock(&self.shared.flags);
        flags.cancelled = true;
        self.shared.ready.notify_all();
    }

    /// Take the finished outcome, if any, converting a published chord
    /// to `Cancelled` when a cancel (e.g. foreground loss via
    /// `WM_ACTIVATEAPP`) landed after publication but before this UI
    /// drain: cancellation wins over any pending result, so a stale
    /// recording can never stage a chord the user has moved away from.
    /// Never blocks: the outcome is published only after all transport
    /// cleanup, and this thread is not joined on the UI thread — the
    /// caller drops the handle right after, detaching the worker's
    /// post-publication tail (wake post + thread exit).
    pub(super) fn take_finished(&mut self) -> Option<RecorderOutcome> {
        let outcome = lock(&self.shared.outcome).take()?;
        if lock(&self.shared.flags).cancelled && matches!(outcome, RecorderOutcome::Recorded(_)) {
            return Some(RecorderOutcome::Cancelled);
        }
        Some(outcome)
    }
}

impl Drop for RecorderHandle {
    fn drop(&mut self) {
        self.disable_wake();
        self.request_cancel();
    }
}

fn wake(shared: &RecorderShared) {
    // Bump the sequence under the flags lock, then notify: the worker
    // snapshots the sequence under the same lock before draining the
    // (unlocked) client queue and re-checks it under the lock before
    // `wait_timeout`, which releases the lock atomically with blocking.
    // A wake arriving after an empty drain therefore either lands
    // while the worker waits (notify) or changes the sequence the
    // pre-wait re-check observes (redrain) — never neither.
    let mut flags = lock(&shared.flags);
    flags.wake_seq = flags.wake_seq.wrapping_add(1);
    shared.ready.notify_all();
}

fn run_recorder(shared: Arc<RecorderShared>) {
    let outcome = run_session(shared.clone());
    *lock(&shared.outcome) = Some(outcome);
    // Wake the UI thread to drain the outcome. The post carries no
    // payload and mutates no app state here; the window procedure
    // drains under its checked borrow. Skipped once wake is disabled
    // (window destroying) or no window was supplied.
    if shared.wake_enabled.load(Ordering::SeqCst) && shared.wake_hwnd != 0 {
        let _ = crate::ffi::settings_window::post_recorder_wake(shared.wake_hwnd);
    }
}

fn run_session(shared: Arc<RecorderShared>) -> RecorderOutcome {
    let client = match PipeDaemonControlClient::connect_default() {
        Ok(client) => client,
        Err(_) => return RecorderOutcome::Offline,
    };
    // Register wake handlers before Begin: the recorded-key handler is
    // invoked by the reader thread only after a valid key was enqueued
    // (and locks released); it merely wakes this worker, which then
    // drains the accepted record off the UI thread.
    let wake_shared = shared.clone();
    client.set_recorded_key_handler(Some(Arc::new(move || wake(&wake_shared))));
    let disc_shared = shared.clone();
    client.set_disconnect_handler(Some(Arc::new(move || {
        lock(&disc_shared.flags).disconnected = true;
        disc_shared.ready.notify_all();
    })));

    let lease_id = next_lease_id();
    let begin = client.begin_capture_pause(std::process::id(), lease_id, RECORDING_TTL_MS);
    // A cancel requested while Begin blocked lands here: end the fresh
    // lease immediately (this thread) instead of recording. Cancel
    // outranks disconnect/error because the user explicitly stopped.
    if lock(&shared.flags).cancelled {
        if begin.is_ok() {
            let _ = client.end_capture_pause(lease_id);
        }
        clear_handlers(&client);
        client.close();
        return RecorderOutcome::Cancelled;
    }
    let mode = match begin {
        Ok(mode) => mode,
        Err(_) => {
            clear_handlers(&client);
            client.close();
            return finish_disconnected(
                &shared,
                RecorderOutcome::Offline,
                RecorderOutcome::Unavailable,
            );
        }
    };
    if lock(&shared.flags).disconnected {
        clear_handlers(&client);
        client.close();
        return RecorderOutcome::Offline;
    }
    if mode != CapturePauseMode::Relayed {
        let _ = client.end_capture_pause(lease_id);
        clear_handlers(&client);
        client.close();
        return RecorderOutcome::UnsupportedMode;
    }

    let deadline = Instant::now() + Duration::from_millis(u64::from(RECORDING_TTL_MS));
    let outcome = wait_for_recorded_chord(&shared, deadline, || {
        // Drain every accepted record queued for this lease; the first
        // convertible chord wins. Unconvertible presses (modifier-only,
        // non-Win, unknown key) are ignored and recording continues.
        let mut recorded = None;
        while let Some(event) = client.poll_recorded_key_event() {
            if !event.is_for_lease(lease_id) {
                continue;
            }
            if let Some(chord) = chord_text_for_event(&event) {
                recorded = Some(chord);
                break;
            }
        }
        recorded
    });

    // End the lease on this worker thread (never the UI thread), except
    // after a disconnect where the connection is already gone and an End
    // would only reconnect to a dead lease.
    let disconnected = lock(&shared.flags).disconnected;
    if !disconnected {
        let _ = client.end_capture_pause(lease_id);
    }
    clear_handlers(&client);
    client.close();
    outcome
}

/// Wait loop for one recording attempt: `drain` returns the first
/// convertible chord queued for the lease (`None` when a drain found
/// nothing convertible), then the worker blocks on `ready` until a
/// wake, cancellation, disconnect, or the deadline. Returns the
/// attempt's terminal outcome.
fn wait_for_recorded_chord<F>(
    shared: &RecorderShared,
    deadline: Instant,
    mut drain: F,
) -> RecorderOutcome
where
    F: FnMut() -> Option<String>,
{
    loop {
        // Snapshot the wake sequence under `flags` before draining:
        // the drain reads the client queue outside this lock, so a
        // recorded key enqueued and woken during the drain shows up
        // here only as a sequence change.
        let wake_snapshot = {
            let flags = lock(&shared.flags);
            if flags.cancelled {
                return RecorderOutcome::Cancelled;
            }
            if flags.disconnected {
                return RecorderOutcome::Offline;
            }
            flags.wake_seq
        };
        if let Some(chord) = drain() {
            return RecorderOutcome::Recorded(chord);
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return RecorderOutcome::TimedOut;
        }
        // Single bounded block (no polling loop): wakes on recorded key,
        // disconnect, cancel, or lease deadline, then re-checks. A wake
        // that landed during the drain (sequence changed) skips the
        // wait entirely and redrains above, so its notify is never lost.
        let flags = lock(&shared.flags);
        if flags.cancelled || flags.disconnected {
            continue;
        }
        if flags.wake_seq != wake_snapshot {
            continue;
        }
        match shared.ready.wait_timeout(flags, remaining) {
            Ok(_) => {}
            Err(poisoned) => {
                let _ = poisoned.into_inner();
            }
        }
    }
}

fn finish_disconnected(
    shared: &RecorderShared,
    disconnected: RecorderOutcome,
    connected: RecorderOutcome,
) -> RecorderOutcome {
    if lock(&shared.flags).disconnected {
        disconnected
    } else {
        connected
    }
}

fn clear_handlers(client: &PipeDaemonControlClient) {
    client.set_recorded_key_handler(None);
    client.set_disconnect_handler(None);
}

static NEXT_LEASE_ID: AtomicU64 = AtomicU64::new(1);

fn next_lease_id() -> NonZeroU64 {
    loop {
        let value = NEXT_LEASE_ID.fetch_add(1, Ordering::SeqCst);
        if let Some(lease_id) = NonZeroU64::new(value) {
            return lease_id;
        }
    }
}

/// Canonical chord text for one relayed event, or `None` when the press
/// cannot name a bindable Win chord (non-Win, modifier-only, unknown or
/// non-Windows key, or the unshifted Win+L lock chord). Pure: no I/O.
#[must_use]
pub(super) fn chord_text_for_event(event: &RecordedKeyEventV1) -> Option<String> {
    let RecordedKeyV1::Windows {
        vk_code, modifiers, ..
    } = &event.key
    else {
        return None;
    };
    if !modifiers.super_or_cmd {
        return None;
    }
    let key_name = key_name_for_vk(*vk_code)?;
    let chord = Chord {
        shift: modifiers.shift,
        alt: modifiers.alt_or_opt,
        ctrl: modifiers.ctrl,
        vk: *vk_code,
        key_name,
    };
    if crate::settings::is_lock_chord(&chord) {
        return None;
    }
    Some(render_chord(&chord))
}

/// Canonical key name for a virtual key: the exact inverse of
/// [`crate::settings::vk_for_key_name`] over the bindable key set
/// (letters, digits, F1–F24, arrows, Tab). Anything else is unbindable.
#[must_use]
pub(super) fn key_name_for_vk(vk: u32) -> Option<&'static str> {
    match vk {
        0x09 => Some("Tab"),
        37 => Some("Left"),
        38 => Some("Up"),
        39 => Some("Right"),
        40 => Some("Down"),
        0x30..=0x39 => {
            const DIGITS: [&str; 10] = ["0", "1", "2", "3", "4", "5", "6", "7", "8", "9"];
            Some(DIGITS[(vk - 0x30) as usize])
        }
        0x41..=0x5A => {
            const LETTERS: [&str; 26] = [
                "A", "B", "C", "D", "E", "F", "G", "H", "I", "J", "K", "L", "M", "N", "O", "P",
                "Q", "R", "S", "T", "U", "V", "W", "X", "Y", "Z",
            ];
            Some(LETTERS[(vk - 0x41) as usize])
        }
        0x70..=0x87 => {
            const FNAMES: [&str; 24] = [
                "F1", "F2", "F3", "F4", "F5", "F6", "F7", "F8", "F9", "F10", "F11", "F12", "F13",
                "F14", "F15", "F16", "F17", "F18", "F19", "F20", "F21", "F22", "F23", "F24",
            ];
            Some(FNAMES[(vk - 0x70) as usize])
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tiler_settings::daemon_control::KeyModifiersV1;

    fn win_event(vk: u32, shift: bool, ctrl: bool, alt: bool) -> RecordedKeyEventV1 {
        RecordedKeyEventV1 {
            lease_id: NonZeroU64::new(7).expect("nonzero"),
            key: RecordedKeyV1::Windows {
                scan_code: 0,
                vk_code: vk,
                extended: false,
                modifiers: KeyModifiersV1 {
                    super_or_cmd: true,
                    ctrl,
                    alt_or_opt: alt,
                    shift,
                },
                base_char: None,
            },
        }
    }

    #[test]
    fn vk_mapping_round_trips_every_bindable_key_name() {
        let mut names: Vec<String> = (b'A'..=b'Z').map(|b| (b as char).to_string()).collect();
        names.extend((b'0'..=b'9').map(|b| (b as char).to_string()));
        names.extend((1..=24).map(|n| format!("F{n}")));
        names.extend(["Left", "Up", "Right", "Down", "Tab"].map(str::to_owned));
        for name in &names {
            let (vk, canonical) =
                crate::settings::vk_for_key_name(name).expect("bindable key name");
            assert_eq!(key_name_for_vk(vk), Some(canonical), "{name}");
        }
    }

    #[test]
    fn recorded_win_chords_render_canonically() {
        // Win+A, Win+Shift+Left, Win+Ctrl+Alt+F11.
        assert_eq!(
            chord_text_for_event(&win_event(0x41, false, false, false)).as_deref(),
            Some("Win+A")
        );
        assert_eq!(
            chord_text_for_event(&win_event(37, true, false, false)).as_deref(),
            Some("Win+Shift+Left")
        );
        assert_eq!(
            chord_text_for_event(&win_event(0x7A, false, true, true)).as_deref(),
            Some("Win+Alt+Ctrl+F11")
        );
    }

    #[test]
    fn non_win_and_unbindable_presses_are_ignored() {
        // No Win modifier: never a bindable target.
        let mut event = win_event(0x41, false, false, false);
        if let RecordedKeyV1::Windows { modifiers, .. } = &mut event.key {
            modifiers.super_or_cmd = false;
        }
        assert_eq!(chord_text_for_event(&event), None);
        // Modifier-only press (Ctrl) and unknown keys name no chord.
        assert_eq!(
            chord_text_for_event(&win_event(0x11, false, true, false)),
            None
        );
        assert_eq!(
            chord_text_for_event(&win_event(0xFF, false, false, false)),
            None
        );
        // Unshifted Win+L is the OS lock chord and can never be staged.
        assert_eq!(
            chord_text_for_event(&win_event(0x4C, false, false, false)),
            None
        );
        assert_eq!(
            chord_text_for_event(&win_event(0x4C, true, false, false)).as_deref(),
            Some("Win+Shift+L")
        );
        // Non-Windows recorded keys never convert on this platform.
        let macos = RecordedKeyEventV1 {
            lease_id: NonZeroU64::new(7).expect("nonzero"),
            key: RecordedKeyV1::Macos {
                cg_keycode: 0,
                modifiers: KeyModifiersV1 {
                    super_or_cmd: true,
                    ctrl: false,
                    alt_or_opt: false,
                    shift: false,
                },
                base_char: Some('a'),
            },
        };
        assert_eq!(chord_text_for_event(&macos), None);
    }

    #[test]
    fn outcome_status_never_echoes_the_chord() {
        let recorded = RecorderOutcome::Recorded("Win+Ctrl+Q".to_owned());
        assert!(!recorded.status_text().contains("Win+Ctrl+Q"));
        for outcome in [
            RecorderOutcome::Cancelled,
            RecorderOutcome::TimedOut,
            RecorderOutcome::Offline,
            RecorderOutcome::Unavailable,
            RecorderOutcome::UnsupportedMode,
        ] {
            assert!(
                outcome.status_text().contains("manually"),
                "{outcome:?} must keep the manual fallback visible"
            );
        }
    }

    #[test]
    fn cancel_after_publication_invalidates_a_pending_recording() {
        // The exact race: the worker published `Recorded` (and may
        // already have posted its wake), then foreground loss cancelled
        // before the UI-thread drain. The drain must convert it.
        let mut handle = RecorderHandle {
            shared: Arc::new(RecorderShared {
                flags: Mutex::new(RecorderFlags {
                    cancelled: true,
                    disconnected: false,
                    wake_seq: 0,
                }),
                ready: Condvar::new(),
                outcome: Mutex::new(Some(RecorderOutcome::Recorded("Win+A".to_owned()))),
                wake_hwnd: 0,
                wake_enabled: AtomicBool::new(false),
            }),
        };
        assert_eq!(
            handle.take_finished(),
            Some(RecorderOutcome::Cancelled),
            "a late cancel wins over a published chord"
        );

        // Without the cancel, the published chord survives untouched.
        let mut live = RecorderHandle {
            shared: Arc::new(RecorderShared {
                flags: Mutex::new(RecorderFlags::default()),
                ready: Condvar::new(),
                outcome: Mutex::new(Some(RecorderOutcome::Recorded("Win+A".to_owned()))),
                wake_hwnd: 0,
                wake_enabled: AtomicBool::new(false),
            }),
        };
        assert_eq!(
            live.take_finished(),
            Some(RecorderOutcome::Recorded("Win+A".to_owned()))
        );

        // Cancel only rewrites recordings; a published failure outcome
        // is reported as-is.
        let mut failed = RecorderHandle {
            shared: Arc::new(RecorderShared {
                flags: Mutex::new(RecorderFlags {
                    cancelled: true,
                    disconnected: false,
                    wake_seq: 0,
                }),
                ready: Condvar::new(),
                outcome: Mutex::new(Some(RecorderOutcome::Offline)),
                wake_hwnd: 0,
                wake_enabled: AtomicBool::new(false),
            }),
        };
        assert_eq!(failed.take_finished(), Some(RecorderOutcome::Offline));
    }

    #[test]
    fn lease_ids_are_nonzero_and_distinct() {
        let first = next_lease_id();
        let second = next_lease_id();
        assert_ne!(first, second);
        assert!(first.get() > 0 && second.get() > 0);
    }

    #[test]
    fn recorded_key_arriving_between_empty_drain_and_wait_is_not_lost() {
        use std::sync::atomic::AtomicUsize;
        use std::sync::mpsc;

        // Watchdog only: synchronization below is channel-ordered (no
        // sleeps, no polling). Correct code redrains immediately after
        // the release; a lost wake instead blocks in the wait until the
        // worker's far deadline, blowing this bound.
        const WATCHDOG: Duration = Duration::from_secs(5);

        let shared = Arc::new(RecorderShared {
            flags: Mutex::new(RecorderFlags::default()),
            ready: Condvar::new(),
            outcome: Mutex::new(None),
            wake_hwnd: 0,
            wake_enabled: AtomicBool::new(false),
        });
        let queued: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let drains = Arc::new(AtomicUsize::new(0));

        let (empty_tx, empty_rx) = mpsc::channel::<()>();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let (result_tx, result_rx) = mpsc::channel::<RecorderOutcome>();

        let worker_shared = Arc::clone(&shared);
        let worker_queued = Arc::clone(&queued);
        let worker_drains = Arc::clone(&drains);
        std::thread::spawn(move || {
            let mut first_drain = true;
            let outcome = wait_for_recorded_chord(
                &worker_shared,
                Instant::now() + Duration::from_secs(60),
                move || {
                    worker_drains.fetch_add(1, Ordering::SeqCst);
                    if first_drain {
                        first_drain = false;
                        // The queue is empty (nothing was ever queued
                        // before this drain). Pause here — the exact
                        // window between the empty drain and the wait —
                        // until the test has enqueued a key and woken
                        // the worker, then report the drain as empty.
                        let _ = empty_tx.send(());
                        let _ = release_rx.recv();
                        return None;
                    }
                    lock(&worker_queued).take()
                },
            );
            let _ = result_tx.send(outcome);
        });

        empty_rx
            .recv_timeout(WATCHDOG)
            .expect("worker must report its empty drain");
        // Reader-thread arrival precisely in the window: the valid key
        // is enqueued first, then the recorded-key handler wakes the
        // worker — both before the worker can wait.
        *lock(&queued) = Some("Win+A".to_owned());
        wake(&shared);
        release_tx.send(()).expect("worker is paused in its drain");

        let outcome = result_rx.recv_timeout(WATCHDOG).expect(
            "a key arriving between the empty drain and the wait must be drained at once, not lost until the deadline",
        );
        assert_eq!(outcome, RecorderOutcome::Recorded("Win+A".to_owned()));
        assert_eq!(
            drains.load(Ordering::SeqCst),
            2,
            "the woken worker must drain again instead of waiting"
        );
    }
}
