//! Windows named-pipe transport for the ratified S1 v1 control plane.
//!
//! Production transport only: owner operations are a separate wiring step
//! behind [`DaemonControlPipeHandler`]. This module owns the reserved
//! per-user/per-session endpoint, the owner-only DACL listener (in
//! [`crate::ffi::pipe`]), bounded JSON-lines framing over the shared
//! `tiler-settings` codec, authenticated same-user peer checks, and the
//! retained-connection capture-pause lease. Blocking pipe I/O runs only on
//! dedicated server dispatch threads, the server accept thread, and the
//! client's reader thread; trait calls block the *caller's* thread (which
//! owners must keep off the UI/job/hook threads, exactly as for any
//! synchronous client) waiting on a channel, never on pipe readiness.
//!
//! Identity rules (fail closed, nothing logged - no payload, key, SID, or
//! endpoint-security values ever reach a log or error string):
//!
//! - The endpoint is the canonical `\\.\pipe\omnitiler-control-{sid}-{session}`:
//!   reserved per user and session. The first server instance is exclusive.
//! - Server side: a connecting peer must present the current user SID and
//!   session, read from the pipe-bound client pid's process token plus the
//!   pipe's own client session id. A `Begin`
//!   request's claimed `client_pid` must equal the connected pipe's client
//!   process id ([`PipeHandle::client_process_id`]); the handler is never
//!   called for a mismatched claim.
//! - Client side: the connected server must present the current user SID
//!   and session (pipe session id, plus the server process token read via
//!   its pipe-reported pid) before any request byte is written. A
//!   different-user (or different-session, or unverifiable) server is
//!   refused locally as `Unauthorized` and never trusted. Pre-read peer
//!   checks use the pipe-bound pid/session (Windows allows impersonation
//!   only after the server has read pipe data); once the first line has
//!   been read, the dispatch thread re-verifies the impersonated client
//!   token for that same connection before dispatching it, so a pid
//!   recycled between connect and token read cannot slip through.
//!
//! Capture pause: `Begin` retains the client connection; the reader thread
//! accepts a `recorded-key` event only for the active lease on that
//! connection in `relayed` mode (validated with `validate_event_for_lease`
//! plus the mode gate), queuing it for [`PipeDaemonControlClient::poll_recorded_key_event`]
//! and then invoking the handler registered with
//! [`PipeDaemonControlClient::set_recorded_key_handler`] (if any) on the
//! reader thread after the queue locks are released. Undrained queued keys
//! are retired for the exact connection that owned them on `End`, on a
//! stale-lease error, on disconnect, and on any new `Begin`. A recorded-key
//! write blocked on a stalled peer is additionally cancellable per capture
//! through [`DaemonControlConnection::send_recorded_key_until`]: the
//! caller-owned per-capture stop (`End`/retire signals it, off the owner
//! and UI threads) waits alongside the server stop and a connection-local
//! breaker. A stop signaled before the write is admitted refuses as stale
//! with the connection undamaged; one that aborts a submitted write trips
//! only that connection's breaker (its reader wakes, later replies on it
//! are suppressed instead of being appended after a possible partial
//! frame, and its dispatch thread exits via `on_disconnect`) and never
//! signals the server stop. EOF, transport
//! failure, or explicit [`PipeDaemonControlClient::close`]
//! fails pending calls, clears the lease, and invokes the disconnect
//! handler once per connection. The existing [`DaemonControlClient`]
//! trait has no event-delivery method, so event polling and the disconnect
//! handler are inherent methods on the concrete client (see the module
//! handover for the trait-extension options); no trait change is smuggled
//! in here.

use std::collections::VecDeque;
use std::io;
use std::num::{NonZeroU32, NonZeroU64};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use tiler_settings::daemon_control::{
    CapturePauseMode, ControlDecodeError, ControlErrorFrameV1, ControlEventV1, ControlFrameV1,
    ControlReplyFrameV1, ControlReplyV1, ControlRequestFrameV1, ControlRequestV1,
    DaemonControlClient, DaemonControlError, DaemonControlErrorKind, DaemonHealthSnapshot,
    MAX_CONTROL_LINE_BYTES, RecordedKeyEventV1, decode_frame_line, encode_error_line,
    encode_event_line, encode_reply_line, encode_request_line, validate_event_for_lease,
    validate_reply_for_request, validate_reply_frame_for_request,
};
use tiler_settings::diagnostics::ActiveLogLevel;

use crate::ffi::pipe::{
    PipeConnect, PipeHandle, PipeRead, PipeSecurity, PipeStop, PipeWrite, connect_pipe_client,
    create_server_instance, wait_for_pipe,
};

/// Bounded client connect budget (kernel `WaitNamedPipe` waits, no polling).
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
// Per-call bound is also `CONNECT_TIMEOUT`, taken as an absolute
// deadline after `call_lock` (see `call`): covers connect/write/reply.
/// Maximum live server connections (dispatch threads). The OS allows 255
/// pipe instances, but each live connection costs a thread and an open
/// handle set, so the transport caps far below that: 16 bounds same-user
/// misbehavior (a stray loop or a hostile same-user peer cannot exhaust
/// threads/handles or stall owner shutdown) while comfortably covering
/// legitimate concurrent clients — Settings, CLI, and diagnostics are a
/// handful. Excess *authenticated* peers are closed (their next call sees
/// `Transport`), unauthenticated peers never reach a thread at all, and
/// the first refusal per server fires
/// [`DaemonControlPipeHandler::on_connection_capacity`] exactly once.
pub(crate) const MAX_SERVER_CONNECTIONS: usize = 16;
/// Bounded recorded-key queue per client; a flooded queue drops the newest
/// event instead of growing memory (recording is fail-open to manual entry).
const EVENT_QUEUE_CAP: usize = 64;
const READ_CHUNK_BYTES: usize = 8 * 1024;

fn transport() -> DaemonControlError {
    DaemonControlError::Transport
}

/// Reserved production endpoint for the current user and session.
pub fn control_pipe_endpoint() -> io::Result<String> {
    let (sid, session) = current_identity()?;
    Ok(endpoint_for(&sid, session))
}

fn endpoint_for(sid: &str, session: u32) -> String {
    let safe_sid: String = sid
        .chars()
        .map(|c| if c == '\\' || c == '/' { '_' } else { c })
        .collect();
    format!("{CANONICAL_ENDPOINT_PREFIX}{safe_sid}-{session}")
}

/// The one canonical control endpoint name (approved, no alias, no
/// `Local\` session prefix): `\\.\pipe\omnitiler-control-{sid}-{session}`.
const CANONICAL_ENDPOINT_PREFIX: &str = "\\\\.\\pipe\\omnitiler-control-";

fn validate_endpoint(endpoint: &str) -> io::Result<()> {
    let invalid = || io::Error::new(io::ErrorKind::InvalidInput, "invalid pipe endpoint");
    if endpoint.is_empty()
        || endpoint.len() > 240
        || endpoint.contains('\0')
        || !endpoint.starts_with(CANONICAL_ENDPOINT_PREFIX)
    {
        return Err(invalid());
    }
    Ok(())
}

fn current_identity() -> io::Result<(String, u32)> {
    let sid = crate::ffi::user_sid_current()
        .map_err(|_| io::Error::other("current user identity unavailable"))?;
    let session = crate::ffi::session_of_pid(crate::ffi::current_process_id())
        .map_err(|_| io::Error::other("current session identity unavailable"))?;
    Ok((sid, session))
}

// ---------------------------------------------------------------------------
// Bounded line framing over one pipe handle + stop event.
// ---------------------------------------------------------------------------

enum LineRead {
    Line(Vec<u8>),
    Eof,
    Stopped,
}

struct LineIo<'a> {
    pipe: &'a PipeHandle,
    stops: &'a [&'a PipeStop],
    buffer: Vec<u8>,
}

impl<'a> LineIo<'a> {
    fn new(pipe: &'a PipeHandle, stops: &'a [&'a PipeStop]) -> Self {
        Self {
            pipe,
            stops,
            buffer: Vec::new(),
        }
    }

    /// Read one LF-terminated line. Oversized, unterminated-at-EOF, or
    /// failed input is `Transport` (callers close the connection, which is
    /// the v1 rule for oversized/unterminated input).
    fn read_line(&mut self) -> Result<LineRead, DaemonControlError> {
        let mut chunk = [0u8; READ_CHUNK_BYTES];
        loop {
            if let Some(pos) = self.buffer.iter().position(|byte| *byte == b'\n') {
                let line: Vec<u8> = self.buffer.drain(..=pos).collect();
                return Ok(LineRead::Line(line));
            }
            if self.buffer.len() > MAX_CONTROL_LINE_BYTES {
                return Err(transport());
            }
            match self.pipe.read_chunk_until(&mut chunk, self.stops) {
                Ok(PipeRead::Bytes(n)) => self.buffer.extend_from_slice(&chunk[..n]),
                Ok(PipeRead::Eof) => {
                    return if self.buffer.is_empty() {
                        Ok(LineRead::Eof)
                    } else {
                        Err(transport())
                    };
                }
                Ok(PipeRead::Stopped) => return Ok(LineRead::Stopped),
                Err(_) => return Err(transport()),
            }
        }
    }
}

/// Write one line waiting only on `stop`. Test-only; the client uses
/// [`write_line_until`].
#[cfg(test)]
fn write_line(pipe: &PipeHandle, stop: &PipeStop, line: &[u8]) -> Result<(), DaemonControlError> {
    match pipe.write_all(line, stop) {
        Ok(PipeWrite::Done) => Ok(()),
        Ok(PipeWrite::Stopped) | Err(_) => Err(transport()),
    }
}

/// Write one line bounded by the call's absolute deadline; expiry
/// reports `Stopped` (kernel wait, no polling).
fn write_line_until(
    pipe: &PipeHandle,
    stop: &PipeStop,
    line: &[u8],
    deadline: Instant,
) -> Result<(), DaemonControlError> {
    match pipe.write_all_until_deadline(line, &[stop], deadline) {
        Ok(PipeWrite::Done) => Ok(()),
        Ok(PipeWrite::Stopped) | Err(_) => Err(transport()),
    }
}

// ---------------------------------------------------------------------------
// Server: handler interface, per-connection dispatch, shutdown handle.
// ---------------------------------------------------------------------------

/// Handler-facing view of one authenticated client connection. The handler
/// may retain a clone to deliver relayed recorded keys later (from off-hook
/// owner context: sending may block on pipe flow control, so it must never
/// run inside a hook callback).
///
/// `stop` is the server-wide stop shared by every connection; `breaker`
/// is this connection's own stop. Tripping the breaker fails closed only
/// this connection (its blocked reader wakes, its dispatch thread exits,
/// and no further reply is written on it) without signalling the server
/// stop or disturbing any other connection.
pub struct DaemonControlConnection {
    pipe: Arc<PipeHandle>,
    stop: Arc<PipeStop>,
    breaker: Arc<PipeStop>,
    writer: Arc<Mutex<()>>,
    peer_pid: u32,
    lease: Arc<Mutex<Option<ServerLease>>>,
    connected: Arc<AtomicBool>,
}

#[derive(Debug, Clone, Copy)]
struct ServerLease {
    lease_id: NonZeroU64,
    mode: CapturePauseMode,
}

impl DaemonControlConnection {
    fn new(pipe: Arc<PipeHandle>, stop: Arc<PipeStop>, peer_pid: u32) -> io::Result<Self> {
        Ok(Self {
            pipe,
            stop,
            breaker: Arc::new(PipeStop::new()?),
            writer: Arc::new(Mutex::new(())),
            peer_pid,
            lease: Arc::new(Mutex::new(None)),
            connected: Arc::new(AtomicBool::new(true)),
        })
    }

    /// Trip only this connection's breaker: signal its local stop (waking
    /// its blocked reader and any writer waiting on it) and mark it
    /// disconnected. Never blocks and never touches the server stop, so
    /// it is safe to call with the lease/writer locks held — indeed a
    /// writer aborting a submitted frame trips it *before* releasing
    /// those locks, so a reply queued behind the writer observes the
    /// tripped breaker and writes nothing after the partial frame.
    fn trip_breaker(&self) {
        self.breaker.signal();
        self.connected.store(false, Ordering::SeqCst);
    }

    fn is_broken(&self) -> bool {
        self.breaker.is_signaled()
    }

    /// Write one reply/error line on this connection, waiting on the
    /// server stop and this connection's breaker. A tripped breaker (or a
    /// write aborted after submission) refuses with `Transport` and
    /// submits nothing further, so a reply pending behind an aborted
    /// recorded-key write is suppressed rather than appended after a
    /// possibly-partial frame.
    fn write_conn_line(&self, line: &[u8]) -> Result<(), DaemonControlError> {
        if self.is_broken() {
            return Err(transport());
        }
        match self
            .pipe
            .write_all_until(line, &[&*self.stop, &*self.breaker])
        {
            Ok(PipeWrite::Done) => Ok(()),
            Ok(PipeWrite::Stopped) | Err(_) => {
                self.trip_breaker();
                Err(transport())
            }
        }
    }

    /// Process id of the authenticated client, from the connected pipe.
    pub fn peer_pid(&self) -> u32 {
        self.peer_pid
    }

    /// The lease this connection currently carries (set only by a
    /// successful `Begin` reply on this connection).
    pub fn active_lease(&self) -> Option<NonZeroU64> {
        self.lease
            .lock()
            .ok()
            .and_then(|lease| lease.map(|active| active.lease_id))
    }

    pub fn is_connected(&self) -> bool {
        self.connected.load(Ordering::SeqCst)
    }

    /// Send one relayed recorded key to this connection's peer. Refused
    /// unless `event` names this connection's active `relayed` lease;
    /// events are never broadcast to other connections.
    ///
    /// Lease-publication ordering: the lease guard is held across the
    /// write (lock order lease -> writer, everywhere). `End`/`Renew`
    /// publication and the `End` reply write acquire the same writer lock
    /// *after* their lease transition, so no event for a stale lease can
    /// be written after the `End` ack, and no event for a new lease can
    /// precede its `Begin` ack: a racing send either completes entirely
    /// before the transition (peer sees event, then ack) or observes the
    /// transition and is refused. The write itself is stoppable via the
    /// connection stop event, so holding the guard never blocks shutdown;
    /// concurrent senders serialize on the writer lock in turn. For a
    /// write that a narrower signal must be able to cancel, use
    /// [`Self::send_recorded_key_until`].
    pub fn send_recorded_key(&self, event: RecordedKeyEventV1) -> Result<(), DaemonControlError> {
        self.send_recorded_key_inner(event, None, || true)
    }

    /// Cancellable [`Self::send_recorded_key`]: the production recorded-key
    /// entry for a capture lane that owns one sticky per-capture stop
    /// (an `Arc<PipeStop>` minted per registration; `End`/retire signalling
    /// it is a single non-blocking `SetEvent` from any thread).
    ///
    /// Signature: `send_recorded_key_until(event, stop, predicate)`. The
    /// predicate is evaluated only after this connection's writer lock
    /// has been acquired and immediately before admission, still under
    /// the lease guard above; it runs with both locks held, so it must
    /// be a cheap, non-blocking check and must not call back into this
    /// connection. This call blocks only the calling (delivery) thread,
    /// in one kernel wait on
    /// `[operation, server stop, connection breaker, stop]` — never the
    /// thread that signals `stop`, and never an owner/UI/hook thread
    /// unless the caller chooses to run it there.
    ///
    /// Outcomes:
    ///
    /// - `Ok(())`: the whole frame was written. A completion racing the
    ///   stop wins, so a frame finished before the signal is delivered.
    /// - `StaleLease`: the lease does not match, the predicate returned
    ///   `false`, or `stop` was already signaled at admission (after the
    ///   predicate, immediately before submission — a signal arriving
    ///   while this call waited for the lease/writer locks is caught
    ///   here too). Nothing was submitted by this call, the breaker is
    ///   not tripped, and the connection stays usable: a later `End`
    ///   still replies on it and a send under a fresh stop still works.
    /// - `Transport`: the connection was already broken, a listed stop
    ///   signaled by the server, or any stop aborted the write after
    ///   admission. The last case is fail-closed for this connection
    ///   only: the breaker is tripped while the locks are still held, so
    ///   the reader wakes, the dispatch thread exits through
    ///   `on_disconnect`, and a reply (such as the `End` ack) queued
    ///   behind this writer is suppressed instead of being appended
    ///   after a possibly-partial frame. The server stop is not
    ///   signaled and other connections are unaffected. The boundary is
    ///   the admission check: a signal after it counts as aborting the
    ///   submitted write even if the kernel transferred zero bytes
    ///   before the cancel, because a byte stream cannot prove that.
    pub fn send_recorded_key_until(
        &self,
        event: RecordedKeyEventV1,
        stop: &PipeStop,
        current: impl FnOnce() -> bool,
    ) -> Result<(), DaemonControlError> {
        self.send_recorded_key_inner(event, Some(stop), current)
    }

    fn send_recorded_key_inner(
        &self,
        event: RecordedKeyEventV1,
        capture_stop: Option<&PipeStop>,
        current: impl FnOnce() -> bool,
    ) -> Result<(), DaemonControlError> {
        if !self.is_connected() || self.is_broken() {
            return Err(transport());
        }
        let active = self.lease.lock().map_err(|_| transport())?;
        match *active {
            Some(ServerLease {
                lease_id,
                mode: CapturePauseMode::Relayed,
            }) if lease_id == event.lease_id => {}
            _ => return Err(DaemonControlError::StaleLease),
        }
        let frame = ControlEventV1::RecordedKey(event);
        let line = encode_event_line(&frame)?;
        let _guard = self.writer.lock().map_err(|_| transport())?;
        if !current() {
            return Err(DaemonControlError::StaleLease);
        }
        // Admission point: no byte of this frame has been submitted yet.
        // A capture stop already signaled here (including while this call
        // waited on the locks above) refuses as stale with the connection
        // undamaged; a connection-level stop refuses as transport.
        if capture_stop.is_some_and(|stop| stop.is_signaled()) {
            return Err(DaemonControlError::StaleLease);
        }
        if self.is_broken() || self.stop.is_signaled() || !self.is_connected() {
            return Err(transport());
        }
        let written = match capture_stop {
            Some(stop) => self
                .pipe
                .write_all_until(line.as_bytes(), &[&*self.stop, &*self.breaker, stop]),
            None => self
                .pipe
                .write_all_until(line.as_bytes(), &[&*self.stop, &*self.breaker]),
        };
        match written {
            Ok(PipeWrite::Done) => Ok(()),
            // Aborted after admission: the frame may be partly on the
            // wire. Fail closed only this connection, still holding the
            // lease and writer guards, before any queued reply can run.
            Ok(PipeWrite::Stopped) | Err(_) => {
                self.trip_breaker();
                Err(transport())
            }
        }
    }

    fn write_begin_reply(&self, lease: ServerLease, line: &[u8]) -> Result<(), DaemonControlError> {
        // The writer alone cannot fence the gap between publishing a new lease
        // and sending its reply. Use the same lease → writer order as event
        // sends, and make the lease usable only after the reply is on the pipe.
        let mut active = self.lease.lock().map_err(|_| transport())?;
        let _writer = self.writer.lock().map_err(|_| transport())?;
        self.write_conn_line(line)?;
        *active = Some(lease);
        Ok(())
    }

    fn note_renew(&self, lease_id: NonZeroU64) {
        if let Ok(mut lease) = self.lease.lock()
            && lease.map(|active| active.lease_id) != Some(lease_id)
        {
            *lease = None;
        }
    }

    fn note_end(&self, lease_id: NonZeroU64) {
        if let Ok(mut lease) = self.lease.lock()
            && lease.map(|active| active.lease_id) == Some(lease_id)
        {
            *lease = None;
        }
    }

    fn mark_disconnected(&self) {
        // Trip the breaker too, so a writer blocked on a stalled peer
        // wakes and fails as transport instead of outliving its reader.
        self.trip_breaker();
    }
}

/// Real owner operations behind the pipe. Wiring the Windows owner to this
/// trait is a separate step; the transport enforces framing, peer identity,
/// `Begin` pid binding, reply pairing, and per-connection lease tracking
/// around every call.
pub trait DaemonControlPipeHandler: Send + Sync {
    fn handle(
        &self,
        request: &ControlRequestV1,
        connection: &Arc<DaemonControlConnection>,
    ) -> Result<ControlReplyV1, DaemonControlError>;

    /// Called exactly once when this connection ends for any reason
    /// (clean EOF included): the fail-open release point for any lease
    /// this connection carried. Runs on the dispatch thread; owners must
    /// keep it non-blocking (marshal to the owner thread if needed).
    fn on_disconnect(&self, _connection: &Arc<DaemonControlConnection>) {}

    /// Called only after a successful relayed `Begin` acknowledgement
    /// has been written to this connection and its lease published on
    /// it, with no lease or writer lock held. Runs on the dispatch
    /// thread; owners must keep it non-blocking (it exists so the
    /// capture lane can become ready for a slot that predates the ack).
    fn on_capture_published(
        &self,
        _connection: &Arc<DaemonControlConnection>,
        _lease_id: NonZeroU64,
    ) {
    }

    /// Called at most once per server, on the first authenticated
    /// connection refused for capacity (`MAX_SERVER_CONNECTIONS` live).
    /// Runs on the accept thread with no connection-list lock held; owners
    /// should bridge it to one structured async log line and return
    /// promptly (the transport adds no logging dependency of its own).
    fn on_connection_capacity(&self) {}
}

/// Cloneable narrow shutdown signal for the owner loop: signalling wakes
/// the blocked accept and every connection's blocked read/write. It never
/// blocks the caller. The owner then calls [`DaemonControlPipeServer::join`]
/// during terminal shutdown to reap threads.
#[derive(Clone)]
pub struct DaemonControlPipeShutdown {
    stop: Arc<PipeStop>,
}

impl DaemonControlPipeShutdown {
    pub fn signal_stop(&self) {
        self.stop.signal();
    }
}

pub struct DaemonControlPipeServer {
    stop: Arc<PipeStop>,
    accept_thread: Option<JoinHandle<()>>,
    connections: Arc<Mutex<Vec<JoinHandle<()>>>>,
}

impl DaemonControlPipeServer {
    /// Bind the reserved per-user/per-session endpoint. Fails if another
    /// server already holds it (exclusive first instance).
    pub fn bind(handler: Arc<dyn DaemonControlPipeHandler>) -> io::Result<Self> {
        Self::bind_at(&control_pipe_endpoint()?, handler)
    }

    /// Bind an explicit endpoint (private test loops use unique names;
    /// production callers use [`Self::bind`]).
    pub fn bind_at(endpoint: &str, handler: Arc<dyn DaemonControlPipeHandler>) -> io::Result<Self> {
        validate_endpoint(endpoint)?;
        let expected = current_identity()?;
        let security = PipeSecurity::owner_only()?;
        let first = create_server_instance(endpoint, true, &security)?;
        let stop = Arc::new(PipeStop::new()?);
        let connections = Arc::new(Mutex::new(Vec::new()));
        let accept_stop = stop.clone();
        let accept_connections = connections.clone();
        let accept_endpoint = endpoint.to_owned();
        let accept_thread = std::thread::Builder::new()
            .name("omnitiler-control-accept".to_owned())
            .spawn(move || {
                accept_loop(
                    first,
                    accept_endpoint,
                    accept_stop,
                    accept_connections,
                    handler,
                    expected,
                )
            })?;
        Ok(Self {
            stop,
            accept_thread: Some(accept_thread),
            connections,
        })
    }

    pub fn shutdown_handle(&self) -> DaemonControlPipeShutdown {
        DaemonControlPipeShutdown {
            stop: self.stop.clone(),
        }
    }

    /// Signal stop and join the accept thread and every connection thread.
    /// Connection threads exit once their blocked I/O is cancelled; a
    /// handler call in flight runs to completion first.
    pub fn join(mut self) {
        self.stop.signal();
        if let Some(thread) = self.accept_thread.take() {
            let _ = thread.join();
        }
        let handles: Vec<JoinHandle<()>> = self
            .connections
            .lock()
            .map(|mut guard| std::mem::take(&mut *guard))
            .unwrap_or_else(|poisoned| std::mem::take(&mut *poisoned.into_inner()));
        for handle in handles {
            let _ = handle.join();
        }
    }
}

impl Drop for DaemonControlPipeServer {
    fn drop(&mut self) {
        // Detached threads observe the signal and exit; `join` is the
        // reaping path for terminal shutdown.
        self.stop.signal();
    }
}

fn accept_loop(
    first: PipeHandle,
    endpoint: String,
    stop: Arc<PipeStop>,
    connections: Arc<Mutex<Vec<JoinHandle<()>>>>,
    handler: Arc<dyn DaemonControlPipeHandler>,
    expected: (String, u32),
) {
    // Once-per-server capacity signal: claimed before the callback so
    // concurrent refusals report exactly once, outside the conn-list lock.
    let capacity_reported = AtomicBool::new(false);
    let security = match PipeSecurity::owner_only() {
        Ok(security) => security,
        Err(_) => return,
    };
    let mut pending = first;
    loop {
        match pending.connect(&stop) {
            Ok(PipeConnect::Connected) => {}
            Ok(PipeConnect::Stopped) => break,
            Err(_) => {
                if stop.is_signaled() {
                    break;
                }
                match create_server_instance(&endpoint, false, &security) {
                    Ok(next) => {
                        pending = next;
                        continue;
                    }
                    Err(_) => break,
                }
            }
        }
        // Park the next instance before verifying/handling this one, so
        // the endpoint is never momentarily absent (fixture pattern).
        let next = create_server_instance(&endpoint, false, &security).ok();
        let accepted = Arc::new(pending);
        match verify_client_peer(&accepted, &expected) {
            Ok(peer_pid) => {
                // Prune finished threads first so the cap counts only
                // live connections; past the cap, close without a thread.
                let at_cap = connections
                    .lock()
                    .map(|mut list| {
                        list.retain(|thread| !thread.is_finished());
                        list.len() >= MAX_SERVER_CONNECTIONS
                    })
                    .unwrap_or(true);
                if !at_cap && !stop.is_signaled() {
                    // Breaker creation failed: close this peer without a
                    // dispatch thread rather than serving it unguarded.
                    if let Ok(connection) =
                        DaemonControlConnection::new(accepted.clone(), stop.clone(), peer_pid)
                    {
                        let connection = Arc::new(connection);
                        let handler_clone = handler.clone();
                        let spawn = std::thread::Builder::new()
                            .name("omnitiler-control-conn".to_owned())
                            .spawn(move || dispatch_loop(connection, handler_clone));
                        if let Ok(handle) = spawn
                            && let Ok(mut list) = connections.lock()
                        {
                            list.push(handle);
                        }
                    }
                } else if at_cap && !capacity_reported.swap(true, Ordering::SeqCst) {
                    // First capacity refusal for this server: fire once,
                    // here on the accept thread, with no lock held. The
                    // accepted handle drops right after as an ordinary
                    // close (no reply, no handler dispatch).
                    handler.on_connection_capacity();
                }
                // At cap (or shutting down): `accepted` drops here and the
                // peer observes a clean close; no handler, no thread held.
            }
            Err(_) => {
                // Unauthenticated peer: close without a reply, no handler.
            }
        }
        match next {
            Some(next) => pending = next,
            None => break,
        }
        if stop.is_signaled() {
            break;
        }
    }
}

/// Authenticated same-user peer check for one connected client. The pipe's
/// own client pid/session come from the kernel-bound connection; the user
/// SID is read from that pid's process token (held query handle, never a
/// payload or scan). Impersonation is deliberately not used here: Windows
/// refuses `ImpersonateNamedPipeClient` until the server has read data, so
/// a pre-read impersonation check would reject every legitimate client.
fn verify_client_peer(pipe: &PipeHandle, expected: &(String, u32)) -> io::Result<u32> {
    let pid = pipe.client_process_id()?;
    let pipe_session = pipe.client_session_id()?;
    if pipe_session != expected.1 {
        return Err(io::Error::other("pipe peer identity mismatch"));
    }
    let process = crate::ffi::open_process_query(pid)
        .map_err(|_| io::Error::other("pipe peer identity unavailable"))?;
    let sid = crate::ffi::user_sid_of(&process)
        .map_err(|_| io::Error::other("pipe peer identity unavailable"))?;
    if sid == expected.0 {
        Ok(pid)
    } else {
        Err(io::Error::other("pipe peer identity mismatch"))
    }
}

fn dispatch_loop(
    connection: Arc<DaemonControlConnection>,
    handler: Arc<dyn DaemonControlPipeHandler>,
) {
    let reader_stops: [&PipeStop; 2] = [&connection.stop, &connection.breaker];
    let mut io = LineIo::new(&connection.pipe, &reader_stops);
    // Pre-read verification (pid/session/token in `accept_loop`) already
    // gated this connection. After the first line is read, impersonation
    // is legal, so re-verify the impersonated client token for this exact
    // connection before dispatching any of its bytes.
    let mut impersonation_verified = false;
    loop {
        match io.read_line() {
            Ok(LineRead::Line(bytes)) => {
                if !impersonation_verified {
                    match verify_impersonated_peer(&connection) {
                        Ok(()) => impersonation_verified = true,
                        Err(()) => break,
                    }
                }
                if !process_server_line(&connection, &handler, &bytes) {
                    break;
                }
            }
            Ok(LineRead::Eof) | Ok(LineRead::Stopped) => break,
            Err(_) => break,
        }
    }
    connection.mark_disconnected();
    handler.on_disconnect(&connection);
}

/// Post-read impersonation check: the connected client token must still
/// be the current user/session for this connection's pipe-bound pid.
fn verify_impersonated_peer(connection: &DaemonControlConnection) -> Result<(), ()> {
    let expected = current_identity().map_err(|_| ())?;
    let (sid, session) = connection
        .pipe
        .impersonated_client_identity()
        .map_err(|_| ())?;
    let pipe_session = connection.pipe.client_session_id().map_err(|_| ())?;
    let pipe_pid = connection.pipe.client_process_id().map_err(|_| ())?;
    if sid == expected.0
        && session == expected.1
        && pipe_session == expected.1
        && pipe_pid == connection.peer_pid()
    {
        Ok(())
    } else {
        Err(())
    }
}

/// Returns whether the connection stays open.
fn process_server_line(
    connection: &Arc<DaemonControlConnection>,
    handler: &Arc<dyn DaemonControlPipeHandler>,
    bytes: &[u8],
) -> bool {
    match decode_frame_line(bytes) {
        Err(ControlDecodeError::Close) => false,
        Err(ControlDecodeError::UnsupportedVersion(Some(id))) => {
            send_error(connection, id, DaemonControlErrorKind::UnsupportedVersion);
            false
        }
        Err(ControlDecodeError::InvalidArgument(Some(id))) => {
            send_error(connection, id, DaemonControlErrorKind::InvalidArgument)
        }
        Err(_) => false,
        Ok(ControlFrameV1::Request(frame)) => process_request(connection, handler, &frame),
        Ok(_) => false,
    }
}

fn process_request(
    connection: &Arc<DaemonControlConnection>,
    handler: &Arc<dyn DaemonControlPipeHandler>,
    frame: &ControlRequestFrameV1,
) -> bool {
    let id = frame.id;
    let request = &frame.request;
    // Transport-enforced `Begin` binding: the claimed pid must be the
    // connected pipe's client pid, never a payload assertion alone.
    if let ControlRequestV1::BeginCapturePause { client_pid, .. } = request
        && *client_pid != connection.peer_pid()
    {
        return send_error(connection, id, DaemonControlErrorKind::Unauthorized);
    }
    match handler.handle(request, connection) {
        Ok(reply) => {
            if validate_reply_for_request(request, &reply).is_err() {
                return send_error(connection, id, DaemonControlErrorKind::Internal);
            }
            match (request, &reply) {
                (
                    ControlRequestV1::RenewCapturePause { lease_id, .. },
                    ControlReplyV1::RenewCapturePause,
                ) => connection.note_renew(*lease_id),
                (
                    ControlRequestV1::EndCapturePause { lease_id },
                    ControlReplyV1::EndCapturePause,
                ) => connection.note_end(*lease_id),
                _ => {}
            }
            let reply_frame = ControlReplyFrameV1 { id, reply };
            match encode_reply_line(&reply_frame) {
                Ok(line) => {
                    if let (
                        ControlRequestV1::BeginCapturePause { lease_id, .. },
                        ControlReplyV1::BeginCapturePause { mode },
                    ) = (request, &reply_frame.reply)
                    {
                        let published = connection
                            .write_begin_reply(
                                ServerLease {
                                    lease_id: *lease_id,
                                    mode: *mode,
                                },
                                line.as_bytes(),
                            )
                            .is_ok();
                        // The ack is on the pipe and the lease is
                        // published (both guards dropped with the
                        // helper); only now may the owner be told.
                        if published && *mode == CapturePauseMode::Relayed {
                            handler.on_capture_published(connection, *lease_id);
                        }
                        return published;
                    }
                    let _guard = match connection.writer.lock() {
                        Ok(guard) => guard,
                        Err(_) => return false,
                    };
                    connection.write_conn_line(line.as_bytes()).is_ok()
                }
                // Oversized reply (world summary): v1 says `unavailable`,
                // never a partial frame.
                Err(_) => send_error(connection, id, DaemonControlErrorKind::Unavailable),
            }
        }
        Err(error) => {
            let kind = error
                .wire_kind()
                .unwrap_or(DaemonControlErrorKind::Internal);
            if kind == DaemonControlErrorKind::StaleLease {
                match request {
                    ControlRequestV1::RenewCapturePause { lease_id, .. } => {
                        connection.note_end(*lease_id)
                    }
                    ControlRequestV1::EndCapturePause { lease_id } => {
                        connection.note_end(*lease_id)
                    }
                    _ => {}
                }
            }
            send_error(connection, id, kind)
        }
    }
}

fn send_error(
    connection: &Arc<DaemonControlConnection>,
    id: NonZeroU32,
    kind: DaemonControlErrorKind,
) -> bool {
    let frame = ControlErrorFrameV1 { id, kind };
    let Ok(line) = encode_error_line(&frame) else {
        return false;
    };
    let Ok(_guard) = connection.writer.lock() else {
        return false;
    };
    connection.write_conn_line(line.as_bytes()).is_ok()
}

// ---------------------------------------------------------------------------
// Client: persistent retained connection, reader-thread demultiplexing.
// ---------------------------------------------------------------------------

struct ClientShared {
    endpoint: String,
    connect_timeout: Duration,
    call_timeout: Duration,
    closed: AtomicBool,
    call_lock: Mutex<()>,
    conn: Mutex<Option<Arc<ClientConnection>>>,
    next_id: AtomicU32,
    next_connection_id: AtomicU64,
    events: Mutex<VecDeque<QueuedRecordedKey>>,
    recorded_key_handler: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    disconnect_handler: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
}

/// A queued relayed key tagged with the exact connection that accepted
/// it, so retirement by a stale reader can never clear a reconnected
/// connection's keys (including under a reused lease id).
struct QueuedRecordedKey {
    connection_id: u64,
    event: RecordedKeyEventV1,
}

impl ClientShared {
    /// Drop queued keys owned by `connection_id` (and, when `lease_id`
    /// is given, only keys for that lease). Keys of every other
    /// connection are untouched.
    fn purge_recorded_keys(&self, connection_id: u64, lease_id: Option<NonZeroU64>) {
        if let Ok(mut queue) = self.events.lock() {
            queue.retain(|queued| {
                if queued.connection_id != connection_id {
                    return true;
                }
                match lease_id {
                    None => false,
                    Some(lease_id) => queued.event.lease_id != lease_id,
                }
            });
        }
    }
}

struct ClientConnection {
    id: u64,
    pipe: Arc<PipeHandle>,
    stop: Arc<PipeStop>,
    writer: Arc<Mutex<()>>,
    pending: Mutex<Option<Pending>>,
    lease: Mutex<Option<ClientLease>>,
    failed: AtomicBool,
    reader: Mutex<Option<JoinHandle<()>>>,
    shared: Arc<ClientShared>,
}

#[derive(Clone, Copy)]
struct ClientLease {
    lease_id: NonZeroU64,
    mode: CapturePauseMode,
}

struct Pending {
    id: NonZeroU32,
    request: ControlRequestV1,
    tx: mpsc::Sender<Result<ControlReplyV1, DaemonControlError>>,
}

/// Windows named-pipe [`DaemonControlClient`]. One retained connection is
/// established lazily and reused; calls are serialized (exactly one
/// outstanding). Each call has a `CONNECT_TIMEOUT` budget taken after
/// the call lock: on expiry it fails as `Transport`, tears the
/// connection down (so a late reply cannot answer a later call) and
/// is never retried; the *next* call reconnects.
pub struct PipeDaemonControlClient {
    shared: Arc<ClientShared>,
}

impl PipeDaemonControlClient {
    /// Connect (lazily, on first call) to the reserved endpoint.
    pub fn connect_default() -> Result<Self, DaemonControlError> {
        let endpoint = control_pipe_endpoint().map_err(|_| transport())?;
        Self::connect_at(&endpoint)
    }

    /// Connect (lazily) to an explicit endpoint. Production callers use
    /// [`Self::connect_default`]; private tests use unique names.
    pub fn connect_at(endpoint: &str) -> Result<Self, DaemonControlError> {
        Self::connect_at_timeout(endpoint, CONNECT_TIMEOUT)
    }

    fn connect_at_timeout(endpoint: &str, timeout: Duration) -> Result<Self, DaemonControlError> {
        Self::connect_at_timeouts(endpoint, timeout, CONNECT_TIMEOUT)
    }

    fn connect_at_timeouts(
        endpoint: &str,
        connect_timeout: Duration,
        call_timeout: Duration,
    ) -> Result<Self, DaemonControlError> {
        validate_endpoint(endpoint).map_err(|_| DaemonControlError::InvalidArgument)?;
        Ok(Self {
            shared: Arc::new(ClientShared {
                endpoint: endpoint.to_owned(),
                connect_timeout,
                call_timeout,
                closed: AtomicBool::new(false),
                call_lock: Mutex::new(()),
                conn: Mutex::new(None),
                next_id: AtomicU32::new(1),
                next_connection_id: AtomicU64::new(1),
                events: Mutex::new(VecDeque::new()),
                recorded_key_handler: Mutex::new(None),
                disconnect_handler: Mutex::new(None),
            }),
        })
    }

    /// The lease this connection currently carries, if any.
    pub fn active_capture_lease(&self) -> Option<NonZeroU64> {
        let conn = self.shared.conn.lock().ok()?.clone()?;
        conn.lease
            .lock()
            .ok()
            .and_then(|lease| lease.map(|active| active.lease_id))
    }

    /// Oldest queued relayed key for the active lease, if any. Events are
    /// queued only when they pass lease + mode validation on the reader
    /// thread; polling never performs pipe I/O. Keys still queued when
    /// their lease ends, goes stale, disconnects, or is superseded by a
    /// new `Begin` are retired instead of being returned here.
    pub fn poll_recorded_key_event(&self) -> Option<RecordedKeyEventV1> {
        self.shared
            .events
            .lock()
            .ok()?
            .pop_front()
            .map(|queued| queued.event)
    }

    /// Register (or clear with `None`) the handler invoked on the reader
    /// thread after a validated recorded key has been enqueued (and the
    /// queue and lease locks released), so an off-UI worker (e.g. the
    /// Settings recorder) can be woken rather than poll. Register before
    /// `Begin`. The handler must merely wake its drain worker: it must
    /// be non-blocking and must not call back into this client with
    /// pipe I/O. [`Self::poll_recorded_key_event`] remains the way the
    /// woken worker drains the queue off-thread.
    pub fn set_recorded_key_handler(&self, handler: Option<Arc<dyn Fn() + Send + Sync>>) {
        if let Ok(mut slot) = self.shared.recorded_key_handler.lock() {
            *slot = handler;
        }
    }

    /// Register (or clear with `None`) the handler invoked once per lost
    /// connection, after pending calls are failed and the lease cleared.
    /// May run on the reader or a call thread: it must be
    /// non-blocking and must not call back into this client.
    pub fn set_disconnect_handler(&self, handler: Option<Arc<dyn Fn() + Send + Sync>>) {
        if let Ok(mut slot) = self.shared.disconnect_handler.lock() {
            *slot = handler;
        }
    }

    /// Terminal close: latch closed, signal the connection stop, and join
    /// the reader thread (its blocked read reaps promptly on cancel).
    /// Pending calls fail as `Transport`; the disconnect handler fires.
    /// Later trait calls return `Transport` without reconnecting.
    pub fn close(&self) {
        self.shared.closed.store(true, Ordering::SeqCst);
        let conn = match self.shared.conn.lock() {
            Ok(mut slot) => slot.take(),
            Err(poisoned) => poisoned.into_inner().take(),
        };
        if let Some(conn) = conn {
            conn.stop.signal();
            let reader = match conn.reader.lock() {
                Ok(mut slot) => slot.take(),
                Err(poisoned) => poisoned.into_inner().take(),
            };
            if let Some(reader) = reader {
                let _ = reader.join();
            }
        }
    }

    fn ensure_connection(
        &self,
        deadline: Instant,
    ) -> Result<Arc<ClientConnection>, DaemonControlError> {
        if self.shared.closed.load(Ordering::SeqCst) {
            return Err(transport());
        }
        if let Ok(slot) = self.shared.conn.lock()
            && let Some(conn) = &*slot
            && !conn.failed.load(Ordering::SeqCst)
            // Stop-signaled means teardown started: never reuse it.
            && !conn.stop.is_signaled()
        {
            return Ok(conn.clone());
        }
        let expected = current_identity().map_err(|_| transport())?;
        // Clamp connect to the call deadline and the connect budget.
        let connect_deadline = deadline.min(Instant::now() + self.shared.connect_timeout);
        if connect_deadline <= Instant::now() {
            return Err(transport());
        }
        let pipe = connect_with_timeout_deadline(&self.shared.endpoint, connect_deadline)
            .map_err(|_| transport())?;
        // Authenticate before spawning the reader or writing any byte: a
        // different-user/different-session/unverifiable server is refused.
        verify_server_peer(&pipe, &expected)?;
        let connection_id = loop {
            let candidate = self
                .shared
                .next_connection_id
                .fetch_add(1, Ordering::SeqCst);
            if candidate != 0 {
                break candidate;
            }
        };
        let conn = Arc::new(ClientConnection {
            id: connection_id,
            pipe: Arc::new(pipe),
            stop: Arc::new(PipeStop::new().map_err(|_| transport())?),
            writer: Arc::new(Mutex::new(())),
            pending: Mutex::new(None),
            lease: Mutex::new(None),
            failed: AtomicBool::new(false),
            reader: Mutex::new(None),
            shared: self.shared.clone(),
        });
        let reader_conn = conn.clone();
        let reader = std::thread::Builder::new()
            .name("omnitiler-control-reader".to_owned())
            .spawn(move || client_reader_loop(reader_conn))
            .map_err(|_| transport())?;
        if let Ok(mut slot) = conn.reader.lock() {
            *slot = Some(reader);
        }
        if let Ok(mut slot) = self.shared.conn.lock() {
            *slot = Some(conn.clone());
        }
        Ok(conn)
    }

    fn call(&self, request: ControlRequestV1) -> Result<ControlReplyV1, DaemonControlError> {
        request.validate()?;
        // `call_lock` acquisition cannot be timed out, so take the
        // deadline right after it: bounds this call's transaction.
        let _call_guard = self.shared.call_lock.lock().map_err(|_| transport())?;
        let deadline = Instant::now() + self.shared.call_timeout;
        let conn = self.ensure_connection(deadline)?;
        let id = self.allocate_id();
        let frame = ControlRequestFrameV1 {
            id,
            request: request.clone(),
        };
        let line = encode_request_line(&frame)?;
        let (tx, rx) = mpsc::channel::<Result<ControlReplyV1, DaemonControlError>>();
        {
            let mut pending = conn.pending.lock().map_err(|_| transport())?;
            if conn.failed.load(Ordering::SeqCst) {
                return Err(transport());
            }
            *pending = Some(Pending { id, request, tx });
        }
        if deadline.checked_duration_since(Instant::now()).is_none() {
            // Nothing submitted yet: just drop this pending slot.
            conn.clear_pending(id);
            return Err(transport());
        }
        let write_result = {
            let _guard = conn.writer.lock().map_err(|_| transport())?;
            write_line_until(&conn.pipe, &conn.stop, line.as_bytes(), deadline)
        };
        if write_result.is_err() {
            conn.clear_pending(id);
            conn.fail_connection(transport());
            conn.stop.signal();
            return Err(transport());
        }
        let remaining = deadline.checked_duration_since(Instant::now());
        match remaining.and_then(|remaining| rx.recv_timeout(remaining).ok()) {
            Some(result) => result,
            None => {
                // Timed out with the request possibly on the wire:
                // tear the whole connection down so a late reply
                // cannot answer the next call.
                conn.clear_pending(id);
                conn.fail_connection(transport());
                conn.stop.signal();
                Err(transport())
            }
        }
    }

    fn allocate_id(&self) -> NonZeroU32 {
        loop {
            let raw = self.shared.next_id.fetch_add(1, Ordering::SeqCst);
            if let Some(id) = NonZeroU32::new(raw) {
                return id;
            }
        }
    }
}

impl Drop for PipeDaemonControlClient {
    fn drop(&mut self) {
        // Signal only: the reader reaps its cancelled read and exits
        // detached, so dropping a client never blocks on pipe I/O.
        if let Ok(slot) = self.shared.conn.lock()
            && let Some(conn) = &*slot
        {
            conn.stop.signal();
        }
    }
}

/// Test-only relative wrapper; production passes an absolute deadline.
#[cfg(test)]
fn connect_with_timeout(endpoint: &str, timeout: Duration) -> io::Result<PipeHandle> {
    connect_with_timeout_deadline(endpoint, Instant::now() + timeout)
}

/// Connect against an absolute deadline; retry waits clamp to it.
fn connect_with_timeout_deadline(endpoint: &str, deadline: Instant) -> io::Result<PipeHandle> {
    loop {
        match connect_pipe_client(endpoint) {
            Ok(pipe) => return Ok(pipe),
            Err(e) => {
                let retryable = matches!(e.raw_os_error(), Some(2 | 3 | 231));
                if !retryable {
                    return Err(e);
                }
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "connect timed out waiting for pipe",
                    ));
                }
                let ms = remaining.as_millis().min(u32::MAX as u128).max(1) as u32;
                match wait_for_pipe(endpoint, ms) {
                    Ok(()) => {}
                    Err(wait_error) => {
                        if Instant::now() >= deadline {
                            return Err(io::Error::new(
                                io::ErrorKind::TimedOut,
                                "connect timed out waiting for pipe",
                            ));
                        }
                        return Err(wait_error);
                    }
                }
            }
        }
    }
}

fn verify_server_peer(
    pipe: &PipeHandle,
    expected: &(String, u32),
) -> Result<(), DaemonControlError> {
    let refused = DaemonControlError::Unauthorized;
    let pid = pipe.server_process_id().map_err(|_| refused)?;
    let pipe_session = pipe.server_session_id().map_err(|_| refused)?;
    if pipe_session != expected.1 {
        return Err(refused);
    }
    let process = crate::ffi::open_process_query(pid).map_err(|_| refused)?;
    let sid = crate::ffi::user_sid_of(&process).map_err(|_| refused)?;
    let process_session = crate::ffi::session_of_pid(pid).map_err(|_| refused)?;
    if sid == expected.0 && process_session == expected.1 {
        Ok(())
    } else {
        Err(refused)
    }
}

fn client_reader_loop(conn: Arc<ClientConnection>) {
    let reader_stops: [&PipeStop; 1] = [&conn.stop];
    let mut io = LineIo::new(&conn.pipe, &reader_stops);
    let mut pending_error = transport();
    loop {
        match io.read_line() {
            Ok(LineRead::Line(bytes)) => match decode_frame_line(&bytes) {
                Ok(frame) => {
                    if !conn.handle_client_frame(frame) {
                        break;
                    }
                }
                Err(ControlDecodeError::UnsupportedVersion(_)) => {
                    pending_error = DaemonControlError::UnsupportedVersion;
                    break;
                }
                Err(_) => break,
            },
            Ok(LineRead::Eof) | Ok(LineRead::Stopped) => break,
            Err(_) => break,
        }
    }
    conn.fail_connection(pending_error);
}

impl ClientConnection {
    /// Retire this exact connection's queued keys (optionally only one
    /// lease's). Another connection's keys are never touched, so a
    /// stale reader finishing teardown after a reconnect cannot clear
    /// the new connection's events.
    fn purge_queued_keys(&self, lease_id: Option<NonZeroU64>) {
        self.shared.purge_recorded_keys(self.id, lease_id);
    }

    fn invoke_recorded_key_handler(&self) {
        // Called with no queue or lease lock held: clone the handler
        // out of its slot, then run it on this (reader) thread.
        let handler = self
            .shared
            .recorded_key_handler
            .lock()
            .ok()
            .and_then(|slot| slot.clone());
        if let Some(handler) = handler {
            handler();
        }
    }

    fn clear_pending(&self, id: NonZeroU32) {
        if let Ok(mut pending) = self.pending.lock()
            && pending.as_ref().map(|active| active.id) == Some(id)
        {
            *pending = None;
        }
    }

    /// Idempotent connection teardown: fail the pending call, clear
    /// the lease, detach from the client slot, notify once. Lock
    /// order is pending -> lease -> slot -> handler slot. May run on
    /// the reader or a call thread; the `failed` swap admits one.
    fn fail_connection(&self, pending_error: DaemonControlError) {
        // Retire this connection's undrained keys first (scoped to
        // its connection id, so a reconnect's keys survive).
        self.purge_queued_keys(None);
        if self.failed.swap(true, Ordering::SeqCst) {
            return;
        }
        if let Ok(mut pending) = self.pending.lock()
            && let Some(pending) = pending.take()
        {
            let _ = pending.tx.send(Err(pending_error));
        }
        if let Ok(mut lease) = self.lease.lock() {
            *lease = None;
        }
        if let Ok(mut slot) = self.shared.conn.lock()
            && slot
                .as_ref()
                .is_some_and(|current| std::ptr::eq(&**current, self))
        {
            *slot = None;
        }
        let handler = self
            .shared
            .disconnect_handler
            .lock()
            .ok()
            .and_then(|slot| slot.clone());
        if let Some(handler) = handler {
            handler();
        }
    }

    /// Returns whether the connection stays open.
    fn handle_client_frame(&self, frame: ControlFrameV1) -> bool {
        match frame {
            ControlFrameV1::Reply(reply_frame) => self.handle_reply(reply_frame),
            ControlFrameV1::Error(error_frame) => self.handle_error(error_frame),
            ControlFrameV1::Event(event) => {
                self.handle_event(&event);
                true
            }
            ControlFrameV1::Request(_) => false,
        }
    }

    fn handle_reply(&self, reply_frame: ControlReplyFrameV1) -> bool {
        let pending = match self.pending.lock() {
            Ok(mut guard) => guard.take(),
            Err(_) => None,
        };
        let Some(pending) = pending else {
            return false;
        };
        if pending.id != reply_frame.id {
            let _ = pending.tx.send(Err(DaemonControlError::ProtocolMismatch));
            return false;
        }
        let request_frame = ControlRequestFrameV1 {
            id: pending.id,
            request: pending.request.clone(),
        };
        match validate_reply_frame_for_request(&request_frame, &reply_frame) {
            Ok(()) => {
                // Lease transitions happen on the reader thread, in wire
                // order, before the caller wakes: an event frame trailing
                // this reply is judged against the new lease state.
                match (&pending.request, &reply_frame.reply) {
                    (
                        ControlRequestV1::BeginCapturePause { lease_id, .. },
                        ControlReplyV1::BeginCapturePause { mode },
                    ) => {
                        // Any new Begin retires keys queued under a
                        // previous lease on this connection, even when
                        // the lease id is numerically reused.
                        self.purge_queued_keys(None);
                        if let Ok(mut lease) = self.lease.lock() {
                            *lease = Some(ClientLease {
                                lease_id: *lease_id,
                                mode: *mode,
                            });
                        }
                    }
                    (
                        ControlRequestV1::EndCapturePause { lease_id },
                        ControlReplyV1::EndCapturePause,
                    ) => self.clear_lease_if(*lease_id),
                    (
                        ControlRequestV1::RenewCapturePause { lease_id, .. },
                        ControlReplyV1::RenewCapturePause,
                    ) => {
                        let current = self
                            .lease
                            .lock()
                            .ok()
                            .and_then(|lease| lease.map(|active| active.lease_id));
                        if current != Some(*lease_id) {
                            self.clear_lease_if(*lease_id);
                        }
                    }
                    _ => {}
                }
                let _ = pending.tx.send(Ok(reply_frame.reply));
                true
            }
            Err(error) => {
                let _ = pending.tx.send(Err(error));
                false
            }
        }
    }

    fn handle_error(&self, error_frame: ControlErrorFrameV1) -> bool {
        let pending = match self.pending.lock() {
            Ok(mut guard) => guard.take(),
            Err(_) => None,
        };
        let Some(pending) = pending else {
            return false;
        };
        if pending.id != error_frame.id {
            let _ = pending.tx.send(Err(DaemonControlError::ProtocolMismatch));
            return false;
        }
        if error_frame.kind == DaemonControlErrorKind::StaleLease {
            match &pending.request {
                ControlRequestV1::RenewCapturePause { lease_id, .. }
                | ControlRequestV1::EndCapturePause { lease_id } => self.clear_lease_if(*lease_id),
                _ => {}
            }
        }
        let _ = pending
            .tx
            .send(Err(DaemonControlError::from(error_frame.kind)));
        true
    }

    fn handle_event(&self, event: &ControlEventV1) {
        let active = self.lease.lock().ok().and_then(|lease| *lease);
        let Some(active) = active else {
            return;
        };
        if active.mode != CapturePauseMode::Relayed {
            return;
        }
        if validate_event_for_lease(event, active.lease_id).is_err() {
            return;
        }
        let ControlEventV1::RecordedKey(recorded) = event;
        let enqueued = {
            if let Ok(mut queue) = self.shared.events.lock()
                && queue.len() < EVENT_QUEUE_CAP
            {
                queue.push_back(QueuedRecordedKey {
                    connection_id: self.id,
                    event: recorded.clone(),
                });
                true
            } else {
                false
            }
        };
        // Wake only for a key that was actually enqueued, with the
        // queue (and lease) locks released, on this reader thread.
        if enqueued {
            self.invoke_recorded_key_handler();
        }
    }

    fn clear_lease_if(&self, lease_id: NonZeroU64) {
        if let Ok(mut lease) = self.lease.lock()
            && lease.map(|active| active.lease_id) == Some(lease_id)
        {
            *lease = None;
        }
        // Retire undrained keys for the lease that just ended (or was
        // reported stale) on this exact connection. Scoped by
        // connection + lease, so a newer lease's keys are untouched.
        self.purge_queued_keys(Some(lease_id));
    }
}

impl DaemonControlClient for PipeDaemonControlClient {
    fn get_health_snapshot(&self) -> Result<DaemonHealthSnapshot, DaemonControlError> {
        match self.call(ControlRequestV1::GetHealthSnapshot)? {
            ControlReplyV1::GetHealthSnapshot { health } => Ok(health),
            _ => Err(DaemonControlError::ProtocolMismatch),
        }
    }

    fn notify_settings_changed(&self, revision: u64) -> Result<(), DaemonControlError> {
        match self.call(ControlRequestV1::NotifySettingsChanged { revision })? {
            ControlReplyV1::NotifySettingsChanged => Ok(()),
            _ => Err(DaemonControlError::ProtocolMismatch),
        }
    }

    fn begin_capture_pause(
        &self,
        client_pid: u32,
        lease_id: NonZeroU64,
        ttl_ms: u32,
    ) -> Result<CapturePauseMode, DaemonControlError> {
        match self.call(ControlRequestV1::BeginCapturePause {
            client_pid,
            lease_id,
            ttl_ms,
        })? {
            ControlReplyV1::BeginCapturePause { mode } => Ok(mode),
            _ => Err(DaemonControlError::ProtocolMismatch),
        }
    }

    fn renew_capture_pause(
        &self,
        lease_id: NonZeroU64,
        ttl_ms: u32,
    ) -> Result<(), DaemonControlError> {
        match self.call(ControlRequestV1::RenewCapturePause { lease_id, ttl_ms })? {
            ControlReplyV1::RenewCapturePause => Ok(()),
            _ => Err(DaemonControlError::ProtocolMismatch),
        }
    }

    fn end_capture_pause(&self, lease_id: NonZeroU64) -> Result<(), DaemonControlError> {
        match self.call(ControlRequestV1::EndCapturePause { lease_id })? {
            ControlReplyV1::EndCapturePause => Ok(()),
            _ => Err(DaemonControlError::ProtocolMismatch),
        }
    }

    fn set_log_level(&self, level: ActiveLogLevel) -> Result<ActiveLogLevel, DaemonControlError> {
        match self.call(ControlRequestV1::SetLogLevel { level })? {
            ControlReplyV1::SetLogLevel { level } => Ok(level),
            _ => Err(DaemonControlError::ProtocolMismatch),
        }
    }

    fn get_sanitized_world_summary(&self) -> Result<String, DaemonControlError> {
        match self.call(ControlRequestV1::GetSanitizedWorldSummary)? {
            ControlReplyV1::GetSanitizedWorldSummary { summary } => Ok(summary),
            _ => Err(DaemonControlError::ProtocolMismatch),
        }
    }

    fn restore_shortcut_preimage(&self) -> Result<(), DaemonControlError> {
        match self.call(ControlRequestV1::RestoreShortcutPreimage)? {
            ControlReplyV1::RestoreShortcutPreimage => Ok(()),
            _ => Err(DaemonControlError::ProtocolMismatch),
        }
    }
}

#[cfg(test)]
#[path = "daemon_control_pipe_tests.rs"]
mod tests;
