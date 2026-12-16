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

fn write_line(pipe: &PipeHandle, stop: &PipeStop, line: &[u8]) -> Result<(), DaemonControlError> {
    match pipe.write_all(line, stop) {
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
/// established lazily and reused; calls are serialized so each request id
/// is unique among outstanding requests (exactly one outstanding). A dead
/// connection fails its pending call as `Transport`/`ProtocolMismatch` and
/// the *next* call reconnects; the failed call is never silently retried.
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
        validate_endpoint(endpoint).map_err(|_| DaemonControlError::InvalidArgument)?;
        Ok(Self {
            shared: Arc::new(ClientShared {
                endpoint: endpoint.to_owned(),
                connect_timeout: timeout,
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
    /// Runs on the reader thread: it must be non-blocking and must not
    /// call back into this client with pipe I/O.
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

    fn ensure_connection(&self) -> Result<Arc<ClientConnection>, DaemonControlError> {
        if self.shared.closed.load(Ordering::SeqCst) {
            return Err(transport());
        }
        if let Ok(slot) = self.shared.conn.lock()
            && let Some(conn) = &*slot
            && !conn.failed.load(Ordering::SeqCst)
        {
            return Ok(conn.clone());
        }
        let expected = current_identity().map_err(|_| transport())?;
        let pipe = connect_with_timeout(&self.shared.endpoint, self.shared.connect_timeout)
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
        let _call_guard = self.shared.call_lock.lock().map_err(|_| transport())?;
        let conn = self.ensure_connection()?;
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
        let write_result = {
            let _guard = conn.writer.lock().map_err(|_| transport())?;
            write_line(&conn.pipe, &conn.stop, line.as_bytes())
        };
        if write_result.is_err() {
            conn.clear_pending(id);
            conn.fail_connection(transport());
            return Err(transport());
        }
        match rx.recv() {
            Ok(result) => result,
            Err(_) => Err(transport()),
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

fn connect_with_timeout(endpoint: &str, timeout: Duration) -> io::Result<PipeHandle> {
    let deadline = Instant::now() + timeout;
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

    /// Idempotent connection teardown: fail the pending call, clear the
    /// lease, detach from the client slot, notify once. Lock order here is
    /// pending -> lease -> slot -> handler slot, matching the reader path.
    fn fail_connection(&self, pending_error: DaemonControlError) {
        // Retire this connection's undrained keys first (scoped to its
        // connection id, so a reconnect's keys survive even if this
        // teardown runs late), before any caller observes the failure.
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
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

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
        format!("\\\\.\\pipe\\omnitiler-control-test-{unique}")
    }

    fn nz64(value: u64) -> NonZeroU64 {
        NonZeroU64::new(value).expect("test lease nonzero")
    }

    fn sample_recorded() -> RecordedKeyEventV1 {
        RecordedKeyEventV1 {
            lease_id: nz64(7),
            key: tiler_settings::daemon_control::RecordedKeyV1::Windows {
                scan_code: 30,
                vk_code: 65,
                extended: false,
                modifiers: tiler_settings::daemon_control::KeyModifiersV1 {
                    super_or_cmd: true,
                    ctrl: false,
                    alt_or_opt: false,
                    shift: false,
                },
                base_char: Some('a'),
            },
        }
    }

    fn sample_recorded_with_scan(scan_code: u32) -> RecordedKeyEventV1 {
        let mut event = sample_recorded();
        if let tiler_settings::daemon_control::RecordedKeyV1::Windows {
            scan_code: scan, ..
        } = &mut event.key
        {
            *scan = scan_code;
        }
        event
    }

    fn recorded_scan(event: &RecordedKeyEventV1) -> u32 {
        match event.key {
            tiler_settings::daemon_control::RecordedKeyV1::Windows { scan_code, .. } => scan_code,
            _ => panic!("expected a windows recorded key"),
        }
    }

    struct TestHandler {
        calls: Mutex<Vec<String>>,
        begin_mode: Mutex<CapturePauseMode>,
        begin_error: Mutex<Option<DaemonControlError>>,
        disconnects: AtomicUsize,
        capacity_reports: AtomicUsize,
        capture_published: AtomicUsize,
        capture_published_lease: Mutex<Option<NonZeroU64>>,
        capture_published_active: Mutex<Option<NonZeroU64>>,
        retained: Mutex<Option<Arc<DaemonControlConnection>>>,
    }

    impl TestHandler {
        fn new() -> Self {
            Self {
                calls: Mutex::new(Vec::new()),
                begin_mode: Mutex::new(CapturePauseMode::Relayed),
                begin_error: Mutex::new(None),
                disconnects: AtomicUsize::new(0),
                capacity_reports: AtomicUsize::new(0),
                capture_published: AtomicUsize::new(0),
                capture_published_lease: Mutex::new(None),
                capture_published_active: Mutex::new(None),
                retained: Mutex::new(None),
            }
        }

        fn record(&self, name: &str) {
            if let Ok(mut calls) = self.calls.lock() {
                calls.push(name.to_owned());
            }
        }

        fn retained_connection(&self) -> Option<Arc<DaemonControlConnection>> {
            self.retained.lock().ok().and_then(|slot| slot.clone())
        }
    }

    impl DaemonControlPipeHandler for TestHandler {
        fn handle(
            &self,
            request: &ControlRequestV1,
            connection: &Arc<DaemonControlConnection>,
        ) -> Result<ControlReplyV1, DaemonControlError> {
            match request {
                ControlRequestV1::GetHealthSnapshot => {
                    self.record("health");
                    Ok(ControlReplyV1::GetHealthSnapshot {
                        health: DaemonHealthSnapshot {
                            daemon_version: "test".to_owned(),
                            active_log_level: ActiveLogLevel::Info,
                            active_host_preimages: 0,
                            compositor_version: None,
                            workspace_mode: None,
                            compositor_connected: None,
                            capture_armed: None,
                            host: Some(tiler_settings::daemon_control::HostHealth::Windows {
                                game_bar_registered: Some(true),
                                gaming_home_app_enabled: None,
                            }),
                        },
                    })
                }
                ControlRequestV1::BeginCapturePause { .. } => {
                    self.record("begin");
                    if let Some(error) = self.begin_error.lock().ok().and_then(|slot| *slot) {
                        return Err(error);
                    }
                    if let Ok(mut slot) = self.retained.lock() {
                        *slot = Some(connection.clone());
                    }
                    let mode = *self.begin_mode.lock().expect("mode lock");
                    Ok(ControlReplyV1::BeginCapturePause { mode })
                }
                ControlRequestV1::RenewCapturePause { .. } => {
                    self.record("renew");
                    Ok(ControlReplyV1::RenewCapturePause)
                }
                ControlRequestV1::EndCapturePause { .. } => {
                    self.record("end");
                    Ok(ControlReplyV1::EndCapturePause)
                }
                ControlRequestV1::NotifySettingsChanged { .. } => {
                    self.record("notify");
                    Ok(ControlReplyV1::NotifySettingsChanged)
                }
                ControlRequestV1::SetLogLevel { level } => {
                    self.record("level");
                    Ok(ControlReplyV1::SetLogLevel { level: *level })
                }
                ControlRequestV1::GetSanitizedWorldSummary => {
                    self.record("summary");
                    Ok(ControlReplyV1::GetSanitizedWorldSummary {
                        summary: "{}".to_owned(),
                    })
                }
                ControlRequestV1::RestoreShortcutPreimage => {
                    self.record("restore");
                    Err(DaemonControlError::UnsupportedOperation)
                }
            }
        }

        fn on_disconnect(&self, _connection: &Arc<DaemonControlConnection>) {
            self.disconnects.fetch_add(1, Ordering::SeqCst);
        }

        fn on_capture_published(
            &self,
            connection: &Arc<DaemonControlConnection>,
            lease_id: NonZeroU64,
        ) {
            // `try_lock` so a regression that fired this under the lease
            // lock records `None` (and fails the test) instead of
            // deadlocking the dispatch thread.
            let active = match connection.lease.try_lock() {
                Ok(guard) => guard.map(|lease| lease.lease_id),
                Err(_) => None,
            };
            if let Ok(mut slot) = self.capture_published_active.lock() {
                *slot = active;
            }
            if let Ok(mut slot) = self.capture_published_lease.lock() {
                *slot = Some(lease_id);
            }
            self.capture_published.fetch_add(1, Ordering::SeqCst);
        }

        fn on_connection_capacity(&self) {
            self.capacity_reports.fetch_add(1, Ordering::SeqCst);
        }
    }

    fn bind_test(handler: Arc<TestHandler>) -> (String, DaemonControlPipeServer) {
        let endpoint = test_endpoint("loopback");
        let server = DaemonControlPipeServer::bind_at(
            &endpoint,
            handler as Arc<dyn DaemonControlPipeHandler>,
        )
        .expect("bind test pipe");
        (endpoint, server)
    }

    #[test]
    fn loopback_round_trip_and_begin_pid_binding() {
        let handler = Arc::new(TestHandler::new());
        let (endpoint, server) = bind_test(handler.clone());

        let client = PipeDaemonControlClient::connect_at(&endpoint).expect("client ctor");
        let health = client.get_health_snapshot().expect("health over pipe");
        assert_eq!(health.daemon_version, "test");
        assert_eq!(client.notify_settings_changed(42).expect("notify"), ());
        assert_eq!(
            client.set_log_level(ActiveLogLevel::Debug).expect("level"),
            ActiveLogLevel::Debug
        );
        assert_eq!(client.get_sanitized_world_summary().expect("summary"), "{}");
        assert_eq!(
            client.restore_shortcut_preimage(),
            Err(DaemonControlError::UnsupportedOperation)
        );

        // Correct claimed pid (this process is the connected client).
        let mode = client
            .begin_capture_pause(std::process::id(), nz64(7), 5_000)
            .expect("begin with pipe pid");
        assert_eq!(mode, CapturePauseMode::Relayed);
        assert_eq!(client.active_capture_lease(), Some(nz64(7)));
        client.renew_capture_pause(nz64(7), 5_000).expect("renew");
        client.end_capture_pause(nz64(7)).expect("end");
        assert_eq!(client.active_capture_lease(), None);

        // Wrong claimed pid: rejected with `unauthorized` before the
        // handler ever sees a begin.
        let handler_calls = |name: &str| {
            handler
                .calls
                .lock()
                .expect("calls")
                .iter()
                .filter(|call| call.as_str() == name)
                .count()
        };
        let begins_before = handler_calls("begin");
        assert_eq!(
            client.begin_capture_pause(std::process::id() + 999_999, nz64(9), 5_000),
            Err(DaemonControlError::Unauthorized)
        );
        assert_eq!(handler_calls("begin"), begins_before);
        assert_eq!(client.active_capture_lease(), None);

        client.close();
        server.join();
    }

    #[test]
    fn endpoint_validation_and_reserved_shape() {
        assert!(validate_endpoint("").is_err());
        assert!(validate_endpoint("pipe").is_err());
        assert!(validate_endpoint("\\\\.\\pipe\\x\0y").is_err());
        assert!(validate_endpoint(&format!("\\\\.\\pipe\\{}", "x".repeat(300))).is_err());
        assert!(validate_endpoint("\\\\.\\pipe\\omnitiler-control-S-1-5-21-1-2-3-1000-0").is_ok());
        assert!(
            validate_endpoint("\\\\.\\pipe\\Local\\OmniTilerControl-S-1-5-21-1-2-3-1000-0")
                .is_err()
        );
        let reserved = control_pipe_endpoint().expect("reserved endpoint");
        assert!(reserved.starts_with("\\\\.\\pipe\\omnitiler-control-S-1-5-21-"));
        let (_, session) = current_identity().expect("identity");
        assert!(reserved.ends_with(&format!("-{session}")));
    }

    #[test]
    fn relayed_event_only_for_active_lease_via_retained_connection() {
        let handler = Arc::new(TestHandler::new());
        let (endpoint, server) = bind_test(handler.clone());
        let client = PipeDaemonControlClient::connect_at(&endpoint).expect("client ctor");

        // No lease yet: sending is refused as stale.
        assert_eq!(
            client
                .begin_capture_pause(std::process::id(), nz64(7), 5_000)
                .expect("begin"),
            CapturePauseMode::Relayed
        );
        let retained = handler
            .retained_connection()
            .expect("connection retained during begin");
        assert_eq!(retained.active_lease(), Some(nz64(7)));

        // Wrong lease id: refused server-side, never written.
        let mut wrong = sample_recorded();
        wrong.lease_id = nz64(8);
        assert_eq!(
            retained.send_recorded_key(wrong),
            Err(DaemonControlError::StaleLease)
        );

        retained
            .send_recorded_key(sample_recorded())
            .expect("send relayed key");
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut delivered = None;
        while Instant::now() < deadline {
            if let Some(event) = client.poll_recorded_key_event() {
                delivered = Some(event);
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let delivered = delivered.expect("relayed key delivered to client queue");
        assert_eq!(delivered.lease_id, nz64(7));

        client.end_capture_pause(nz64(7)).expect("end");
        assert_eq!(client.active_capture_lease(), None);
        // After end, the retained handle refuses further sends.
        assert_eq!(
            retained.send_recorded_key(sample_recorded()),
            Err(DaemonControlError::StaleLease)
        );
        client.close();
        server.join();
    }

    #[test]
    fn send_after_end_is_refused_even_when_racing_end() {
        // Regression for the validate-then-drop-guard race: a send racing
        // `End` must never write after the End ack. With the lease guard
        // held across the write (lease -> writer lock order), every send
        // racing the end either lands entirely before the ack or is
        // refused as stale; after the ack, the refusal is unconditional
        // (asserted in the lease test above and re-asserted here under
        // parallel send pressure).
        let handler = Arc::new(TestHandler::new());
        let (endpoint, server) = bind_test(handler.clone());
        let client = PipeDaemonControlClient::connect_at(&endpoint).expect("client ctor");
        client
            .begin_capture_pause(std::process::id(), nz64(7), 5_000)
            .expect("begin");
        let retained = handler
            .retained_connection()
            .expect("connection retained during begin");

        let stop_spam = Arc::new(AtomicBool::new(false));
        let spammer = {
            let retained = retained.clone();
            let stop_spam = stop_spam.clone();
            std::thread::spawn(move || {
                let mut sent = 0usize;
                while !stop_spam.load(Ordering::SeqCst) {
                    match retained.send_recorded_key(sample_recorded()) {
                        Ok(()) => sent += 1,
                        Err(DaemonControlError::StaleLease) => break,
                        Err(_) => break,
                    }
                }
                sent
            })
        };
        // Let the spammer land at least one event, then end the lease.
        let deadline = Instant::now() + Duration::from_secs(5);
        while client.poll_recorded_key_event().is_none() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(2));
        }
        client.end_capture_pause(nz64(7)).expect("end");
        // Every later send is refused; the spammer's sends after the ack
        // can only have been refused (stale) or have completed before it.
        assert_eq!(
            retained.send_recorded_key(sample_recorded()),
            Err(DaemonControlError::StaleLease)
        );
        stop_spam.store(true, Ordering::SeqCst);
        let _sent_before_end = spammer.join().expect("spammer thread");
        // Drain: nothing queued may arrive after the end-ack point beyond
        // events the client already held; a fresh poll after a settle must
        // not resurrect the lease.
        client.close();
        assert_eq!(client.active_capture_lease(), None);
        server.join();
    }

    #[test]
    fn recorded_key_handler_wakes_and_retires_keys_on_end_and_disconnect() {
        let handler = Arc::new(TestHandler::new());
        let (endpoint, server) = bind_test(handler.clone());
        let client = PipeDaemonControlClient::connect_at(&endpoint).expect("client ctor");

        let wait_until = |condition: &dyn Fn() -> bool| {
            let deadline = Instant::now() + Duration::from_secs(5);
            while Instant::now() < deadline {
                if condition() {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(2));
            }
            condition()
        };

        // Register wake + disconnect handlers before Begin (the recorder
        // contract): the recorded-key handler only counts wakes here.
        let wakes = Arc::new(AtomicUsize::new(0));
        {
            let wakes = wakes.clone();
            client.set_recorded_key_handler(Some(Arc::new(move || {
                wakes.fetch_add(1, Ordering::SeqCst);
            })));
        }
        let client_disconnects = Arc::new(AtomicUsize::new(0));
        {
            let client_disconnects = client_disconnects.clone();
            client.set_disconnect_handler(Some(Arc::new(move || {
                client_disconnects.fetch_add(1, Ordering::SeqCst);
            })));
        }

        assert_eq!(
            client
                .begin_capture_pause(std::process::id(), nz64(7), 5_000)
                .expect("begin"),
            CapturePauseMode::Relayed
        );
        // Server hook: only after the ack + lease publication, and the
        // published lease already reads back as active inside the hook.
        assert!(
            wait_until(&|| handler.capture_published.load(Ordering::SeqCst) == 1),
            "capture-published hook fired after relayed Begin"
        );
        assert_eq!(
            handler
                .capture_published_lease
                .lock()
                .expect("lease slot")
                .as_ref()
                .copied(),
            Some(nz64(7))
        );
        assert_eq!(
            handler
                .capture_published_active
                .lock()
                .expect("active slot")
                .as_ref()
                .copied(),
            Some(nz64(7))
        );
        let retained = handler
            .retained_connection()
            .expect("connection retained during begin");

        // Guarded refusal under a fresh unsignalled capture stop: the
        // closure is evaluated and `false` refuses as stale with
        // nothing written (no wake, nothing to poll).
        let fresh_stop = PipeStop::new().expect("fresh capture stop");
        let evaluated = Arc::new(AtomicBool::new(false));
        {
            let evaluated = evaluated.clone();
            assert_eq!(
                retained.send_recorded_key_until(sample_recorded(), &fresh_stop, move || {
                    evaluated.store(true, Ordering::SeqCst);
                    false
                }),
                Err(DaemonControlError::StaleLease)
            );
        }
        assert!(evaluated.load(Ordering::SeqCst), "guard closure evaluated");
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(
            wakes.load(Ordering::SeqCst),
            0,
            "refused send must not wake"
        );
        assert_eq!(client.poll_recorded_key_event(), None);

        // Guarded accept under the same fresh stop: the handler wakes on
        // the reader thread after enqueue, so polling after the wake
        // sees the key.
        assert_eq!(
            retained.send_recorded_key_until(sample_recorded(), &fresh_stop, || true),
            Ok(())
        );
        assert!(
            wait_until(&|| wakes.load(Ordering::SeqCst) >= 1),
            "recorded-key handler woke the drain worker"
        );
        let delivered = client
            .poll_recorded_key_event()
            .expect("woken worker drains the queued key");
        assert_eq!(delivered.lease_id, nz64(7));
        assert_eq!(recorded_scan(&delivered), 30);

        // Queue a second key and leave it undrained: End must retire it
        // before `end_capture_pause` returns, never deliver it later.
        retained
            .send_recorded_key(sample_recorded_with_scan(31))
            .expect("send second key");
        assert!(wait_until(&|| wakes.load(Ordering::SeqCst) >= 2));
        client.end_capture_pause(nz64(7)).expect("end");
        assert_eq!(client.active_capture_lease(), None);
        assert_eq!(
            client.poll_recorded_key_event(),
            None,
            "undrained key retired at End"
        );

        // Same lease id reused on the same connection: the retired
        // scan-31 key must not resurface ahead of the fresh key.
        assert_eq!(
            client
                .begin_capture_pause(std::process::id(), nz64(7), 5_000)
                .expect("re-begin with reused lease id"),
            CapturePauseMode::Relayed
        );
        assert!(wait_until(&|| handler
            .capture_published
            .load(Ordering::SeqCst)
            == 2));
        retained
            .send_recorded_key(sample_recorded_with_scan(32))
            .expect("send fresh key after re-begin");
        assert!(wait_until(&|| wakes.load(Ordering::SeqCst) >= 3));
        let fresh = client.poll_recorded_key_event().expect("fresh key queued");
        assert_eq!(fresh.lease_id, nz64(7));
        assert_eq!(
            recorded_scan(&fresh),
            32,
            "stale scan-31 key stayed retired"
        );
        assert_eq!(client.poll_recorded_key_event(), None);

        // Disconnect: a queued but undrained key is retired, the lease
        // cleared, and the disconnect handler fires exactly once.
        retained
            .send_recorded_key(sample_recorded_with_scan(33))
            .expect("send key before disconnect");
        assert!(wait_until(&|| wakes.load(Ordering::SeqCst) >= 4));
        client.close();
        assert_eq!(client_disconnects.load(Ordering::SeqCst), 1);
        assert_eq!(client.active_capture_lease(), None);
        assert_eq!(
            client.poll_recorded_key_event(),
            None,
            "undrained key retired at disconnect"
        );
        server.join();
    }

    #[test]
    fn purge_recorded_keys_only_affects_exact_connection() {
        // Deterministic unit proof of the reconnect invariant behind the
        // pipe test above: retirement scoped to one connection id (and
        // optionally one lease) never clears another connection's keys,
        // which is what a stale reader finishing teardown after a
        // reconnect would otherwise do.
        let client =
            PipeDaemonControlClient::connect_at(&test_endpoint("purge")).expect("client ctor");
        let queued = |connection_id: u64, lease_id: u64, scan_code: u32| {
            let mut event = sample_recorded_with_scan(scan_code);
            event.lease_id = nz64(lease_id);
            QueuedRecordedKey {
                connection_id,
                event,
            }
        };
        client.shared.events.lock().expect("events").extend([
            queued(1, 7, 30),
            queued(1, 8, 31),
            queued(2, 7, 32),
        ]);

        // Lease-scoped purge on connection 1 leaves its lease-8 key and
        // every key of connection 2.
        client.shared.purge_recorded_keys(1, Some(nz64(7)));
        let next = client
            .poll_recorded_key_event()
            .expect("lease-8 key remains");
        assert_eq!(next.lease_id, nz64(8));
        assert_eq!(recorded_scan(&next), 31);

        // A stale connection's teardown purge leaves connection 2's key.
        client.shared.purge_recorded_keys(999, None);
        let next = client
            .poll_recorded_key_event()
            .expect("connection-2 key remains");
        assert_eq!(next.lease_id, nz64(7));
        assert_eq!(recorded_scan(&next), 32);
        assert_eq!(client.poll_recorded_key_event(), None);
    }

    #[test]
    fn stopped_blocked_send_unblocks() {
        // A peer that never reads must not wedge a sender forever: the
        // overlapped write waits on [op, stop], so signalling the server
        // stop cancels it promptly. The write buffer (64 KiB pipe) cannot
        // be filled by one small frame, so fill it with many frames from a
        // raw client that never reads, then assert stop releases the
        // blocked sender without a hang.
        let handler = Arc::new(TestHandler::new());
        let (endpoint, server) = bind_test(handler.clone());
        let client = PipeDaemonControlClient::connect_at(&endpoint).expect("client ctor");
        client
            .begin_capture_pause(std::process::id(), nz64(7), 5_000)
            .expect("begin");
        let retained = handler
            .retained_connection()
            .expect("connection retained during begin");

        let sender = {
            let retained = retained.clone();
            std::thread::spawn(move || {
                let mut sent = 0usize;
                while sent <= 100_000 && retained.send_recorded_key(sample_recorded()).is_ok() {
                    sent += 1;
                }
                sent
            })
        };
        // Client never polls events, but its reader thread still drains
        // the pipe into the bounded queue, so the pipe buffer may never
        // fill. The assertion that matters is the stop path: after
        // signalling shutdown, the sender thread must finish promptly
        // (cancelled write or lease-clear refusal), never hang.
        std::thread::sleep(Duration::from_millis(50));
        let started = Instant::now();
        server.shutdown_handle().signal_stop();
        let joined = sender.join();
        assert!(joined.is_ok(), "blocked sender must be released by stop");
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "stop must release a blocked send promptly"
        );
        client.close();
        server.join();
    }

    #[test]
    fn capture_stop_before_admission_is_stale_and_connection_survives() {
        // A per-capture stop signaled before admission (and a `false`
        // predicate) refuse as stale with no bytes submitted and no
        // connection damage: the same connection then delivers under a
        // fresh stop and its ordinary `End` still replies.
        let handler = Arc::new(TestHandler::new());
        let (endpoint, server) = bind_test(handler.clone());
        let client = PipeDaemonControlClient::connect_at(&endpoint).expect("client ctor");
        assert_eq!(
            client
                .begin_capture_pause(std::process::id(), nz64(7), 5_000)
                .expect("begin"),
            CapturePauseMode::Relayed
        );
        let retained = handler
            .retained_connection()
            .expect("connection retained during begin");

        let signaled = PipeStop::new().expect("signaled stop");
        signaled.signal();
        assert_eq!(
            retained.send_recorded_key_until(sample_recorded(), &signaled, || true),
            Err(DaemonControlError::StaleLease)
        );
        assert!(
            retained.is_connected(),
            "pre-admission stop must not break the connection"
        );
        assert_eq!(client.poll_recorded_key_event(), None);

        let fresh_stop = PipeStop::new().expect("fresh stop");
        let evaluated = Arc::new(AtomicBool::new(false));
        {
            let evaluated = evaluated.clone();
            assert_eq!(
                retained.send_recorded_key_until(sample_recorded(), &fresh_stop, move || {
                    evaluated.store(true, Ordering::SeqCst);
                    false
                }),
                Err(DaemonControlError::StaleLease)
            );
        }
        assert!(
            evaluated.load(Ordering::SeqCst),
            "predicate evaluated at admission"
        );
        assert!(
            retained.is_connected(),
            "refused guard must not break the connection"
        );
        assert_eq!(client.poll_recorded_key_event(), None);

        // Completed delivery under the cancellable entry, then ordinary End.
        retained
            .send_recorded_key_until(sample_recorded_with_scan(31), &fresh_stop, || true)
            .expect("send under fresh stop");
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut delivered = None;
        while Instant::now() < deadline {
            if let Some(event) = client.poll_recorded_key_event() {
                delivered = Some(event);
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        let delivered = delivered.expect("key delivered after stale refusals");
        assert_eq!(recorded_scan(&delivered), 31);

        client
            .end_capture_pause(nz64(7))
            .expect("ordinary end replies");
        assert_eq!(client.active_capture_lease(), None);
        assert!(
            retained.is_connected(),
            "ordinary end must not trip the breaker"
        );
        client
            .get_health_snapshot()
            .expect("connection still serves after end");
        client.close();
        server.join();
    }

    #[test]
    fn capture_stop_aborts_blocked_recorded_write_and_breaks_only_this_connection() {
        // Real private pipe, raw peer that never reads: the writer fills
        // the pipe buffer and blocks inside a recorded-key write. An
        // `End` arriving then is queued behind that writer (its ack
        // cannot take the writer lock). Signalling the per-capture stop
        // must abort the in-flight write as `Transport` (not stale),
        // trip only this connection's breaker, suppress the pending
        // `End` ack instead of appending it after the aborted frame,
        // and leave the server serving fresh connections.
        let handler = Arc::new(TestHandler::new());
        let (endpoint, server) = bind_test(handler.clone());
        let raw_stop = PipeStop::new().expect("raw stop");
        let raw_pipe =
            connect_with_timeout(&endpoint, Duration::from_secs(5)).expect("raw connect");
        let begin = ControlRequestFrameV1 {
            id: NonZeroU32::new(1).expect("request id"),
            request: ControlRequestV1::BeginCapturePause {
                client_pid: std::process::id(),
                lease_id: nz64(7),
                ttl_ms: 5_000,
            },
        };
        write_line(
            &raw_pipe,
            &raw_stop,
            encode_request_line(&begin).expect("begin line").as_bytes(),
        )
        .expect("raw begin write");
        let raw_stops = [&raw_stop];
        let mut raw_io = LineIo::new(&raw_pipe, &raw_stops);
        match raw_io.read_line().expect("begin ack line") {
            LineRead::Line(bytes) => match decode_frame_line(&bytes) {
                Ok(ControlFrameV1::Reply(frame))
                    if matches!(frame.reply, ControlReplyV1::BeginCapturePause { .. }) => {}
                _ => panic!("expected begin ack frame"),
            },
            _ => panic!("expected begin ack line"),
        }
        drop(raw_io);
        let retained = handler
            .retained_connection()
            .expect("connection retained during begin");
        assert_eq!(retained.active_lease(), Some(nz64(7)));

        let capture_stop = Arc::new(PipeStop::new().expect("capture stop"));
        let successes = Arc::new(AtomicUsize::new(0));
        let attempts = Arc::new(AtomicUsize::new(0));
        let failure: Arc<Mutex<Option<DaemonControlError>>> = Arc::new(Mutex::new(None));
        let sender = {
            let retained = retained.clone();
            let capture_stop = capture_stop.clone();
            let successes = successes.clone();
            let attempts = attempts.clone();
            let failure = failure.clone();
            std::thread::spawn(move || {
                loop {
                    let attempts = attempts.clone();
                    match retained.send_recorded_key_until(
                        sample_recorded(),
                        &capture_stop,
                        move || {
                            attempts.fetch_add(1, Ordering::SeqCst);
                            true
                        },
                    ) {
                        Ok(()) => {
                            successes.fetch_add(1, Ordering::SeqCst);
                        }
                        Err(error) => {
                            *failure.lock().expect("failure slot") = Some(error);
                            break;
                        }
                    }
                }
            })
        };
        // The raw peer never reads, so the sender blocks inside a write
        // once the pipe buffer fills (only a few hundred small frames
        // fit, so a byte threshold cannot prove the block). Proof it is
        // *inside* that write, past admission: the success count is
        // stable across a settle interval, the predicate for the next
        // attempt has run (`attempts == successes + 1`, so the sender
        // is past the admission predicate of the blocked attempt), and
        // the writer lock is held (`try_lock` fails).
        let frame_len = encode_event_line(&ControlEventV1::RecordedKey(sample_recorded()))
            .expect("event line")
            .len();
        let deadline = Instant::now() + Duration::from_secs(10);
        let settled_successes = loop {
            let before = successes.load(Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(50));
            let after = successes.load(Ordering::SeqCst);
            assert!(
                Instant::now() < deadline,
                "writer never blocked on the full pipe ({after} successes)"
            );
            if before == after
                && after >= 16
                && attempts.load(Ordering::SeqCst) == after + 1
                && retained.writer.try_lock().is_err()
            {
                break after;
            }
        };

        // `End` while the write is blocked: the handler runs and the ack
        // path queues behind the writer (lease lock first).
        let end = ControlRequestFrameV1 {
            id: NonZeroU32::new(2).expect("request id"),
            request: ControlRequestV1::EndCapturePause { lease_id: nz64(7) },
        };
        write_line(
            &raw_pipe,
            &raw_stop,
            encode_request_line(&end).expect("end line").as_bytes(),
        )
        .expect("raw end write");
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let handled_end = handler
                .calls
                .lock()
                .expect("calls")
                .iter()
                .any(|call| call == "end");
            if handled_end {
                break;
            }
            assert!(Instant::now() < deadline, "dispatch never handled end");
            std::thread::sleep(Duration::from_millis(2));
        }

        capture_stop.signal();
        sender.join().expect("sender thread");
        assert_eq!(
            *failure.lock().expect("failure slot"),
            Some(DaemonControlError::Transport),
            "an in-flight abort is transport (fail-closed), not stale"
        );
        assert!(
            !retained.is_connected(),
            "in-flight abort trips this connection"
        );

        // The dispatch thread exits through the breaker (its pending End
        // ack is suppressed, so it cannot complete normally).
        let deadline = Instant::now() + Duration::from_secs(10);
        while handler.disconnects.load(Ordering::SeqCst) < 1 {
            assert!(Instant::now() < deadline, "dispatch never exited");
            std::thread::sleep(Duration::from_millis(2));
        }

        // Drop every server-side handle so the raw peer drains what was
        // written and then observes EOF.
        if let Ok(mut slot) = handler.retained.lock() {
            slot.take();
        }
        drop(retained);
        let mut drained: Vec<u8> = Vec::new();
        let mut chunk = [0u8; 8 * 1024];
        loop {
            match raw_pipe
                .read_chunk(&mut chunk, &raw_stop)
                .expect("raw drain")
            {
                PipeRead::Bytes(n) => drained.extend_from_slice(&chunk[..n]),
                PipeRead::Eof => break,
                PipeRead::Stopped => panic!("raw stop was never signaled"),
            }
        }
        let mut complete_recorded = 0usize;
        let mut rest: &[u8] = &drained;
        while let Some(pos) = rest.iter().position(|byte| *byte == b'\n') {
            let line = &rest[..=pos];
            match decode_frame_line(line) {
                Ok(ControlFrameV1::Event(ControlEventV1::RecordedKey(_))) => {
                    complete_recorded += 1;
                }
                Ok(ControlFrameV1::Reply(_)) => {
                    panic!("end ack must be suppressed after an aborted frame")
                }
                Ok(_) => panic!("unexpected complete frame in drained bytes"),
                Err(error) => panic!("complete drained line must decode: {error:?}"),
            }
            rest = &rest[pos + 1..];
        }
        assert_eq!(
            complete_recorded, settled_successes,
            "every completed frame drains; the aborted frame leaves at most a partial tail"
        );
        assert!(
            rest.len() < frame_len,
            "aborted frame tail ({} bytes) is shorter than a frame",
            rest.len()
        );

        // Only this connection broke: the server still serves a fresh
        // client, including an ordinary begin/end round trip.
        let client = PipeDaemonControlClient::connect_at(&endpoint).expect("client ctor");
        client
            .get_health_snapshot()
            .expect("server unaffected by the broken connection");
        assert_eq!(
            client
                .begin_capture_pause(std::process::id(), nz64(7), 5_000)
                .expect("fresh begin"),
            CapturePauseMode::Relayed
        );
        client
            .end_capture_pause(nz64(7))
            .expect("fresh ordinary end");
        client.close();
        drop(raw_pipe);
        server.join();
    }

    #[test]
    fn capacity_refusal_reports_once_and_closes_excess() {
        // Fill the server to its live-connection cap with idle clients,
        // then connect one more: it must be closed (Transport on use) and
        // the once-per-server capacity callback must fire exactly once
        // despite further excess attempts. The 16 idle clients occupy
        // real dispatch threads; this is the bounded same-user pressure
        // the cap exists for.
        let handler = Arc::new(TestHandler::new());
        let (endpoint, server) = bind_test(handler.clone());

        let mut holders: Vec<PipeDaemonControlClient> = Vec::new();
        for _ in 0..MAX_SERVER_CONNECTIONS {
            let client =
                PipeDaemonControlClient::connect_at_timeout(&endpoint, Duration::from_secs(5))
                    .expect("holder ctor");
            client.get_health_snapshot().expect("holder health");
            holders.push(client);
        }
        assert_eq!(handler.capacity_reports.load(Ordering::SeqCst), 0);

        for _ in 0..2 {
            let excess =
                PipeDaemonControlClient::connect_at_timeout(&endpoint, Duration::from_secs(5))
                    .expect("excess ctor");
            assert_eq!(
                excess.get_health_snapshot(),
                Err(DaemonControlError::Transport)
            );
        }
        assert_eq!(
            handler.capacity_reports.load(Ordering::SeqCst),
            1,
            "capacity callback fires exactly once per server"
        );

        drop(holders);
        server.shutdown_handle().signal_stop();
        server.join();
    }

    #[test]
    fn malformed_and_oversized_lines_and_eof() {
        // Raw pipe peer: send garbage, oversized payload, and an
        // unterminated frame; the server must close each time without a
        // handler panic, and a good client afterwards still works.
        let handler = Arc::new(TestHandler::new());
        let (endpoint, server) = bind_test(handler.clone());

        let raw_stop = PipeStop::new().expect("stop");
        let write_raw = |bytes: &[u8]| {
            let pipe =
                connect_with_timeout(&endpoint, Duration::from_secs(2)).expect("raw connect");
            pipe.write_all(bytes, &raw_stop).expect("raw write");
            pipe
        };

        // Unparseable JSON: server closes (read observes EOF).
        let pipe = write_raw(b"not json\n");
        let raw_stops = [&raw_stop];
        let mut io = LineIo::new(&pipe, &raw_stops);
        assert!(matches!(io.read_line(), Ok(LineRead::Eof) | Err(_)));

        // Oversized line: server closes.
        let mut big = vec![b'x'; MAX_CONTROL_LINE_BYTES + 16];
        big.push(b'\n');
        let pipe = write_raw(&big);
        let raw_stops = [&raw_stop];
        let mut io = LineIo::new(&pipe, &raw_stops);
        assert!(matches!(io.read_line(), Ok(LineRead::Eof) | Err(_)));

        // Unterminated frame then clean close: server sees EOF mid-line
        // and closes without dispatching.
        let pipe = write_raw(b"{\"version\":1");
        drop(pipe);

        let client = PipeDaemonControlClient::connect_at(&endpoint).expect("client ctor");
        assert_eq!(
            client
                .get_health_snapshot()
                .expect("health after abuse")
                .daemon_version,
            "test"
        );
        client.close();
        server.join();
    }

    #[test]
    fn blocked_accept_is_stoppable() {
        let handler = Arc::new(TestHandler::new());
        let endpoint = test_endpoint("stop");
        let server = DaemonControlPipeServer::bind_at(
            &endpoint,
            handler as Arc<dyn DaemonControlPipeHandler>,
        )
        .expect("bind stop pipe");
        let shutdown = server.shutdown_handle();
        let started = Instant::now();
        shutdown.signal_stop();
        server.join();
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "accept loop must stop promptly"
        );
    }

    #[test]
    fn unreachable_endpoint_is_transport_not_health() {
        let endpoint = test_endpoint("absent");
        let client =
            PipeDaemonControlClient::connect_at_timeout(&endpoint, Duration::from_millis(300))
                .expect("client ctor");
        assert_eq!(
            client.get_health_snapshot(),
            Err(DaemonControlError::Transport)
        );
    }

    #[test]
    fn exclusive_first_instance() {
        let handler = Arc::new(TestHandler::new());
        let endpoint = test_endpoint("exclusive");
        let _server = DaemonControlPipeServer::bind_at(
            &endpoint,
            handler.clone() as Arc<dyn DaemonControlPipeHandler>,
        )
        .expect("first bind");
        let second = DaemonControlPipeServer::bind_at(
            &endpoint,
            handler as Arc<dyn DaemonControlPipeHandler>,
        );
        assert!(second.is_err(), "second exclusive bind must fail");
        _server.join();
    }
}
