#![forbid(unsafe_code)]
//! Production capture owner/delivery glue for relayed chord recording.
//!
//! This handler is the daemon side of the `BeginCapturePause` /
//! `RenewCapturePause` / `EndCapturePause` trio: it binds each wire
//! lease to the exact authenticated [`DaemonControlConnection`] `Arc`
//! the transport authenticated (pipe-bound pid/session + token
//! re-verification already happened before dispatch — the payload's
//! claimed pid is re-checked against `peer_pid()` here as defence in
//! depth, never trusted alone), arms the process-global recorder
//! lease ([`crate::snapkey::sys`]) for that verified pid, and relays
//! already-consumed bound Win chords from the recorder's single
//! outstanding slot to the lease peer. Nothing here logs a key, pid,
//! or payload (D4.1: only chords the classifier already consumed as
//! bound chords are ever relayed; everything else stays manual
//! entry), and no capacity or limit is minted here: the single slot
//! is the recorder core's, the TTL range is the wire's
//! (`validate_capture_pause_ttl`, 1..=10_000), and the delivery
//! worker is one thread.
//!
//! Threading and lock discipline:
//!
//! - Request handling runs on the owner thread (via the mailbox);
//!   `on_disconnect` / `on_capture_published` run on transport
//!   dispatch threads and are strictly non-blocking. The one short
//!   state mutex is never held across layout translation, logging,
//!   or pipe writes, and no connection API is called while it is
//!   held (except `is_connected()`, an atomic load).
//! - The state mutex *is* held across the recorder arm/renew/release
//!   calls themselves. Those are short, lock-ordered
//!   (state -> recorder writer, everywhere, and no path ever takes
//!   the recorder writer before the state), and holding state across
//!   arm is what makes registration atomic with recorder visibility:
//!   a key deposited the instant the lease arms can never be taken
//!   before its exact connection registration exists.
//! - Delivery runs on one dedicated worker thread parked on the
//!   recorder wake event (signalled on deposit, on capture publish,
//!   and on stop — no timer, no polling). The owner, pump, and UI
//!   threads never wait on a recorded-key pipe write. The worker
//!   peeks the slot only once the peer is publish-ready (the
//!   transport's `on_capture_published` hook fires after the Begin
//!   ack is written and the lease published on the connection), then
//!   claims the key, translates off-hook with no lock held,
//!   revalidates generation + foreground pid, and sends through
//!   `send_recorded_key_until(event, &stop, pred)`, whose guard
//!   closure revalidates both again under the transport
//!   lease/writer locks immediately before the write is submitted.
//!   The claim is kept alive through translation and the write;
//!   the sole raw slot stays occupied until
//!   `finish_recorded_claim`, so a slow peer can never accumulate a
//!   second pending chord. Each registration owns a fresh
//!   write-cancellation token ([`crate::ffi::pipe::PipeStop`]),
//!   allocated in `Begin` before the arm; signalling it cancels a
//!   write blocked on a stalled peer for just that registration —
//!   cancellation before the write leaves the connection normal,
//!   cancellation mid-frame may close just that connection, and a
//!   normally completed send still lets the `End` reply flow.
//!
//! Fail-open release points (recorder disarms immediately, callback
//! passes keys through untracked again): explicit `End`, peer
//! disconnect, landmark retire (`retire_capture`), owner stop
//! (`retire_all`), lease expiry (observed by the next Begin reclaim,
//! a stale Renew/End, or the worker's validity rechecks), and a
//! write failure (`Transport` — the connection is dead). Every
//! exact retirement also signals the registration's stop token. A
//! `StaleLease` refusal from the guarded send (focus moved, or the
//! transport lease moved on) only discards the key; the lease
//! lifecycle then belongs to End/disconnect/reclaim.
//!
//! Shutdown ordering contract with the mailbox/transport assembly:
//! `retire_all()` (fail-open release + token signal, non-blocking)
//! -> `ControlOwner::shutdown()` (signals the server-wide pipe stop,
//! drops queued requests, joins transport threads) ->
//! `shutdown_and_join()`. The token already cancels a stalled
//! recorded write at `retire_all`, so the join never waits on that
//! peer; the server-wide stop remains the backstop for the
//! transport's own threads. The shipped Settings reader drains
//! asynchronously, so in the normal case the write completes long
//! before shutdown is reached.

use std::io;
use std::num::NonZeroU64;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;

use tiler_settings::daemon_control::{
    CapturePauseMode, ControlReplyV1, ControlRequestV1, DaemonControlError, KeyModifiersV1,
    RecordedKeyEventV1, RecordedKeyV1, validate_capture_pause_ttl,
};

use crate::daemon_control_pipe::DaemonControlConnection;
use crate::snapkey::{
    CaptureLeaseError, RawRecordedKey, recorder_lease, recorder_now_ms, sys, translate_raw_key,
};

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// The one connection-bound capture registration: the exact
/// authenticated connection `Arc`, its wire lease id, and the
/// recorder generation the arm minted. `ready` flips only from the
/// transport's post-ack publish hook for this exact peer + lease;
/// the delivery worker never takes the slot before it.
#[derive(Clone)]
struct CapturedRegistration {
    connection: Arc<DaemonControlConnection>,
    lease_id: NonZeroU64,
    generation: u64,
    ready: Arc<AtomicBool>,
    /// Per-registration write-cancellation token, allocated in
    /// `begin` before the recorder arm (never on a same-peer renew
    /// retry). Signalled on every exact retirement (End, reclaim,
    /// disconnect, landmark retire, transport error, owner stop) so
    /// a recorded-key write blocked on a stalled peer is cancelled
    /// for just this registration; cancellation before the write
    /// leaves the connection normal, cancellation mid-frame may
    /// close just that connection. Each successor registration
    /// mints a fresh, unsignalled token.
    stop: Arc<crate::ffi::pipe::PipeStop>,
}

/// Off-hook layout translation seam (production:
/// captured-layout `ToUnicodeEx`; tests inject a fixed char).
type KeyTranslator = Arc<dyn Fn(&RawRecordedKey) -> Option<char> + Send + Sync>;

struct HandlerState {
    registration: Option<CapturedRegistration>,
}

struct HandlerInner {
    state: Mutex<HandlerState>,
    /// Set by `retire_all` / `shutdown_and_join`; the delivery worker
    /// checks it before parking and after every wake.
    stopping: AtomicBool,
    worker: Mutex<Option<JoinHandle<()>>>,
    /// Post-translation validity recheck (production:
    /// [`sys::delivery_still_valid`], generation + foreground pid).
    /// Injected for tests so the worker thread never depends on the
    /// developer's desktop focus.
    validity: Arc<dyn Fn(u64) -> bool + Send + Sync>,
    /// Off-hook layout translation (production:
    /// `ffi::translate_key_base_char` over the captured layout).
    translate: KeyTranslator,
}

/// Clear `expected` from `state` and release its recorder lease
/// exactly (lease id + generation), so a stale releaser can never
/// clear a successor. Caller holds the state lock; the recorder
/// release takes the recorder writer lock second (the one lock
/// order), and the slot retirement inside it never waits on the
/// hook callback.
fn retire_locked(state: &mut HandlerState, expected: &CapturedRegistration) {
    let matches = state.registration.as_ref().is_some_and(|current| {
        current.generation == expected.generation
            && current.lease_id == expected.lease_id
            && Arc::ptr_eq(&current.connection, &expected.connection)
    });
    if matches {
        state.registration = None;
        // Cancel a write blocked on this exact registration before
        // (and independently of) the recorder release: the worker
        // then finishes the claim and re-peeks promptly instead of
        // holding the sole slot behind a stalled peer.
        expected.stop.signal();
        let _ = sys::release_recorder_if_current(expected.lease_id, expected.generation);
    }
}

/// Whether the recorder no longer shows `registration` as the live
/// armed lease (peer gone, recorder lease replaced/released, or TTL
/// expired). A torn snapshot reads unarmed and therefore stale; the
/// exact release that follows re-checks under the recorder writer
/// lock, so a transient torn read can never clear a successor.
/// Call with the state lock held (snapshot itself is lock-free).
fn registration_stale(registration: &CapturedRegistration) -> bool {
    if !registration.connection.is_connected() {
        return true;
    }
    let snap = recorder_lease().snapshot();
    snap.lease_id() != Some(registration.lease_id)
        || snap.generation != registration.generation
        || !snap.live_at(recorder_now_ms())
}

/// Connection-bound capture owner. Assembly wraps it in `Arc`, wires
/// `handle_request` into the owner service callback for the capture
/// trio, forwards the mailbox `on_disconnect` /
/// `on_capture_published` callbacks, and drives shutdown as
/// `retire_all()` -> mailbox shutdown -> `shutdown_and_join()`.
///
/// Construction spawns the delivery worker and fails honestly
/// (`Err`) when the recorder wake event is unavailable: without it
/// the worker could only poll, which this lane never does.
pub(super) struct ControlCaptureHandler {
    inner: Arc<HandlerInner>,
}

impl ControlCaptureHandler {
    /// Production handler: validity = recorder generation +
    /// foreground-pid recheck, translation = captured-layout
    /// `ToUnicodeEx` off-hook.
    pub(super) fn new() -> io::Result<Self> {
        Self::build(
            Arc::new(sys::delivery_still_valid),
            Arc::new(|raw: &RawRecordedKey| {
                crate::ffi::translate_key_base_char(
                    raw.vk_code,
                    raw.scan_code,
                    raw.extended,
                    raw.modifiers_super,
                    raw.modifiers_ctrl,
                    raw.modifiers_alt,
                    raw.modifiers_shift,
                    raw.layout,
                )
            }),
        )
    }

    fn build(
        validity: Arc<dyn Fn(u64) -> bool + Send + Sync>,
        translate: KeyTranslator,
    ) -> io::Result<Self> {
        crate::ffi::ensure_recorder_wake();
        if sys::record_delivery_wake_handle() == 0 {
            return Err(io::Error::other("recorder wake event unavailable"));
        }
        let inner = Arc::new(HandlerInner {
            state: Mutex::new(HandlerState { registration: None }),
            stopping: AtomicBool::new(false),
            worker: Mutex::new(None),
            validity,
            translate,
        });
        let worker_inner = Arc::clone(&inner);
        let handle = std::thread::Builder::new()
            .name("omnitiler-control-capture".to_owned())
            .spawn(move || delivery_loop(worker_inner))?;
        *lock(&inner.worker) = Some(handle);
        Ok(Self { inner })
    }

    /// Service one capture-trio request from its exact authenticated
    /// peer. Non-capture operations are the owner's business and
    /// answer `UnsupportedOperation` here so assembly can route the
    /// trio unconditionally.
    pub(super) fn handle_request(
        &self,
        operation: &ControlRequestV1,
        peer: &Arc<DaemonControlConnection>,
    ) -> Result<ControlReplyV1, DaemonControlError> {
        match operation {
            ControlRequestV1::BeginCapturePause {
                client_pid,
                lease_id,
                ttl_ms,
            } => self.begin(*client_pid, *lease_id, *ttl_ms, peer),
            ControlRequestV1::RenewCapturePause { lease_id, ttl_ms } => {
                self.renew(*lease_id, *ttl_ms, peer)
            }
            ControlRequestV1::EndCapturePause { lease_id } => self.end(*lease_id, peer),
            _ => Err(DaemonControlError::UnsupportedOperation),
        }
    }

    fn begin(
        &self,
        client_pid: u32,
        lease_id: NonZeroU64,
        ttl_ms: u32,
        peer: &Arc<DaemonControlConnection>,
    ) -> Result<ControlReplyV1, DaemonControlError> {
        validate_capture_pause_ttl(ttl_ms)?;
        // The transport already enforces this binding before
        // dispatch; re-check against the authenticated connection,
        // never the payload assertion alone.
        if client_pid != peer.peer_pid() {
            return Err(DaemonControlError::Unauthorized);
        }
        if peer.peer_pid() == 0 {
            return Err(DaemonControlError::InvalidArgument);
        }
        if self.inner.stopping.load(Ordering::SeqCst) {
            return Err(DaemonControlError::Unavailable);
        }
        if !peer.is_connected() {
            return Err(DaemonControlError::Transport);
        }
        let lease = recorder_lease();
        let now_ms = recorder_now_ms();
        let mut state = lock(&self.inner.state);
        if let Some(current) = state.registration.clone() {
            if Arc::ptr_eq(&current.connection, peer) && current.lease_id == lease_id {
                // Same-connection retry of the same lease (e.g. the
                // Begin ack write failed after arming): renew in
                // place, matching the recorder core's re-arm rule.
                // An expired retry falls through to a fresh arm.
                if current.connection.is_connected() {
                    match lease.renew(lease_id, ttl_ms, now_ms) {
                        Ok(()) => {
                            return Ok(ControlReplyV1::BeginCapturePause {
                                mode: CapturePauseMode::Relayed,
                            });
                        }
                        Err(CaptureLeaseError::StaleLease) => {
                            retire_locked(&mut state, &current);
                        }
                        Err(CaptureLeaseError::InvalidArgument) => {
                            return Err(DaemonControlError::InvalidArgument);
                        }
                        Err(CaptureLeaseError::Busy) => {
                            return Err(DaemonControlError::Busy);
                        }
                    }
                } else {
                    retire_locked(&mut state, &current);
                }
            } else if registration_stale(&current) {
                // Dead peer, replaced recorder lease, or expired TTL:
                // reclaim so a fresh Begin never wedge-busies on a
                // registration that can no longer deliver.
                retire_locked(&mut state, &current);
            } else {
                // A second live connection (or a second lease on this
                // one) while a capture registration is live.
                return Err(DaemonControlError::Busy);
            }
        }
        // Allocate the write-cancellation token BEFORE arming: an
        // OS refusal answers Unavailable with no recorder lease
        // armed and no registration installed. The same-peer retry
        // path above returned earlier and never allocates.
        let stop = match crate::ffi::pipe::PipeStop::new() {
            Ok(stop) => Arc::new(stop),
            Err(_) => return Err(DaemonControlError::Unavailable),
        };
        // Arm under the state lock: registration (with the minted
        // generation) becomes visible atomically with recorder
        // visibility, before the transport publishes/acks.
        match lease.arm(peer.peer_pid(), lease_id, ttl_ms, now_ms) {
            Ok(generation) => {
                state.registration = Some(CapturedRegistration {
                    connection: Arc::clone(peer),
                    lease_id,
                    generation,
                    ready: Arc::new(AtomicBool::new(false)),
                    stop,
                });
                Ok(ControlReplyV1::BeginCapturePause {
                    mode: CapturePauseMode::Relayed,
                })
            }
            Err(CaptureLeaseError::Busy) => Err(DaemonControlError::Busy),
            Err(CaptureLeaseError::InvalidArgument) => Err(DaemonControlError::InvalidArgument),
            Err(CaptureLeaseError::StaleLease) => Err(DaemonControlError::StaleLease),
        }
    }

    fn renew(
        &self,
        lease_id: NonZeroU64,
        ttl_ms: u32,
        peer: &Arc<DaemonControlConnection>,
    ) -> Result<ControlReplyV1, DaemonControlError> {
        validate_capture_pause_ttl(ttl_ms)?;
        if self.inner.stopping.load(Ordering::SeqCst) {
            return Err(DaemonControlError::Unavailable);
        }
        let mut state = lock(&self.inner.state);
        let Some(current) = state.registration.clone() else {
            return Err(DaemonControlError::StaleLease);
        };
        if !Arc::ptr_eq(&current.connection, peer) || current.lease_id != lease_id {
            // Foreign peer or stale lease id: never touches the
            // registered lease (identity is the connection Arc plus
            // the lease id, never either alone).
            return Err(DaemonControlError::StaleLease);
        }
        match recorder_lease().renew(lease_id, ttl_ms, recorder_now_ms()) {
            Ok(()) => Ok(ControlReplyV1::RenewCapturePause),
            Err(CaptureLeaseError::StaleLease) => {
                // Expired (renewal never resurrects): drop the
                // registration so the transport clears its lease view
                // and the client re-arms. Exact release inside.
                retire_locked(&mut state, &current);
                Err(DaemonControlError::StaleLease)
            }
            Err(CaptureLeaseError::InvalidArgument) => Err(DaemonControlError::InvalidArgument),
            Err(CaptureLeaseError::Busy) => Err(DaemonControlError::Busy),
        }
    }

    fn end(
        &self,
        lease_id: NonZeroU64,
        peer: &Arc<DaemonControlConnection>,
    ) -> Result<ControlReplyV1, DaemonControlError> {
        let mut state = lock(&self.inner.state);
        let Some(current) = state.registration.clone() else {
            return Err(DaemonControlError::StaleLease);
        };
        if !Arc::ptr_eq(&current.connection, peer) || current.lease_id != lease_id {
            return Err(DaemonControlError::StaleLease);
        }
        retire_locked(&mut state, &current);
        Ok(ControlReplyV1::EndCapturePause)
    }

    /// Transport disconnect hook (forwarded by the mailbox): fail
    /// open immediately for the exact peer, then wake the worker so
    /// it drops any not-ready/not-taken slot interest. Non-blocking:
    /// one brief state lock, no pipe call.
    pub(super) fn on_disconnect(&self, peer: &Arc<DaemonControlConnection>) {
        {
            let mut state = lock(&self.inner.state);
            if let Some(current) = state.registration.clone()
                && Arc::ptr_eq(&current.connection, peer)
            {
                retire_locked(&mut state, &current);
            }
        }
        crate::ffi::signal_recorder_wake();
    }

    /// Transport post-ack hook (forwarded by the mailbox): mark the
    /// exact peer publish-ready and wake the worker, outside every
    /// lock. Only now may delivery take the slot for this lease.
    pub(super) fn on_capture_published(
        &self,
        peer: &Arc<DaemonControlConnection>,
        lease_id: NonZeroU64,
    ) {
        let ready = {
            let state = lock(&self.inner.state);
            state.registration.as_ref().and_then(|current| {
                if Arc::ptr_eq(&current.connection, peer) && current.lease_id == lease_id {
                    Some(Arc::clone(&current.ready))
                } else {
                    None
                }
            })
        };
        if let Some(ready) = ready {
            ready.store(true, Ordering::SeqCst);
        }
        crate::ffi::signal_recorder_wake();
    }

    /// Signal-only exact release for owner-side discontinuities
    /// (WTS/power/desktop landmarks): drop the current registration
    /// and fail the recorder lease open, then wake the worker so it
    /// re-peeks promptly. The worker keeps running and a later Begin
    /// re-arms cleanly. Never waits on a pipe write; safe to call
    /// more than once.
    pub(super) fn retire_capture(&self) {
        {
            let mut state = lock(&self.inner.state);
            if let Some(current) = state.registration.clone() {
                retire_locked(&mut state, &current);
            }
        }
        crate::ffi::signal_recorder_wake();
    }

    /// Owner-stop fail-open: signal-only exact release (see
    /// `retire_capture`), then stop the delivery worker, preserving
    /// the signal-before-stop ordering. Touches no transport and
    /// never waits on a pipe write; safe to call more than once.
    pub(super) fn retire_all(&self) {
        self.retire_capture();
        self.inner.stopping.store(true, Ordering::SeqCst);
        crate::ffi::signal_recorder_wake();
    }

    /// Terminal shutdown: fail open, wake the worker, and join it.
    /// Idempotent (the join handle is taken once). Assembly order:
    /// `retire_all()`, mailbox/transport shutdown (server-wide stop
    /// cancels any write blocked on a stalled peer), then this.
    pub(super) fn shutdown_and_join(&self) {
        self.retire_all();
        let worker = lock(&self.inner.worker).take();
        if let Some(worker) = worker {
            let _ = worker.join();
        }
    }
}

/// Delivery outcome for one claimed key.
enum Delivery {
    /// Sent (or discarded without retiring the lease).
    Done,
    /// Transport is dead: retire the exact registration.
    Retire(CapturedRegistration),
}

/// One delivery-worker iteration body: translate off-hook, recheck,
/// send under the transport guard. No state lock is held across
/// translation or the write; the registration is re-read under a
/// brief lock and pinned by generation.
fn try_deliver(inner: &HandlerInner, claim: &crate::snapkey::CaptureClaim<'_>) -> Delivery {
    let generation = claim.generation();
    let registration = {
        let state = lock(&inner.state);
        state
            .registration
            .clone()
            .filter(|current| current.generation == generation)
    };
    let Some(registration) = registration else {
        // Lease ended/replaced between deposit and take: the key is
        // stale by generation and is discarded, never relayed.
        return Delivery::Done;
    };
    if !registration.connection.is_connected() {
        return Delivery::Retire(registration);
    }
    let raw = *claim.key();
    let translate = Arc::clone(&inner.translate);
    let typed = translate_raw_key(raw, |candidate| translate(candidate));
    if !(inner.validity)(generation) {
        return Delivery::Done;
    }
    let event = RecordedKeyEventV1 {
        lease_id: registration.lease_id,
        key: RecordedKeyV1::Windows {
            scan_code: typed.scan_code,
            vk_code: typed.vk_code,
            extended: typed.extended,
            modifiers: KeyModifiersV1 {
                super_or_cmd: typed.modifiers.super_or_cmd,
                ctrl: typed.modifiers.ctrl,
                alt_or_opt: typed.modifiers.alt_or_opt,
                shift: typed.modifiers.shift,
            },
            base_char: typed.base_char,
        },
    };
    // The closure runs under the transport lease -> writer locks,
    // immediately before the write: revalidate publish-readiness and
    // the exact generation + foreground right there. It calls no
    // connection API (the pinned registration is the exact peer;
    // the transport itself checks the event's lease against its
    // published lease) and takes no state lock.
    let ready = Arc::clone(&registration.ready);
    let validity = Arc::clone(&inner.validity);
    let result =
        registration
            .connection
            .send_recorded_key_until(event, &registration.stop, move || {
                ready.load(Ordering::SeqCst) && validity(generation)
            });
    match result {
        Ok(()) => Delivery::Done,
        // Stale at the guard (focus moved, lease moved on): discard
        // this key only; End/disconnect/reclaim own the lifecycle.
        Err(DaemonControlError::StaleLease) => Delivery::Done,
        // Write failure / dead connection: fail open exactly.
        Err(_) => Delivery::Retire(registration),
    }
}

/// Deliver one claimed key and always retire its claim exactly once
/// (`finish_recorded_claim` frees the sole slot and signals the
/// recorder wake so the worker re-peeks promptly).
fn deliver_claim(inner: &HandlerInner, claim: crate::snapkey::CaptureClaim<'static>) {
    if let Delivery::Retire(registration) = try_deliver(inner, &claim) {
        let mut state = lock(&inner.state);
        retire_locked(&mut state, &registration);
    }
    sys::finish_recorded_claim(claim);
}

/// The one event-driven delivery worker: parks on the recorder wake
/// event (deposit / publish / stop signals — no timer, no polling),
/// and takes the slot only for a publish-ready registration.
fn delivery_loop(inner: Arc<HandlerInner>) {
    loop {
        if inner.stopping.load(Ordering::SeqCst) {
            return;
        }
        let publish_ready = {
            let state = lock(&inner.state);
            state
                .registration
                .as_ref()
                .is_some_and(|current| current.ready.load(Ordering::SeqCst))
        };
        if publish_ready && let Some(claim) = sys::take_recorded_key() {
            deliver_claim(&inner, claim);
            continue;
        }
        if inner.stopping.load(Ordering::SeqCst) {
            return;
        }
        // Indefinite park: every state change that matters (deposit,
        // publish-ready, retire, stop) signals this wake.
        let _ = crate::ffi::wait_recorder_wake(u32::MAX);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::daemon_control_pipe::{
        DaemonControlPipeHandler, DaemonControlPipeServer, PipeDaemonControlClient,
    };
    use std::sync::atomic::AtomicBool as TestBool;
    use std::time::{Duration, Instant};
    use tiler_settings::daemon_control::DaemonControlClient as _;

    /// The recorder lease is process-global and the `snapkey::sys`
    /// recorder tests arm it for real on their own threads, so these
    /// pipe tests take the same shared fence serial (no
    /// `--test-threads=1` needed) and reset the lease on entry.
    fn serial() -> MutexGuard<'static, ()> {
        let guard = crate::input_handoff::fence_test_serial();
        let _ = sys::release_recorder();
        guard
    }

    fn test_endpoint(tag: &str) -> String {
        let unique = format!(
            "{}-{}-{}",
            tag,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock after epoch")
                .as_nanos()
        );
        format!("\\\\.\\pipe\\omnitiler-control-capture-test-{unique}")
    }

    fn nz64(value: u64) -> NonZeroU64 {
        NonZeroU64::new(value).expect("nonzero fixture")
    }

    /// Test adapter: the transport handler the mailbox assembly
    /// replaces in production — forwards the trio and both
    /// lifecycle hooks to the capture handler, exactly the wiring
    /// the owner assembly performs.
    struct Adapter {
        capture: Arc<ControlCaptureHandler>,
    }

    impl DaemonControlPipeHandler for Adapter {
        fn handle(
            &self,
            request: &ControlRequestV1,
            connection: &Arc<DaemonControlConnection>,
        ) -> Result<ControlReplyV1, DaemonControlError> {
            self.capture.handle_request(request, connection)
        }

        fn on_disconnect(&self, connection: &Arc<DaemonControlConnection>) {
            self.capture.on_disconnect(connection);
        }

        fn on_capture_published(
            &self,
            connection: &Arc<DaemonControlConnection>,
            lease_id: NonZeroU64,
        ) {
            self.capture.on_capture_published(connection, lease_id);
        }
    }

    fn test_capture(gate: Arc<TestBool>) -> Arc<ControlCaptureHandler> {
        // Validity seam: real recorder generation/liveness checks, with
        // the foreground leg replaced by the test gate (the worker
        // thread must never read this desktop's actual focus).
        let validity: Arc<dyn Fn(u64) -> bool + Send + Sync> = Arc::new(move |generation| {
            gate.load(Ordering::SeqCst)
                && recorder_lease().delivery_valid(generation, recorder_now_ms())
        });
        let translate: KeyTranslator = Arc::new(|_| Some('a'));
        Arc::new(ControlCaptureHandler::build(validity, translate).expect("capture handler"))
    }

    fn bind(tag: &str, capture: Arc<ControlCaptureHandler>) -> (String, DaemonControlPipeServer) {
        let endpoint = test_endpoint(tag);
        let adapter: Arc<dyn DaemonControlPipeHandler> = Arc::new(Adapter { capture });
        let server =
            DaemonControlPipeServer::bind_at(&endpoint, adapter).expect("bind capture test pipe");
        (endpoint, server)
    }

    fn raw_key() -> RawRecordedKey {
        RawRecordedKey {
            scan_code: 0x1E,
            vk_code: 0x41,
            extended: false,
            modifiers_super: true,
            modifiers_ctrl: false,
            modifiers_alt: false,
            modifiers_shift: false,
            layout: 0,
        }
    }

    /// Deposit under the currently armed generation exactly as the
    /// hook callback does (generation-tagged push + wake signal).
    fn deposit() {
        let lease = recorder_lease();
        let snap = lease.snapshot();
        assert!(snap.live_at(recorder_now_ms()), "lease armed for deposit");
        if lease.push_from_callback(raw_key(), snap.generation) {
            crate::ffi::signal_recorder_wake();
        }
    }

    fn wait_event(
        client: &PipeDaemonControlClient,
        timeout: Duration,
    ) -> Option<RecordedKeyEventV1> {
        let started = Instant::now();
        loop {
            if let Some(event) = client.poll_recorded_key_event() {
                return Some(event);
            }
            if started.elapsed() >= timeout {
                return None;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Deposit (retrying while the single slot is occupied or the
    /// publish hook has not landed yet) until the client receives
    /// the relayed event or the deadline passes.
    fn deposit_until_delivered(
        client: &PipeDaemonControlClient,
        timeout: Duration,
    ) -> Option<RecordedKeyEventV1> {
        let started = Instant::now();
        loop {
            deposit();
            if let Some(event) = wait_event(client, Duration::from_millis(100)) {
                return Some(event);
            }
            if started.elapsed() >= timeout {
                return None;
            }
        }
    }

    fn finish(capture: &ControlCaptureHandler, server: DaemonControlPipeServer) {
        capture.retire_all();
        server.join();
        capture.shutdown_and_join();
        let _ = sys::release_recorder();
    }

    #[test]
    fn begin_publishes_before_delivery_and_relays_deposited_key() {
        let _serial = serial();
        let gate = Arc::new(TestBool::new(true));
        let capture = test_capture(gate);
        let (endpoint, server) = bind("deliver", Arc::clone(&capture));
        let client = PipeDaemonControlClient::connect_at(&endpoint).expect("client ctor");

        // Real pipe round-trip: Begin ack is written and the lease
        // published on the connection before the publish hook marks
        // the peer ready; only then may the worker take the slot.
        let mode = client
            .begin_capture_pause(std::process::id(), nz64(7), 10_000)
            .expect("begin relayed");
        assert_eq!(mode, CapturePauseMode::Relayed);
        assert_eq!(client.active_capture_lease(), Some(nz64(7)));

        let event = deposit_until_delivered(&client, Duration::from_secs(3))
            .expect("deposited key relayed to lease peer");
        assert_eq!(event.lease_id, nz64(7));
        assert_eq!(
            event.key,
            RecordedKeyV1::Windows {
                scan_code: 0x1E,
                vk_code: 0x41,
                extended: false,
                modifiers: KeyModifiersV1 {
                    super_or_cmd: true,
                    ctrl: false,
                    alt_or_opt: false,
                    shift: false,
                },
                base_char: Some('a'),
            }
        );

        client.end_capture_pause(nz64(7)).expect("end");
        client.close();
        finish(&capture, server);
    }

    #[test]
    fn second_live_connection_is_busy_and_foreign_end_is_stale() {
        let _serial = serial();
        let gate = Arc::new(TestBool::new(true));
        let capture = test_capture(gate);
        let (endpoint, server) = bind("busy", Arc::clone(&capture));
        let first = PipeDaemonControlClient::connect_at(&endpoint).expect("first ctor");
        let second = PipeDaemonControlClient::connect_at(&endpoint).expect("second ctor");

        first
            .begin_capture_pause(std::process::id(), nz64(7), 10_000)
            .expect("first begin");
        // A second live connection cannot arm while the first holds
        // the registration, and cannot end the first's lease either:
        // identity is the exact connection Arc, not the lease id.
        assert_eq!(
            second.begin_capture_pause(std::process::id(), nz64(8), 10_000),
            Err(DaemonControlError::Busy)
        );
        assert_eq!(
            second.end_capture_pause(nz64(7)),
            Err(DaemonControlError::StaleLease)
        );
        assert_eq!(
            second.renew_capture_pause(nz64(7), 10_000),
            Err(DaemonControlError::StaleLease)
        );

        // The first lease is untouched by the foreign attempts.
        let event = deposit_until_delivered(&first, Duration::from_secs(3))
            .expect("first lease still delivers");
        assert_eq!(event.lease_id, nz64(7));

        first.end_capture_pause(nz64(7)).expect("first end");
        second.close();
        first.close();
        finish(&capture, server);
    }

    #[test]
    fn renew_requires_exact_lease_and_end_releases_registration() {
        let _serial = serial();
        let gate = Arc::new(TestBool::new(true));
        let capture = test_capture(gate);
        let (endpoint, server) = bind("renew", Arc::clone(&capture));
        let client = PipeDaemonControlClient::connect_at(&endpoint).expect("client ctor");

        client
            .begin_capture_pause(std::process::id(), nz64(7), 10_000)
            .expect("begin");
        assert_eq!(
            client.renew_capture_pause(nz64(999), 10_000),
            Err(DaemonControlError::StaleLease)
        );
        client
            .renew_capture_pause(nz64(7), 10_000)
            .expect("exact renew");
        assert_eq!(
            client.end_capture_pause(nz64(999)),
            Err(DaemonControlError::StaleLease)
        );
        client.end_capture_pause(nz64(7)).expect("exact end");
        // Stale renew/end after release never resurrect the lease.
        assert_eq!(
            client.renew_capture_pause(nz64(7), 10_000),
            Err(DaemonControlError::StaleLease)
        );
        assert_eq!(
            client.end_capture_pause(nz64(7)),
            Err(DaemonControlError::StaleLease)
        );
        // Registration was released: a fresh Begin on the same
        // connection arms cleanly.
        assert_eq!(
            client
                .begin_capture_pause(std::process::id(), nz64(9), 10_000)
                .expect("re-begin after end"),
            CapturePauseMode::Relayed
        );
        client.end_capture_pause(nz64(9)).expect("second end");
        client.close();
        finish(&capture, server);
    }

    #[test]
    fn disconnect_releases_fail_open_for_next_begin() {
        let _serial = serial();
        let gate = Arc::new(TestBool::new(true));
        let capture = test_capture(gate);
        let (endpoint, server) = bind("disconnect", Arc::clone(&capture));
        let first = PipeDaemonControlClient::connect_at(&endpoint).expect("first ctor");
        first
            .begin_capture_pause(std::process::id(), nz64(7), 10_000)
            .expect("begin");
        first.close();

        // The transport disconnect hook (or the stale-peer reclaim on
        // the next Begin) must free the registration promptly: poll
        // the fresh Begin until the release lands.
        let second = PipeDaemonControlClient::connect_at(&endpoint).expect("second ctor");
        let started = Instant::now();
        loop {
            match second.begin_capture_pause(std::process::id(), nz64(8), 10_000) {
                Ok(CapturePauseMode::Relayed) => break,
                Ok(_) => panic!("unexpected direct mode"),
                Err(DaemonControlError::Busy) => {
                    assert!(
                        started.elapsed() < Duration::from_secs(3),
                        "disconnect release never landed"
                    );
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(error) => panic!("unexpected begin error: {error:?}"),
            }
        }
        let event = deposit_until_delivered(&second, Duration::from_secs(3))
            .expect("successor lease delivers");
        assert_eq!(event.lease_id, nz64(8));
        second.end_capture_pause(nz64(8)).expect("end");
        second.close();
        finish(&capture, server);
    }

    #[test]
    fn invalid_validity_discards_key_without_relay_or_wedge() {
        let _serial = serial();
        let gate = Arc::new(TestBool::new(false));
        let capture = test_capture(Arc::clone(&gate));
        let (endpoint, server) = bind("discard", Arc::clone(&capture));
        let client = PipeDaemonControlClient::connect_at(&endpoint).expect("client ctor");
        client
            .begin_capture_pause(std::process::id(), nz64(7), 10_000)
            .expect("begin");

        // Post-translation revalidation fails (focus/generation leg):
        // the claimed key is discarded, the slot frees, nothing is
        // sent, and the lease itself survives for the next chord.
        deposit();
        let started = Instant::now();
        while recorder_lease().has_outstanding() {
            assert!(
                started.elapsed() < Duration::from_secs(3),
                "discarded claim never freed the slot"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(client.poll_recorded_key_event(), None);

        gate.store(true, Ordering::SeqCst);
        let event = deposit_until_delivered(&client, Duration::from_secs(3))
            .expect("valid chord after discard still relays");
        assert_eq!(event.lease_id, nz64(7));

        client.end_capture_pause(nz64(7)).expect("end");
        client.close();
        finish(&capture, server);
    }

    #[test]
    fn retire_capture_releases_exact_lease_and_worker_survives() {
        let _serial = serial();
        let gate = Arc::new(TestBool::new(true));
        let capture = test_capture(gate);
        let (endpoint, server) = bind("retire", Arc::clone(&capture));
        let client = PipeDaemonControlClient::connect_at(&endpoint).expect("client ctor");
        client
            .begin_capture_pause(std::process::id(), nz64(7), 10_000)
            .expect("begin");

        // Landmark-style signal-only retire: fail-open at once, the
        // worker thread keeps running (no stop flag), and a later
        // Begin re-arms and delivers cleanly.
        capture.retire_capture();
        let started = Instant::now();
        while recorder_lease().snapshot().lease_id() == Some(nz64(7)) {
            assert!(
                started.elapsed() < Duration::from_secs(3),
                "retire_capture never released the recorder lease"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        client
            .begin_capture_pause(std::process::id(), nz64(9), 10_000)
            .expect("re-begin after landmark retire");
        let event = deposit_until_delivered(&client, Duration::from_secs(3))
            .expect("successor lease delivers after retire");
        assert_eq!(event.lease_id, nz64(9));
        client.end_capture_pause(nz64(9)).expect("end");
        client.close();
        finish(&capture, server);
    }

    #[test]
    fn registration_stop_token_is_fresh_per_successor_and_signalled_on_retire() {
        let _serial = serial();
        let gate = Arc::new(TestBool::new(true));
        let capture = test_capture(gate);
        let (endpoint, server) = bind("token", Arc::clone(&capture));
        let client = PipeDaemonControlClient::connect_at(&endpoint).expect("client ctor");
        client
            .begin_capture_pause(std::process::id(), nz64(7), 10_000)
            .expect("begin");

        let first = {
            let state = lock(&capture.inner.state);
            let registration = state.registration.as_ref().expect("registration");
            (registration.generation, Arc::clone(&registration.stop))
        };
        assert!(!first.1.is_signaled(), "fresh token starts unsignalled");

        // Exact End retirement signals the first token; the successor
        // Begin mints a fresh generation with a fresh, unsignalled
        // token (never the retired registration's).
        client.end_capture_pause(nz64(7)).expect("end");
        assert!(first.1.is_signaled(), "End retirement signals the token");
        client
            .begin_capture_pause(std::process::id(), nz64(9), 10_000)
            .expect("successor begin");
        let second = {
            let state = lock(&capture.inner.state);
            let registration = state.registration.as_ref().expect("successor");
            (registration.generation, Arc::clone(&registration.stop))
        };
        assert!(second.0 > first.0, "successor generation advances");
        assert!(
            !Arc::ptr_eq(&first.1, &second.1),
            "successor token is fresh"
        );
        assert!(
            !second.1.is_signaled(),
            "successor token starts unsignalled"
        );

        // Landmark retire signals the successor token exactly.
        capture.retire_capture();
        assert!(second.1.is_signaled(), "retire_capture signals the token");
        client.close();
        finish(&capture, server);
    }
}
