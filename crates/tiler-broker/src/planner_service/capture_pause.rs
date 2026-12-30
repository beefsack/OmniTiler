//! Capture-pause lease lifecycle for chord recording.
//!
//! One lease at a time, fail-open on every ending:
//!
//! - explicit `EndCapturePause` from the bound sender;
//! - the bound sender's unique-name disconnect, reported by the serving
//!   connection's ordered `NameOwnerChanged` drainer (no polling); and
//! - TTL expiry, driven by one sleeper thread per arm that blocks on
//!   a condvar until the deadline (renewals notify it, so it re-times
//!   promptly whether they extend or shorten the deadline; the wire
//!   TTL is capped at 10_000 ms, so a hung client can never pause
//!   capture longer than that without renewing).
//!
//! A lease binds the authenticated unique sender (same-UID verification
//! happens in the interface handlers); `BeginCapturePause` additionally
//! verifies the claimed `client_pid` against
//! `GetConnectionUnixProcessID` there before arming here. Renew and End
//! only ever match the exact bound sender plus lease id: a foreign
//! sender or a stale/expiry-consumed lease answers `StaleLease` and
//! never touches the live lease, a competing live claim answers
//! `Busy`, and re-beginning the same sender+lease is an in-place
//! renewal (reply retries are idempotent).
//!
//! Emission ordering: every transition first takes `emit_lock`, then
//! the state lock, decides, drops the state lock, and emits while still
//! holding `emit_lock`. The drainer and expiry threads reach the same
//! lock through `async_io::block_on`, so `CapturePauseChanged` signals
//! always leave in transition order and can never flap
//! `true, false, true` into `true, true, false`. The signal is the
//! GNOME adapter surface, so it is emitted only on the GNOME host.
//! On KDE `BeginCapturePause` answers `UnsupportedOperation` right
//! after same-UID authentication (see the interface handler): a KDE
//! lease would have to block KGlobalAccel shortcuts to mean anything,
//! and returning `direct` for a no-effect lease would lie to the
//! client. Emission is best-effort like `WorldWake`: a bus failure
//! never changes the method result.

use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::host::Host;

use super::shortcut_preimage::FenceOrder;
use super::{OBJECT, PlannerEndpoint};

/// TTL bounds from the v1 control-plane contract (`1..=10_000` ms).
/// The 10 s cap is the hung-client bound: a recording client that
/// stays focused renews every few seconds, while one that hangs
/// without closing its connection loses the pause at the deadline
/// instead of wedging capture indefinitely.
pub(super) const MIN_CAPTURE_PAUSE_TTL_MS: u32 = 1;
pub(super) const MAX_CAPTURE_PAUSE_TTL_MS: u32 = 10_000;
/// Linux capture is direct: no recorded-key stream leaves the broker.
pub(super) const CAPTURE_PAUSE_MODE_DIRECT: &str = "direct";

/// Capture-pause wire errors. Names follow the v1 mapping:
/// invalid-argument is the standard D-Bus `InvalidArgs`; the rest live
/// in the planner error namespace.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum CapturePauseError {
    Unauthorized,
    InvalidArgs,
    StaleLease,
    Busy,
    UnsupportedOperation,
    Unavailable,
}

impl CapturePauseError {
    /// Fixed diagnostics reason token (never payload-derived).
    pub(super) const fn reason(&self) -> &'static str {
        match self {
            Self::Unauthorized => "unauthorized",
            Self::InvalidArgs => "invalid-argument",
            Self::StaleLease => "stale-lease",
            Self::Busy => "busy",
            Self::UnsupportedOperation => "unsupported-operation",
            Self::Unavailable => "unavailable",
        }
    }
}

const INVALID_CAPTURE_PAUSE_ARGS: &str = "lease_id must be nonzero and ttl_ms must be in 1..=10000";

impl zbus::DBusError for CapturePauseError {
    fn create_reply(
        &self,
        call: &zbus::message::Header<'_>,
    ) -> zbus::Result<zbus::message::Message> {
        let name = self.name();
        match self {
            Self::InvalidArgs => {
                zbus::message::Message::error(call, name)?.build(&INVALID_CAPTURE_PAUSE_ARGS)
            }
            _ => zbus::message::Message::error(call, name)?.build(&()),
        }
    }

    fn name(&self) -> zbus::names::ErrorName<'_> {
        match self {
            Self::Unauthorized => zbus::names::ErrorName::from_static_str_unchecked(
                "com.omnitiler.Planner1.Unauthorized",
            ),
            Self::InvalidArgs => zbus::names::ErrorName::from_static_str_unchecked(
                "org.freedesktop.DBus.Error.InvalidArgs",
            ),
            Self::StaleLease => zbus::names::ErrorName::from_static_str_unchecked(
                "com.omnitiler.Planner1.StaleLease",
            ),
            Self::Busy => {
                zbus::names::ErrorName::from_static_str_unchecked("com.omnitiler.Planner1.Busy")
            }
            Self::UnsupportedOperation => zbus::names::ErrorName::from_static_str_unchecked(
                "com.omnitiler.Planner1.UnsupportedOperation",
            ),
            Self::Unavailable => zbus::names::ErrorName::from_static_str_unchecked(
                "com.omnitiler.Planner1.Unavailable",
            ),
        }
    }

    fn description(&self) -> Option<&str> {
        match self {
            Self::InvalidArgs => Some(INVALID_CAPTURE_PAUSE_ARGS),
            _ => None,
        }
    }
}

/// The wire requires a nonzero lease id; `0` can never bind, so it is
/// an argument error rather than a stale lease.
pub(super) fn validate_capture_pause_lease_id(lease_id: u64) -> Result<(), CapturePauseError> {
    if lease_id == 0 {
        Err(CapturePauseError::InvalidArgs)
    } else {
        Ok(())
    }
}

/// The wire TTL range is `1..=10_000` ms.
pub(super) fn validate_capture_pause_ttl(ttl_ms: u32) -> Result<(), CapturePauseError> {
    if (MIN_CAPTURE_PAUSE_TTL_MS..=MAX_CAPTURE_PAUSE_TTL_MS).contains(&ttl_ms) {
        Ok(())
    } else {
        Err(CapturePauseError::InvalidArgs)
    }
}

/// Live `GetConnectionUnixProcessID` lookup for the authenticated
/// sender. `None` on any conversion or daemon failure; callers treat
/// that as an unverifiable pid claim and refuse fail-closed.
pub(super) async fn query_connection_pid(
    connection: &zbus::Connection,
    sender: &str,
) -> Option<u32> {
    let unique_name = zbus::names::UniqueName::try_from(sender).ok()?;
    let dbus = zbus::fdo::DBusProxy::new(connection).await.ok()?;
    dbus.get_connection_unix_process_id(unique_name.into())
        .await
        .ok()
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[derive(Debug)]
struct Lease {
    sender: String,
    lease_id: u64,
    deadline: Instant,
    generation: u64,
}

impl Lease {
    fn live_at(&self, now: Instant) -> bool {
        now < self.deadline
    }
}

#[derive(Debug)]
struct CaptureState {
    lease: Option<Lease>,
    next_generation: u64,
    /// Fresh-handshake shortcut replay currently pending, if any:
    /// an overlay independent of the Settings lease. While it
    /// stands, the effective pause is `true` no matter what the
    /// lease does, so no lease release can emit `false` and no
    /// bootstrap can report unpaused. Only the matching token's
    /// terminal finish (under the emission lock) clears it; a
    /// successor handshake replaces it, and a stale finish never
    /// touches the successor's marker. Installs are ordered by
    /// the replay's actual backend `FenceOrder`: a delayed older
    /// handler whose order precedes `latest_replay_order` can
    /// never install over a newer replay, whatever order the
    /// handlers reach the emission lock in.
    replay_pending: Option<u64>,
    latest_replay_order: Option<FenceOrder>,
    next_replay_token: u64,
}

impl CaptureState {
    fn lease_live_at(&self, now: Instant) -> bool {
        self.lease.as_ref().is_some_and(|lease| lease.live_at(now))
    }

    /// Effective paused state seen by the adapter: the replay
    /// overlay OR a live Settings lease.
    fn effective_paused_at(&self, now: Instant) -> bool {
        self.replay_pending.is_some() || self.lease_live_at(now)
    }
}

/// Outcome of [`CapturePause::begin_replay`].
#[derive(Debug)]
pub(super) enum ReplayInstall {
    /// Overlay installed under this token; its finisher owns the
    /// release report.
    Installed(u64),
    /// A newer replay already owns (or owned) the gate: this
    /// handler bootstrapped the current effective state but
    /// installs nothing; its finisher must send nothing.
    Superseded,
    /// Receipt no longer current at install time: nothing
    /// installed, nothing sent (never an unpaused fallback).
    Revoked,
    /// The bootstrap unicast could not be sent.
    SendFailed,
}

fn build_pause_unicast(destination: &str, paused: bool) -> zbus::Result<zbus::message::Message> {
    zbus::message::Message::signal(
        OBJECT,
        crate::planner_service::INTERFACE,
        "CapturePauseChanged",
    )?
    .destination(destination)?
    .build(&(paused,))
}

/// Outcome of one expiry pass by a sleeper thread.
enum Expiry {
    /// The watched lease expired and was cleared (signal sent).
    Cleared,
    /// The watched lease was renewed past its old deadline; re-sleep.
    Extended,
    /// The watched lease is gone or superseded; the sleeper exits.
    Gone,
}

/// Shared capture-pause state for one planner serving lifetime. Cloned
/// endpoints share it through the `Arc`; the serving drainer and the
/// expiry sleepers hold clones of the same `Arc`.
#[derive(Debug)]
pub(super) struct CapturePause {
    host: Host,
    state: Mutex<CaptureState>,
    /// Serializes decide+emit across handlers, the drainer, and expiry
    /// sleepers so signals cannot leave in transition-reversed order.
    emit_lock: async_lock::Mutex<()>,
    /// Wakes expiry sleepers when the lease or its deadline changes,
    /// so a renewal re-times the sleeper promptly whether it extends
    /// or shortens the deadline, and a release lets it exit at once
    /// instead of sleeping out the old TTL.
    expiry_changed: Condvar,
    // Deliberately no stored `zbus::Connection`: the object server
    // holds the endpoint that holds this state, so a strong
    // connection here would close a reference cycle
    // (connection -> object server -> endpoint -> capture state ->
    // connection) and leak the serving lifetime. Emissions borrow
    // the caller's connection instead: handlers pass theirs, the
    // drainer passes its serving connection, and each expiry
    // watcher holds a clone only for its lease's lifetime, exiting
    // on release so the idle state holds no cycle.
}

impl CapturePause {
    pub(super) fn new(host: Host) -> Arc<Self> {
        Arc::new(Self {
            host,
            state: Mutex::new(CaptureState {
                lease: None,
                next_generation: 1,
                replay_pending: None,
                latest_replay_order: None,
                next_replay_token: 1,
            }),
            emit_lock: async_lock::Mutex::new(()),
            expiry_changed: Condvar::new(),
        })
    }

    /// Test seam: acquire the emission lock so a regression test can
    /// hold one transition window open while driving the next.
    #[cfg(test)]
    pub(super) async fn acquire_emit_lock_for_test(&self) -> async_lock::MutexGuard<'_, ()> {
        self.emit_lock.lock().await
    }

    async fn emit_paused(&self, connection: &zbus::Connection, paused: bool) {
        if self.host != Host::Gnome {
            return;
        }
        // The declared signal on `PlannerEndpoint` owns the member
        // name and signature (introspection advertises both); this
        // only borrows a connection to build its emitter. Off-handler
        // callers (drainer, expiry watcher) pass the serving
        // connection they already hold.
        if let Ok(emitter) = zbus::object_server::SignalEmitter::new(connection, OBJECT) {
            let _ = PlannerEndpoint::capture_pause_changed(emitter, paused).await;
        }
    }

    /// Arm (or idempotently renew) the single lease for `sender`.
    /// `sender_disconnected` is re-checked under the state lock at
    /// arm time, in the same critical section as the bind: the
    /// drainer records the disconnect fence before its release hook
    /// consults this state, so a disconnect processed before the
    /// bind is seen and refused here, and one processed after the
    /// bind is released by that hook under the same state lock.
    pub(super) async fn begin(
        self: &Arc<Self>,
        connection: &zbus::Connection,
        sender: &str,
        lease_id: u64,
        ttl_ms: u32,
        sender_disconnected: &(dyn Fn() -> bool + Sync),
    ) -> Result<&'static str, CapturePauseError> {
        let _emit = self.emit_lock.lock().await;
        let now = Instant::now();
        let deadline = now + Duration::from_millis(u64::from(ttl_ms));
        enum Arm {
            Renewed,
            Fresh {
                generation: u64,
                emit_true: bool,
                emit_false_on_rollback: bool,
            },
        }
        let decision = {
            let mut state = lock(&self.state);
            if sender_disconnected() {
                return Err(CapturePauseError::Unauthorized);
            }
            match state.lease.as_ref() {
                Some(lease)
                    if lease.live_at(now)
                        && lease.sender == sender
                        && lease.lease_id == lease_id =>
                {
                    Arm::Renewed
                }
                Some(lease) if lease.live_at(now) => {
                    return Err(CapturePauseError::Busy);
                }
                existing => {
                    // Reaching this arm means no live lease stands:
                    // a live same-sender lease renewed above and any
                    // other live lease was refused as busy. So a
                    // predecessor here left the adapter paused (an
                    // expired-but-unreaped lease the bootstrap has not
                    // reaped yet) or none stands, and either way the
                    // fresh arm owes the `true` transition. Rollback
                    // `false` keys on presence instead: this arm
                    // replaced the generation and woke the
                    // predecessor's watcher, and clearing the slot on
                    // spawn failure leaves that watcher with a
                    // mismatched generation or no lease, so it can
                    // never emit the release itself - whenever any
                    // predecessor left the adapter paused, the
                    // rollback must broadcast it.
                    let had_existing = existing.is_some();
                    let generation = state.next_generation;
                    state.next_generation = state.next_generation.checked_add(1).unwrap_or(1);
                    state.lease = Some(Lease {
                        sender: sender.to_owned(),
                        lease_id,
                        deadline,
                        generation,
                    });
                    self.expiry_changed.notify_all();
                    Arm::Fresh {
                        generation,
                        emit_true: true,
                        emit_false_on_rollback: had_existing,
                    }
                }
            }
        };
        let mut result = Ok(CAPTURE_PAUSE_MODE_DIRECT);
        let mut emit_true = false;
        let mut emit_false = false;
        match decision {
            Arm::Renewed => {
                let mut state = lock(&self.state);
                if let Some(lease) = state.lease.as_mut() {
                    lease.deadline = deadline;
                    self.expiry_changed.notify_all();
                }
            }
            Arm::Fresh {
                generation,
                emit_true: fresh_emit_true,
                emit_false_on_rollback,
            } => {
                // The sleeper is spawned before the signal so no
                // expiry can be missed; spawning under the emission
                // lock only parks that sleeper on the lock if the TTL
                // lapses first. A spawn failure rolls the arm back:
                // whenever a predecessor occupied the slot the adapter
                // was left paused by it and its watcher, woken by this
                // arm's generation replacement, now exits silent on
                // the mismatch (or on the empty slot after the clear),
                // so the rollback itself must broadcast the release;
                // a fresh arm with no predecessor emitted nothing yet.
                match self.spawn_expiry_watcher(generation, connection) {
                    Ok(()) => emit_true = fresh_emit_true,
                    Err(_) => {
                        let mut state = lock(&self.state);
                        if state
                            .lease
                            .as_ref()
                            .is_some_and(|lease| lease.generation == generation)
                        {
                            state.lease = None;
                            self.expiry_changed.notify_all();
                        }
                        // The replay overlay still holds the adapter
                        // paused: the rollback owes no `false`.
                        emit_false = emit_false_on_rollback && state.replay_pending.is_none();
                        result = Err(CapturePauseError::Unavailable);
                    }
                }
            }
        }
        if emit_true {
            self.emit_paused(connection, true).await;
        } else if emit_false {
            self.emit_paused(connection, false).await;
        }
        result
    }

    /// Extend the bound lease. Never resurrects: an expired lease is
    /// cleared (emitting the release) and answered `StaleLease`.
    pub(super) async fn renew(
        &self,
        connection: &zbus::Connection,
        sender: &str,
        lease_id: u64,
        ttl_ms: u32,
    ) -> Result<(), CapturePauseError> {
        let _emit = self.emit_lock.lock().await;
        let now = Instant::now();
        let mut emit_false = false;
        let result = {
            let mut state = lock(&self.state);
            let matches = |lease: &Lease| lease.sender == sender && lease.lease_id == lease_id;
            match state.lease.as_ref() {
                Some(lease) if matches(lease) && lease.live_at(now) => {
                    if let Some(lease) = state.lease.as_mut() {
                        lease.deadline = now + Duration::from_millis(u64::from(ttl_ms));
                        self.expiry_changed.notify_all();
                    }
                    Ok(())
                }
                Some(lease) if matches(lease) => {
                    state.lease = None;
                    self.expiry_changed.notify_all();
                    // Suppressed while the replay overlay holds the
                    // adapter paused; the replay finisher reports
                    // the then-current lease state instead.
                    emit_false = state.replay_pending.is_none();
                    Err(CapturePauseError::StaleLease)
                }
                _ => Err(CapturePauseError::StaleLease),
            }
        };
        if emit_false {
            self.emit_paused(connection, false).await;
        }
        result
    }

    /// Release the bound lease. A lease whose deadline passed but
    /// whose sleeper has not reaped it yet still ends successfully
    /// here (mirroring the reference recorder handler); an already
    /// reaped or foreign lease is `StaleLease` and touches nothing.
    pub(super) async fn end(
        &self,
        connection: &zbus::Connection,
        sender: &str,
        lease_id: u64,
    ) -> Result<(), CapturePauseError> {
        let _emit = self.emit_lock.lock().await;
        let mut emit_false = false;
        let result = {
            let mut state = lock(&self.state);
            let matches = state
                .lease
                .as_ref()
                .is_some_and(|lease| lease.sender == sender && lease.lease_id == lease_id);
            if matches {
                state.lease = None;
                self.expiry_changed.notify_all();
                emit_false = state.replay_pending.is_none();
                Ok(())
            } else {
                Err(CapturePauseError::StaleLease)
            }
        };
        if emit_false {
            self.emit_paused(connection, false).await;
        }
        result
    }

    /// Drainer hook for a unique-sender disconnect. Called from the
    /// serving receive thread after the disconnect was recorded in
    /// the authorization cache, so a racing `begin` either sees the
    /// record and refuses, or arms first and is released here.
    /// Blocks only when this sender holds the lease (fast path), then
    /// on the emission lock for one best-effort signal.
    pub(super) fn release_on_disconnect(&self, sender: &str, connection: &zbus::Connection) {
        {
            let state = lock(&self.state);
            if !state
                .lease
                .as_ref()
                .is_some_and(|lease| lease.sender == sender)
            {
                return;
            }
        }
        async_io::block_on(async {
            let _emit = self.emit_lock.lock().await;
            let cleared = {
                let mut state = lock(&self.state);
                let matches = state
                    .lease
                    .as_ref()
                    .is_some_and(|lease| lease.sender == sender);
                if matches {
                    state.lease = None;
                    self.expiry_changed.notify_all();
                }
                matches && state.replay_pending.is_none()
            };
            if cleared {
                self.emit_paused(connection, false).await;
            }
        });
    }

    fn spawn_expiry_watcher(
        self: &Arc<Self>,
        generation: u64,
        connection: &zbus::Connection,
    ) -> std::io::Result<()> {
        // The watcher holds this connection clone only until its
        // lease resolves (release notifies it to exit at once;
        // expiry and supersession likewise), so it cannot close
        // an idle-lifetime reference cycle.
        let capture = Arc::clone(self);
        let connection = connection.clone();
        std::thread::Builder::new()
            .name("planner-capture-pause-expiry".to_owned())
            .spawn(move || capture.run_expiry_watcher(generation, &connection))
            .map(|_| ())
    }

    /// Block on the expiry condvar until the watched lease's deadline
    /// (recomputed after every wake, so renewals re-time it whether
    /// they extend or shorten it, and releases or supersession wake
    /// it to exit at once), then expire it if still due. One thread
    /// per arm; it exits when its generation is released,
    /// superseded, or expired.
    fn run_expiry_watcher(&self, generation: u64, connection: &zbus::Connection) {
        loop {
            let mut state = lock(&self.state);
            let wait = match state
                .lease
                .as_ref()
                .filter(|lease| lease.generation == generation)
            {
                None => return,
                Some(lease) => lease.deadline.saturating_duration_since(Instant::now()),
            };
            if wait.is_zero() {
                drop(state);
                match self.expire_if_due(generation, connection) {
                    Expiry::Cleared | Expiry::Gone => return,
                    Expiry::Extended => continue,
                }
            }
            state = match self.expiry_changed.wait_timeout(state, wait) {
                Ok((guard, _)) => guard,
                Err(poisoned) => poisoned.into_inner().0,
            };
            drop(state);
        }
    }

    fn expire_if_due(&self, generation: u64, connection: &zbus::Connection) -> Expiry {
        async_io::block_on(async {
            let _emit = self.emit_lock.lock().await;
            let now = Instant::now();
            let (outcome, emit_false) = {
                let mut state = lock(&self.state);
                let outcome = match state.lease.as_ref() {
                    Some(lease) if lease.generation == generation && !lease.live_at(now) => {
                        state.lease = None;
                        self.expiry_changed.notify_all();
                        Expiry::Cleared
                    }
                    Some(lease) if lease.generation == generation => Expiry::Extended,
                    _ => Expiry::Gone,
                };
                let emit_false =
                    matches!(outcome, Expiry::Cleared) && state.replay_pending.is_none();
                (outcome, emit_false)
            };
            if emit_false {
                self.emit_paused(connection, false).await;
            }
            outcome
        })
    }

    /// Bootstrap read for a joining trusted compositor: unicast the
    /// current paused state to exactly `destination`, under the same
    /// emission lock as every transition, so the bootstrap value
    /// cannot overtake, reorder, or duplicate a transition signal.
    /// The caller passes its already-authenticated sender unique name;
    /// the wire shape is the unchanged `CapturePauseChanged(b)`
    /// broadcast signal with only the header destination narrowed.
    ///
    /// An expired-but-unreaped lease is reaped here, first: its
    /// release broadcasts under this same lock before the unicast, so
    /// no joiner can be told `false` for a lease a later arm silently
    /// keeps paused, and the re-arm after the reap owes its `true`.
    /// The reap is a pure state clear (no watcher notify needed: the
    /// watcher keys on generation and exits on the empty slot); the
    /// lease identity is never touched beyond the clear.
    pub(super) async fn emit_current_to(
        &self,
        connection: &zbus::Connection,
        destination: &str,
    ) -> bool {
        if self.host != Host::Gnome {
            return false;
        }
        let _emit = self.emit_lock.lock().await;
        self.emit_current_locked(connection, destination).await
    }

    /// [`Self::emit_current_to`] body under an already-held emission
    /// lock. Split so the test seam can hold the lock while expiring
    /// a lease deterministically.
    pub(super) async fn emit_current_locked(
        &self,
        connection: &zbus::Connection,
        destination: &str,
    ) -> bool {
        // One lock, one `Instant`: reap, liveness, and the unicast
        // value come from a single snapshot, never a second read
        // that could report `false` for a lease that expired between
        // the reads yet was never reaped. The reported value is the
        // effective pause: a pending fresh-handshake replay holds
        // it `true` regardless of the lease, and an expired-lease
        // reap broadcasts `false` only when no replay is pending.
        let now = Instant::now();
        let (paused, reaped_broadcast) = {
            let mut state = lock(&self.state);
            let expired = state
                .lease
                .as_ref()
                .is_some_and(|lease| !lease.live_at(now));
            if expired {
                state.lease = None;
            }
            let paused = state.effective_paused_at(now);
            let reaped_broadcast = expired && state.replay_pending.is_none();
            (paused, reaped_broadcast)
        };
        if reaped_broadcast {
            self.emit_paused(connection, false).await;
        }
        let Ok(message) = build_pause_unicast(destination, paused) else {
            return false;
        };
        // `send` returns once the message is queued on the serving
        // socket; socket order then keeps it causally ahead of any
        // later transition and of this handler's method reply.
        connection.send(&message).await.is_ok()
    }

    /// Install the fresh-handshake replay overlay and unicast the
    /// initial bootstrap to exactly this joining owner, under the
    /// emission lock, before the handshake reply: the binder
    /// cannot register (it registers only once unpaused) while
    /// the shortcut replay runs detached. Receipt currency is
    /// re-checked here, inside the lock: a revoked receipt
    /// installs and sends nothing. Installs are watermark-ordered
    /// by the replay's actual backend `FenceOrder`: an allowed
    /// install replaces any predecessor token and raises the
    /// watermark (a restore never does); a delayed older handler
    /// whose order precedes the watermark installs nothing and
    /// bootstraps only the current effective state (the
    /// successor's pending `true`, or the lease state if the
    /// successor already finished) - never an unpaused fallback
    /// while a successor owns the gate, and its finisher (no
    /// token) sends nothing. An expired-but-unreaped lease is
    /// reaped silently in the same critical section (its watcher
    /// exits on the empty slot) - the overlay or the reported
    /// effective state already accounts for it, so no separate
    /// `false` is owed. On send failure an installed overlay is
    /// rolled back if still ours (the transport best-effort
    /// policy stands: a send failure on this socket means the
    /// correlated reply cannot be delivered either).
    pub(super) async fn begin_replay(
        &self,
        connection: &zbus::Connection,
        destination: &str,
        order: &FenceOrder,
        receipt_current: &(dyn Fn() -> bool + Sync),
    ) -> ReplayInstall {
        if self.host != Host::Gnome {
            return ReplayInstall::SendFailed;
        }
        let _emit = self.emit_lock.lock().await;
        if !receipt_current() {
            return ReplayInstall::Revoked;
        }
        let (installed, effective) = {
            let now = Instant::now();
            let mut state = lock(&self.state);
            let expired = state
                .lease
                .as_ref()
                .is_some_and(|lease| !lease.live_at(now));
            if expired {
                state.lease = None;
            }
            let superseded = state
                .latest_replay_order
                .as_ref()
                .is_some_and(|latest| latest.is_newer_than(order));
            if superseded {
                (None, state.effective_paused_at(now))
            } else {
                let token = state.next_replay_token;
                state.next_replay_token = state.next_replay_token.checked_add(1).unwrap_or(1);
                state.replay_pending = Some(token);
                state.latest_replay_order = Some(order.clone());
                (Some(token), true)
            }
        };
        let sent = match build_pause_unicast(destination, effective) {
            Ok(message) => connection.send(&message).await.is_ok(),
            Err(_) => false,
        };
        if !sent {
            if let Some(token) = installed {
                let mut state = lock(&self.state);
                if state.replay_pending == Some(token) {
                    state.replay_pending = None;
                }
            }
            return ReplayInstall::SendFailed;
        }
        match installed {
            Some(token) => ReplayInstall::Installed(token),
            None => ReplayInstall::Superseded,
        }
    }

    /// Terminal finish for one replay token, under the emission
    /// lock. Receipt currency is evaluated here, after the lock
    /// is acquired (never a pre-await snapshot): a finisher that
    /// parked while the owner rotated clears its matching
    /// overlay but sends nothing to the departed owner. Only the
    /// still-installed current token clears; a stale finisher
    /// (superseded by a successor handshake) clears nothing and
    /// sends nothing, so it can never unpause the successor. A
    /// matching finish also reaps an expired-but-unreaped lease
    /// silently (its watcher exits on the empty slot), so no
    /// duplicate broadcast `false` follows the terminal unicast;
    /// a live lease is untouched and reported. Returns whether
    /// this finisher was the installed current one.
    pub(super) async fn finish_replay(
        &self,
        token: u64,
        connection: &zbus::Connection,
        destination: &str,
        receipt_current: &(dyn Fn() -> bool + Sync),
    ) -> bool {
        let _emit = self.emit_lock.lock().await;
        let current = receipt_current();
        let lease_live = {
            let now = Instant::now();
            let mut state = lock(&self.state);
            if state.replay_pending != Some(token) {
                return false;
            }
            state.replay_pending = None;
            if state
                .lease
                .as_ref()
                .is_some_and(|lease| !lease.live_at(now))
            {
                state.lease = None;
            }
            state.lease_live_at(now)
        };
        if current && let Ok(message) = build_pause_unicast(destination, lease_live) {
            let _ = connection.send(&message).await;
        }
        true
    }

    /// Test seam: wake expiry sleepers without touching state, so a
    /// regression test can drive a watcher whose lease was expired
    /// in place into its reap pass while the emission lock is held.
    /// A sleeper must tolerate a wakeup at any time (condvar wakeups
    /// can be spurious, and a watcher thread may only start running
    /// after its deadline was moved); production expiry paths never
    /// call this.
    #[cfg(test)]
    pub(super) fn wake_expiry_watchers_for_test(&self) {
        self.expiry_changed.notify_all();
    }

    /// Test seam: expire the bound lease in place (deadline in the
    /// past) without notifying its watcher, so a regression test can
    /// hold the emission lock and then drive `emit_current_locked`
    /// and `begin` through the exact H2 window the watcher would
    /// otherwise race. Production expiry paths never call this.
    #[cfg(test)]
    pub(super) fn expire_lease_in_place(&self) {
        let mut state = lock(&self.state);
        if let Some(lease) = state.lease.as_mut() {
            lease.deadline = Instant::now() - Duration::from_millis(1);
        }
    }

    #[cfg(test)]
    pub(super) fn is_paused(&self) -> bool {
        let state = lock(&self.state);
        state
            .lease
            .as_ref()
            .is_some_and(|lease| lease.live_at(Instant::now()))
    }

    #[cfg(test)]
    pub(super) fn lease_sender(&self) -> Option<String> {
        lock(&self.state)
            .lease
            .as_ref()
            .map(|lease| lease.sender.clone())
    }
}
