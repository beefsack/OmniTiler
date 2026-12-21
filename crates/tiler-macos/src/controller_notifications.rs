#![forbid(unsafe_code)]

//! Platform-free sticky controller-notification state: session/screen
//! lock, system sleep/wake, foreground activation, and app
//! launch/terminate kinds with separate host-gate, discovery, and
//! select-session-boundary takes. The only native surface is
//! the observer registration in [`crate::ffi`]; everything here is plain
//! atomics plus the shared [`crate::ffi::MainWakeSignal`] poke, so the
//! tile controller (and later an off-main input owner) can take turns
//! deterministically offline.
//!
//! Protocol (same causal shape as the main wake): [`ControllerNotificationState::mark`]
//! updates the hold causes first, then the sticky pending mask, then
//! signals the wake. A consumer snapshots the wake generation first,
//! takes its turn second, and parks only when nothing is pending — a
//! mark landing anywhere in that sequence is either taken on the same
//! pass or returns the park immediately. Notifications are wakes,
//! never verdicts: every consumer re-reads authoritative state (fresh
//! session dictionary, fresh frontmost, fresh running-apps list)
//! before acting.

use std::sync::Arc;
#[cfg(any(target_os = "macos", test))]
use std::sync::atomic::AtomicBool;
use std::sync::atomic::{AtomicU8, AtomicU32, Ordering};

use crate::ffi::MainWakeSignal;
#[cfg(any(target_os = "macos", test))]
use crate::ffi::SessionLock;

/// Distributed screen-lock notification name (window-server session
/// event on `NSDistributedNotificationCenter`): posts when the screen
/// locks. Pinned literal (no maintained binding names it); the macOS
/// observer registers exactly this name.
#[cfg(any(target_os = "macos", test))]
pub(crate) const SCREEN_LOCKED_NOTIFICATION: &str = "com.apple.screenIsLocked";

/// Distributed screen-unlock notification name (companion of
/// [`SCREEN_LOCKED_NOTIFICATION`]): posts when the screen unlocks.
#[cfg(any(target_os = "macos", test))]
pub(crate) const SCREEN_UNLOCKED_NOTIFICATION: &str = "com.apple.screenIsUnlocked";

/// One controller host-notification kind. Session/screen kinds demand a
/// fresh authoritative session re-read, foreground activation demands a
/// fresh frontmost re-read (the loginwindow gate), and launch/terminate
/// kinds demand a fresh running-apps discovery pass. The kinds carry no
/// payload: observers record the bit only.
#[cfg(any(target_os = "macos", test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ControllerNotificationKind {
    /// `NSWorkspaceSessionDidBecomeActiveNotification`.
    SessionBecameActive,
    /// `NSWorkspaceSessionDidResignActiveNotification`.
    SessionResignedActive,
    /// Distributed `com.apple.screenIsLocked`.
    ScreenLocked,
    /// Distributed `com.apple.screenIsUnlocked`.
    ScreenUnlocked,
    /// `NSWorkspaceWillSleepNotification`.
    WillSleep,
    /// `NSWorkspaceDidWakeNotification`.
    DidWake,
    /// `NSWorkspaceDidActivateApplicationNotification` (any app).
    ForegroundActivated,
    /// `NSWorkspaceDidLaunchApplicationNotification` (any app).
    AppLaunched,
    /// `NSWorkspaceDidTerminateApplicationNotification` (any app).
    AppTerminated,
}

#[cfg(any(target_os = "macos", test))]
impl ControllerNotificationKind {
    const fn bit(self) -> u32 {
        match self {
            Self::SessionBecameActive => 1 << 0,
            Self::SessionResignedActive => 1 << 1,
            Self::ScreenLocked => 1 << 2,
            Self::ScreenUnlocked => 1 << 3,
            Self::ForegroundActivated => 1 << 4,
            Self::AppLaunched => 1 << 5,
            Self::AppTerminated => 1 << 6,
            Self::WillSleep => 1 << 7,
            Self::DidWake => 1 << 8,
        }
    }
}

/// Host-gate mask: session, screen-lock, sleep/wake, and foreground
/// kinds. Taken and serviced separately from discovery so a gate-held
/// iteration never loses a discovery wake (and vice versa).
const HOST_GATE_MASK: u32 =
    (1 << 0) | (1 << 1) | (1 << 2) | (1 << 3) | (1 << 4) | (1 << 7) | (1 << 8);
/// Discovery mask: app launch/terminate kinds.
#[cfg(any(target_os = "macos", test))]
const DISCOVERY_MASK: u32 = (1 << 5) | (1 << 6);
/// Independent positive hold causes: session-resign (bit 0),
/// screen-lock (bit 1), and system-sleep (bit 3) hold admission
/// independently — became-active clears only bit 0, screen-unlock
/// only bit 1, did-wake only bit 3, so a release for one cause never
/// releases a hold still caused by another. Bit 2 marks that any
/// session-direction event has been seen (distinguishes no hint from
/// a released/active hint).
const SESSION_HELD: u8 = 1 << 0;
const SCREEN_HELD: u8 = 1 << 1;
const DIRECTION_SEEN: u8 = 1 << 2;
const SLEEP_HELD: u8 = 1 << 3;

/// Combined notification hold state: `Inactive` while any
/// independent hold cause (session resign, screen lock, or system
/// sleep) is outstanding, `Active` once a session-direction event
/// was seen and no cause holds. A hint only ever tightens admission:
/// it never overrides a fresh locked/unknown read (see
/// [`session_admission`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SessionHint {
    /// Session became active, screen unlocked, or system did wake
    /// most recently, with no hold cause outstanding.
    Active,
    /// Session resigned active, screen locked, or system will sleep
    /// most recently.
    Inactive,
}

/// Effective session admission over a fresh authoritative read plus the
/// latest notification hint: an `Inactive` hint refuses as `Locked`
/// even when the fresh dictionary still reads `Unlocked` (the lock
/// notification can arrive before the session dictionary updates, so a
/// stale unlocked read never admits effects), while any other hint
/// defers to the fresh read exactly (a stale unlock hint never
/// overrides a fresh `Locked`/`Unknown`).
#[cfg(any(target_os = "macos", test))]
#[must_use]
pub(crate) const fn session_admission(
    fresh: SessionLock,
    hint: Option<SessionHint>,
) -> SessionLock {
    match hint {
        Some(SessionHint::Inactive) => SessionLock::Locked,
        _ => fresh,
    }
}

/// Sticky controller-notification state shared between native observers
/// (main-thread registration in [`crate::ffi`], minimal callbacks) and
/// consumers: the tile main loop takes host-gate and discovery turns
/// separately. Clones share the one state; an off-main owner can clone
/// the state and wait on the wake it was built with (snapshot that
/// wake's generation — the one generation this protocol needs — then
/// take).
#[derive(Debug, Clone, Default)]
pub(crate) struct ControllerNotificationState {
    inner: Arc<ControllerNotificationInner>,
}

#[derive(Debug, Default)]
struct ControllerNotificationInner {
    pending: AtomicU32,
    /// Hold-cause bits ([`SESSION_HELD`]/[`SCREEN_HELD`]/
    /// [`DIRECTION_SEEN`]/[`SLEEP_HELD`]); combined held state derived
    /// by [`ControllerNotificationState::session_hint`].
    holds: AtomicU8,
    /// Sticky select-session boundary: set by every session-direction
    /// mark, cleared only by
    /// [`ControllerNotificationState::take_select_session_boundary`]
    /// (never by the host-gate take).
    #[cfg(any(target_os = "macos", test))]
    select_session_boundary: AtomicBool,
    #[cfg(any(target_os = "macos", test))]
    wake: MainWakeSignal,
}

impl ControllerNotificationState {
    /// State whose marks also poke the shared main wake (production
    /// install shape: the wake stays the transport, this state is the
    /// sticky truth).
    pub(crate) fn with_wake(wake: MainWakeSignal) -> Self {
        #[cfg(not(any(target_os = "macos", test)))]
        {
            drop(wake);
            Self::default()
        }
        #[cfg(any(target_os = "macos", test))]
        Self {
            inner: Arc::new(ControllerNotificationInner {
                wake,
                ..ControllerNotificationInner::default()
            }),
        }
    }

    /// Record one notification, fail-closed order: hold causes first
    /// (session/screen/sleep kinds only — each release clears only
    /// its own cause), then the sticky select-session boundary (every
    /// session-direction kind, releases included), then the sticky
    /// pending bit, then the wake signal — so a consumer woken by the
    /// signal always observes the holds, the boundary, and the bit
    /// already set. Minimal by construction (atomics plus one poke;
    /// never blocks on OS reads, never reads authoritative state).
    /// Generic foreground/discovery kinds never move the holds or the
    /// boundary.
    #[cfg(any(target_os = "macos", test))]
    pub(crate) fn mark(&self, kind: ControllerNotificationKind) {
        let session_boundary = matches!(
            kind,
            ControllerNotificationKind::SessionBecameActive
                | ControllerNotificationKind::SessionResignedActive
                | ControllerNotificationKind::ScreenLocked
                | ControllerNotificationKind::ScreenUnlocked
                | ControllerNotificationKind::WillSleep
                | ControllerNotificationKind::DidWake
        );
        match kind {
            ControllerNotificationKind::SessionResignedActive => {
                self.inner
                    .holds
                    .fetch_or(SESSION_HELD | DIRECTION_SEEN, Ordering::SeqCst);
            }
            ControllerNotificationKind::ScreenLocked => {
                self.inner
                    .holds
                    .fetch_or(SCREEN_HELD | DIRECTION_SEEN, Ordering::SeqCst);
            }
            ControllerNotificationKind::SessionBecameActive => {
                self.inner.holds.fetch_and(!SESSION_HELD, Ordering::SeqCst);
                self.inner.holds.fetch_or(DIRECTION_SEEN, Ordering::SeqCst);
            }
            ControllerNotificationKind::ScreenUnlocked => {
                self.inner.holds.fetch_and(!SCREEN_HELD, Ordering::SeqCst);
                self.inner.holds.fetch_or(DIRECTION_SEEN, Ordering::SeqCst);
            }
            ControllerNotificationKind::WillSleep => {
                self.inner
                    .holds
                    .fetch_or(SLEEP_HELD | DIRECTION_SEEN, Ordering::SeqCst);
            }
            ControllerNotificationKind::DidWake => {
                self.inner.holds.fetch_and(!SLEEP_HELD, Ordering::SeqCst);
                self.inner.holds.fetch_or(DIRECTION_SEEN, Ordering::SeqCst);
            }
            _ => {}
        }
        if session_boundary {
            self.inner
                .select_session_boundary
                .store(true, Ordering::SeqCst);
        }
        self.inner.pending.fetch_or(kind.bit(), Ordering::SeqCst);
        self.inner.wake.signal();
    }

    /// Take and clear only the host-gate bits
    /// (session/screen/sleep/foreground): true when a fresh host
    /// re-read is owed. Discovery bits stay pending for their own
    /// consumer, and the select-session boundary is never cleared
    /// here (see [`Self::take_select_session_boundary`]).
    #[must_use]
    pub(crate) fn take_host_gate(&self) -> bool {
        self.inner
            .pending
            .fetch_and(!HOST_GATE_MASK, Ordering::SeqCst)
            & HOST_GATE_MASK
            != 0
    }

    /// Take and clear the sticky select-session boundary: true
    /// exactly once per batch of session-direction marks (resign,
    /// lock, unlock, became-active, will-sleep, did-wake). Deliberately
    /// separate from [`Self::take_host_gate`] — a host-gate take never
    /// clears it — so a coalesced close/open pair (lock then unlock
    /// before any consumer runs, hold already cleared) and a
    /// standalone release/wake whose earlier close was missed still
    /// report the boundary and drop parked select work before any
    /// native effect.
    #[cfg(any(target_os = "macos", test))]
    #[must_use]
    pub(crate) fn take_select_session_boundary(&self) -> bool {
        self.inner
            .select_session_boundary
            .swap(false, Ordering::SeqCst)
    }

    /// Take and clear only the discovery bits (app launch/terminate):
    /// true when a discovery pass is owed.
    #[cfg(any(target_os = "macos", test))]
    #[must_use]
    pub(crate) fn take_discovery(&self) -> bool {
        self.inner
            .pending
            .fetch_and(!DISCOVERY_MASK, Ordering::SeqCst)
            & DISCOVERY_MASK
            != 0
    }

    /// Combined hold state (`None` before any session/screen/sleep
    /// notification; `Inactive` while any cause holds). Read
    /// alongside a fresh authoritative session read through
    /// [`session_admission`], never alone.
    #[must_use]
    pub(crate) fn session_hint(&self) -> Option<SessionHint> {
        let holds = self.inner.holds.load(Ordering::SeqCst);
        if holds & (SESSION_HELD | SCREEN_HELD | SLEEP_HELD) != 0 {
            Some(SessionHint::Inactive)
        } else if holds & DIRECTION_SEEN != 0 {
            Some(SessionHint::Active)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notifications_take_host_and_discovery_separately() {
        // Separate sticky takes: host-gate kinds coalesce into one true
        // take, discovery kinds stay pending across a host take (and
        // vice versa), clones share the state, and every mark pokes the
        // shared wake generation exactly once.
        let wake = MainWakeSignal::detached();
        let state = ControllerNotificationState::with_wake(wake.clone());
        assert_eq!(wake.generation(), 0);
        assert!(!state.take_host_gate());
        assert!(!state.take_discovery());
        let shared = state.clone();
        shared.mark(ControllerNotificationKind::ScreenLocked);
        shared.mark(ControllerNotificationKind::ScreenLocked);
        shared.mark(ControllerNotificationKind::AppLaunched);
        shared.mark(ControllerNotificationKind::ForegroundActivated);
        assert_eq!(wake.generation(), 4);
        assert!(state.take_host_gate());
        // The host take never consumes the discovery wake.
        assert!(!state.take_host_gate());
        assert!(state.take_discovery());
        assert!(!state.take_discovery());
    }

    #[test]
    fn notification_hint_and_admission_fail_closed() {
        // Latest session-direction event wins the hint; foreground and
        // discovery kinds never move it. Admission: an inactive hint
        // refuses Locked even over a still-unlocked fresh read (lock
        // arrived before the dictionary updated); an active/absent hint
        // defers to the fresh read exactly (stale unlock never admits).
        let state = ControllerNotificationState::default();
        assert_eq!(state.session_hint(), None);
        state.mark(ControllerNotificationKind::ForegroundActivated);
        state.mark(ControllerNotificationKind::AppTerminated);
        assert_eq!(state.session_hint(), None);
        state.mark(ControllerNotificationKind::ScreenLocked);
        assert_eq!(state.session_hint(), Some(SessionHint::Inactive));
        assert_eq!(
            session_admission(SessionLock::Unlocked, state.session_hint()),
            SessionLock::Locked,
            "dict-lagging unlock must not admit after a lock mark"
        );
        state.mark(ControllerNotificationKind::ScreenUnlocked);
        assert_eq!(state.session_hint(), Some(SessionHint::Active));
        assert_eq!(
            session_admission(SessionLock::Locked, state.session_hint()),
            SessionLock::Locked,
            "stale unlock hint never overrides a fresh locked read"
        );
        assert_eq!(
            session_admission(SessionLock::Unknown, state.session_hint()),
            SessionLock::Unknown
        );
        assert_eq!(
            session_admission(SessionLock::Unlocked, state.session_hint()),
            SessionLock::Unlocked
        );
        state.mark(ControllerNotificationKind::SessionResignedActive);
        assert_eq!(
            session_admission(SessionLock::Unlocked, state.session_hint()),
            SessionLock::Locked
        );
        state.mark(ControllerNotificationKind::SessionBecameActive);
        assert_eq!(state.session_hint(), Some(SessionHint::Active));
        // Independent hold causes: became-active releases only the
        // session-resign cause, screen-unlock only the screen-lock
        // cause — either cause alone keeps admission fail-closed, even
        // when the other direction event arrives first.
        state.mark(ControllerNotificationKind::ScreenLocked);
        state.mark(ControllerNotificationKind::SessionBecameActive);
        assert_eq!(state.session_hint(), Some(SessionHint::Inactive));
        assert_eq!(
            session_admission(SessionLock::Unlocked, state.session_hint()),
            SessionLock::Locked
        );
        state.mark(ControllerNotificationKind::ScreenUnlocked);
        assert_eq!(state.session_hint(), Some(SessionHint::Active));
        state.mark(ControllerNotificationKind::SessionResignedActive);
        state.mark(ControllerNotificationKind::ScreenUnlocked);
        assert_eq!(state.session_hint(), Some(SessionHint::Inactive));
        state.mark(ControllerNotificationKind::SessionBecameActive);
        assert_eq!(state.session_hint(), Some(SessionHint::Active));
        // No hint at all defers to the fresh read exactly.
        assert_eq!(
            session_admission(SessionLock::Unlocked, None),
            SessionLock::Unlocked
        );
        assert_eq!(
            session_admission(SessionLock::Locked, None),
            SessionLock::Locked
        );
        assert_eq!(
            session_admission(SessionLock::Unknown, None),
            SessionLock::Unknown
        );
        assert_eq!(
            SCREEN_LOCKED_NOTIFICATION, "com.apple.screenIsLocked",
            "distributed lock name is pinned"
        );
        assert_eq!(SCREEN_UNLOCKED_NOTIFICATION, "com.apple.screenIsUnlocked");
    }

    #[test]
    fn notification_sleep_wake_independent_and_boundary_sticky() {
        // Sleep is a third independent hold cause, and the
        // select-session boundary is a dedicated sticky take: it is
        // set by every session-direction mark (releases included),
        // never cleared by the host-gate take, and reported exactly
        // once — so a coalesced lock+unlock (hold already cleared,
        // hint back to Active) and a standalone wake/unlock still
        // drop parked select work.
        let state = ControllerNotificationState::default();
        assert!(!state.take_select_session_boundary());
        // Generic kinds never set the boundary.
        state.mark(ControllerNotificationKind::ForegroundActivated);
        state.mark(ControllerNotificationKind::AppLaunched);
        assert!(!state.take_select_session_boundary());

        // Coalesced close/open: the hold clears before any consumer
        // runs, yet the boundary survives the host-gate take.
        state.mark(ControllerNotificationKind::ScreenLocked);
        state.mark(ControllerNotificationKind::ScreenUnlocked);
        assert_eq!(state.session_hint(), Some(SessionHint::Active));
        assert!(state.take_host_gate());
        assert!(!state.take_host_gate());
        assert!(
            state.take_select_session_boundary(),
            "coalesced lock+unlock still marks the boundary"
        );
        assert!(!state.take_select_session_boundary());

        // Standalone releases mark the boundary too (the earlier
        // close may have been missed): unlock, became-active, wake.
        for kind in [
            ControllerNotificationKind::ScreenUnlocked,
            ControllerNotificationKind::SessionBecameActive,
            ControllerNotificationKind::DidWake,
        ] {
            let lone = ControllerNotificationState::default();
            lone.mark(kind);
            assert_eq!(lone.session_hint(), Some(SessionHint::Active));
            assert!(
                lone.take_select_session_boundary(),
                "standalone {kind:?} marks the boundary"
            );
            assert!(!lone.take_select_session_boundary());
        }

        // Sleep held independently: will-sleep refuses admission even
        // over a still-unlocked fresh read; did-wake clears only the
        // sleep cause, never a screen-lock or session-resign cause.
        let state = ControllerNotificationState::default();
        state.mark(ControllerNotificationKind::WillSleep);
        assert_eq!(state.session_hint(), Some(SessionHint::Inactive));
        assert_eq!(
            session_admission(SessionLock::Unlocked, state.session_hint()),
            SessionLock::Locked
        );
        state.mark(ControllerNotificationKind::ScreenLocked);
        state.mark(ControllerNotificationKind::DidWake);
        assert_eq!(
            state.session_hint(),
            Some(SessionHint::Inactive),
            "wake must not release the screen-lock hold"
        );
        state.mark(ControllerNotificationKind::ScreenUnlocked);
        assert_eq!(state.session_hint(), Some(SessionHint::Active));
        state.mark(ControllerNotificationKind::SessionResignedActive);
        state.mark(ControllerNotificationKind::WillSleep);
        state.mark(ControllerNotificationKind::DidWake);
        assert_eq!(
            state.session_hint(),
            Some(SessionHint::Inactive),
            "wake must not release the session-resign hold"
        );
        state.mark(ControllerNotificationKind::SessionBecameActive);
        assert_eq!(state.session_hint(), Some(SessionHint::Active));
        // A stale wake hint never overrides a fresh locked read.
        assert_eq!(
            session_admission(SessionLock::Locked, state.session_hint()),
            SessionLock::Locked
        );

        // Coalesced sleep+wake rides the host-gate lane, the hint is
        // released, and the boundary still reports exactly once.
        let state = ControllerNotificationState::default();
        state.mark(ControllerNotificationKind::WillSleep);
        state.mark(ControllerNotificationKind::DidWake);
        assert_eq!(state.session_hint(), Some(SessionHint::Active));
        assert!(state.take_host_gate(), "sleep/wake ride the host lane");
        assert!(
            state.take_select_session_boundary(),
            "coalesced sleep+wake still marks the boundary"
        );
        assert!(!state.take_select_session_boundary());
        assert!(!state.take_host_gate());
    }

    #[test]
    fn notification_mark_signals_wake_before_park() {
        // Sticky-then-signal protocol (off-main owner shape): a mark
        // before a wait satisfies it immediately; a mark from another
        // thread satisfies it during the wait (the wake generation is
        // the transport, the sticky turn is the truth). Causal only —
        // the timeouts are failure bounds, never promptness proof.
        let wake = MainWakeSignal::detached();
        let state = ControllerNotificationState::with_wake(wake.clone());
        let seen = wake.generation();
        state.mark(ControllerNotificationKind::SessionResignedActive);
        assert!(wake.wait_for_advance(seen, std::time::Duration::from_secs(5)));
        assert!(state.take_host_gate());
        let before = wake.generation();
        let driver_state = state.clone();
        let driver = std::thread::spawn(move || {
            driver_state.mark(ControllerNotificationKind::AppLaunched);
        });
        assert!(wake.wait_for_advance(before, std::time::Duration::from_secs(10)));
        let _ = driver.join();
        assert!(state.take_discovery());
    }
}
