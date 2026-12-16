#![forbid(unsafe_code)]
//! Pipe I/O waits on connection threads; only the owner reads or changes world state.
//!
//! This module is the rendezvous between the blocking pipe transport
//! ([`DaemonControlPipeHandler`] dispatch threads, at most
//! `MAX_SERVER_CONNECTIONS` live) and the single owner thread. Each
//! connection thread serializes its requests (one outstanding per
//! connection), so at most one request per live connection can be in
//! flight into the mailbox — no separate product capacity is minted
//! here: the transport's connection cap is the structural bound on
//! outstanding owner work.
//!
//! Wake ownership: the owner thread arms its wait on `wake` (an
//! auto-reset event) among its other native wait handles. Every
//! mailbox arrival signals it *after* the request is queued, so a
//! signaled wake is never lost ahead of the work it announces; an
//! auto-reset event also coalesces correctly because the owner drains
//! before waiting again. Disconnects signal the same event so lease
//! expiry is observed promptly even with no request behind it.
//!
//! Drain bound: [`ControlOwner::handle_pending`] services at most
//! `MAX_SERVER_CONNECTIONS` requests per turn through a caller
//! callback, then stops even if more are queued (re-signaling `wake`
//! so the next turn observes them). A flooded turn therefore cannot
//! starve input or other native edges; at worst one extra turn runs.

use std::num::NonZeroU64;
use std::os::windows::io::OwnedHandle;
use std::sync::{Arc, mpsc};

use tiler_settings::daemon_control::{ControlReplyV1, ControlRequestV1, DaemonControlError};

use crate::daemon_control_pipe::{
    DaemonControlConnection, DaemonControlPipeHandler, DaemonControlPipeServer,
    MAX_SERVER_CONNECTIONS,
};

/// One authenticated owner operation plus its authenticated peer.
///
/// `peer` is the exact connection the transport authenticated
/// (pipe-bound pid/session + impersonated token re-verification
/// happened before dispatch); the owner resolves identity claims
/// against it, never against payload assertions alone.
pub(super) struct Request {
    pub(super) operation: ControlRequestV1,
    pub(super) peer: Arc<DaemonControlConnection>,
    reply: mpsc::Sender<Result<ControlReplyV1, DaemonControlError>>,
}

impl Request {
    /// Deliver the owner result to the waiting connection thread.
    /// Non-blocking: a lost peer (dropped receiver) simply discards
    /// the reply and can never wedge the owner.
    pub(super) fn respond(self, result: Result<ControlReplyV1, DaemonControlError>) {
        let _ = self.reply.send(result);
    }
}

type DisconnectCallback = Arc<dyn Fn(&Arc<DaemonControlConnection>) + Send + Sync>;
type CapturePublishedCallback =
    Arc<dyn Fn(&Arc<DaemonControlConnection>, NonZeroU64) + Send + Sync>;

/// Lifecycle signals from the mailbox to the owner-side handler,
/// invoked with no mailbox state held.
#[derive(Default)]
pub(super) struct ControlOwnerCallbacks {
    /// Fired exactly once per ended connection (after the connection
    /// marked itself disconnected), with the exact authenticated
    /// connection `Arc`, so the capture lane can release that peer's
    /// lease immediately. Runs on the transport dispatch thread:
    /// must be non-blocking and must not call back into the pipe.
    pub(super) on_disconnect: Option<DisconnectCallback>,
    /// Fired after a successful relayed `BeginCapturePause` ACK has
    /// been written and its lease published on this connection, with
    /// the exact connection `Arc` and lease id, so the capture lane
    /// can publish capture-ready. Forwarded from the transport's
    /// `DaemonControlPipeHandler::on_capture_published` hook; runs on
    /// the transport dispatch thread: must be non-blocking and must
    /// not call back into the pipe.
    pub(super) on_capture_published: Option<CapturePublishedCallback>,
    /// Fired at most once per server on the first authenticated
    /// connection refused for capacity. Runs on the accept thread
    /// with no lock held; bridge to one structured async log line
    /// and return promptly.
    pub(super) on_connection_capacity: Option<Arc<dyn Fn() + Send + Sync>>,
}

struct Mailbox {
    send: mpsc::Sender<Request>,
    wake: Arc<OwnedHandle>,
    callbacks: ControlOwnerCallbacks,
}

impl DaemonControlPipeHandler for Mailbox {
    fn handle(
        &self,
        request: &ControlRequestV1,
        connection: &Arc<DaemonControlConnection>,
    ) -> Result<ControlReplyV1, DaemonControlError> {
        let (reply, result) = mpsc::channel();
        // Unbounded send: the transport admits at most one outstanding
        // request per live connection, so the queue is structurally
        // bounded by the connection cap — a disconnected lane is
        // reported immediately, never waited on.
        if self
            .send
            .send(Request {
                operation: request.clone(),
                peer: Arc::clone(connection),
                reply,
            })
            .is_err()
        {
            return Err(DaemonControlError::Unavailable);
        }
        // Signal *after* queueing: the owner's wait can never observe
        // a wake for work that is not yet queued, and the queued work
        // is always visible to the very next drain.
        let _ = crate::ffi::signal_event(&self.wake);
        // Plain blocking recv: owner shutdown drops every queued
        // `Request` (and its reply sender) before joining the
        // transport threads, so a dropped receiver resolves as
        // `Unavailable` here instead of a hang. No timed queue.
        result.recv().map_err(|_| DaemonControlError::Unavailable)?
    }

    fn on_disconnect(&self, connection: &Arc<DaemonControlConnection>) {
        // The transport marks the connection disconnected before this
        // call; expiry needs no separate queue persistence. Fire the
        // capture-release callback first (exact Arc, no lock held),
        // then the ordinary owner wake so the owner observes the
        // disconnect promptly even with no request behind it. The
        // owner re-reads peer liveness from
        // `connection.is_connected()` when it next services the lane.
        if let Some(callback) = &self.callbacks.on_disconnect {
            callback(connection);
        }
        let _ = crate::ffi::signal_event(&self.wake);
    }

    fn on_capture_published(
        &self,
        connection: &Arc<DaemonControlConnection>,
        lease_id: NonZeroU64,
    ) {
        // Transport fires this only after the Begin ACK is written
        // and the lease published on this connection; forward with
        // the exact Arc, holding no mailbox state.
        if let Some(callback) = &self.callbacks.on_capture_published {
            callback(connection, lease_id);
        }
    }

    fn on_connection_capacity(&self) {
        if let Some(callback) = &self.callbacks.on_connection_capacity {
            callback();
        }
    }
}

/// Owner-side mailbox: receives authenticated requests from pipe
/// dispatch threads and wakes the owner thread via `wake`.
pub(super) struct ControlOwner {
    receive: mpsc::Receiver<Request>,
    server: DaemonControlPipeServer,
    wake: Arc<OwnedHandle>,
}

impl ControlOwner {
    /// Bind the reserved per-user/per-session production endpoint.
    pub(super) fn bind(callbacks: ControlOwnerCallbacks) -> std::io::Result<Self> {
        Self::bind_at(
            &crate::daemon_control_pipe::control_pipe_endpoint()?,
            callbacks,
        )
    }

    /// Bind an explicit endpoint (private test loops use unique
    /// names; production callers use [`Self::bind`]).
    pub(super) fn bind_at(
        endpoint: &str,
        callbacks: ControlOwnerCallbacks,
    ) -> std::io::Result<Self> {
        let wake = Arc::new(
            crate::ffi::create_auto_reset_event().ok_or_else(std::io::Error::last_os_error)?,
        );
        // Unbounded lane, structurally bounded by the transport's
        // connection cap: each live connection contributes at most
        // one outstanding request because its dispatch thread blocks
        // in `handle` until the owner replies. No new product
        // capacity.
        let (send, receive) = mpsc::channel::<Request>();
        let server = DaemonControlPipeServer::bind_at(
            endpoint,
            Arc::new(Mailbox {
                send,
                wake: Arc::clone(&wake),
                callbacks,
            }),
        )?;
        Ok(Self {
            receive,
            server,
            wake,
        })
    }

    /// Native event the owner arms in its wait. Signaled after every
    /// queued request and on every disconnect.
    pub(super) fn wake(&self) -> &OwnedHandle {
        &self.wake
    }

    /// Service queued requests without blocking, up to
    /// `MAX_SERVER_CONNECTIONS` of them through `service`. Stops
    /// early when the mailbox is empty. When the cap is reached with
    /// work still queued, `wake` is re-signaled so the next owner
    /// turn observes the remainder promptly (at worst one extra
    /// turn). Returns the number serviced.
    pub(super) fn handle_pending(&self, mut service: impl FnMut(Request)) -> usize {
        let mut serviced = 0usize;
        while serviced < MAX_SERVER_CONNECTIONS {
            match self.receive.try_recv() {
                Ok(request) => {
                    service(request);
                    serviced += 1;
                }
                Err(_) => break,
            }
        }
        if serviced == MAX_SERVER_CONNECTIONS {
            // Cap reached: there may still be queued work for the
            // next turn. Re-signal so that turn wakes promptly
            // instead of waiting for a fresh arrival.
            let _ = crate::ffi::signal_event(&self.wake);
        }
        serviced
    }

    /// Signal transport stop, drop every queued request (closing its
    /// reply lane so each waiting connection thread fails as
    /// `Unavailable`), then join the accept and dispatch threads.
    pub(super) fn shutdown(self) {
        let Self {
            receive,
            server,
            wake: _,
        } = self;
        server.shutdown_handle().signal_stop();
        // Draining drops each queued `Request`, whose reply-sender
        // drop resolves the corresponding dispatch-thread `recv()`
        // as `Unavailable` — released before the join, never hung.
        // Dropping the receiver itself makes any late transport send
        // fail fast.
        for queued in receive.try_iter() {
            drop(queued);
        }
        drop(receive);
        server.join();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::daemon_control_pipe::PipeDaemonControlClient;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::time::{Duration, Instant};
    use tiler_settings::daemon_control::{
        CapturePauseMode, ControlReplyV1, DaemonControlClient as _, DaemonHealthSnapshot,
        HostHealth,
    };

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
        format!("\\\\.\\pipe\\omnitiler-control-owner-test-{unique}")
    }

    fn nz64(value: u64) -> NonZeroU64 {
        NonZeroU64::new(value).expect("test lease nonzero")
    }

    fn health_reply() -> Result<ControlReplyV1, DaemonControlError> {
        Ok(ControlReplyV1::GetHealthSnapshot {
            health: DaemonHealthSnapshot {
                daemon_version: "test".to_owned(),
                active_log_level: tiler_settings::diagnostics::ActiveLogLevel::Info,
                active_host_preimages: 0,
                compositor_version: None,
                workspace_mode: None,
                compositor_connected: None,
                capture_armed: None,
                host: Some(HostHealth::Windows {
                    game_bar_registered: Some(true),
                    gaming_home_app_enabled: None,
                }),
            },
        })
    }

    /// Take exactly one pending request with a bounded wait, or
    /// `None` at the deadline. Implemented over `handle_pending` by
    /// capturing into a slot (the callback consumes each request
    /// exactly once, so no request is ever dropped unanswered here).
    fn take_one(owner: &ControlOwner, timeout: Duration) -> Option<Request> {
        let slot: Mutex<Option<Request>> = Mutex::new(None);
        let deadline = Instant::now() + timeout;
        loop {
            owner.handle_pending(|request| {
                let mut slot = slot.lock().expect("slot");
                if slot.is_none() {
                    *slot = Some(request);
                } else {
                    // A second request in the same turn: answer it
                    // here by dropping (fails as Unavailable) rather
                    // than losing it silently to a later take. Tests
                    // queue one client at a time, so this is inert.
                    drop(request);
                }
            });
            if let Some(request) = slot.lock().expect("slot").take() {
                return Some(request);
            }
            if Instant::now() >= deadline {
                return None;
            }
            if crate::ffi::event_signaled(owner.wake()) {
                continue;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn wait_until(timeout: Duration, condition: impl Fn() -> bool) -> bool {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if condition() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        condition()
    }

    #[test]
    fn dispatch_wakes_owner_and_replies() {
        // Real pipe rendezvous: a client request must wake the owner
        // event and the owner's reply must reach the client.
        let endpoint = test_endpoint("wake");
        let owner = ControlOwner::bind_at(&endpoint, ControlOwnerCallbacks::default())
            .expect("bind owner mailbox");

        let client = Arc::new(PipeDaemonControlClient::connect_at(&endpoint).expect("client ctor"));
        let client_thread = {
            let client = client.clone();
            std::thread::spawn(move || client.get_health_snapshot())
        };

        let request = take_one(&owner, Duration::from_secs(5))
            .expect("owner must observe the queued request");
        assert!(matches!(
            request.operation,
            ControlRequestV1::GetHealthSnapshot
        ));
        assert_eq!(request.peer.peer_pid(), std::process::id());
        request.respond(health_reply());

        let health = client_thread
            .join()
            .expect("client thread")
            .expect("health over owner mailbox");
        assert_eq!(health.daemon_version, "test");
        owner.shutdown();
    }

    #[test]
    fn peer_loss_does_not_block_owner() {
        // Client connects, sends a request, then vanishes before the
        // owner answers. The owner must still finish its turn, the
        // disconnect callback must fire, and a follow-up request on a
        // fresh connection must be served; the vanished peer's
        // connection thread must not wedge shutdown.
        let endpoint = test_endpoint("peerloss");
        let dropped = Arc::new(AtomicBool::new(false));
        let callbacks = ControlOwnerCallbacks {
            on_disconnect: Some(Arc::new({
                let dropped = dropped.clone();
                move |connection: &Arc<DaemonControlConnection>| {
                    if !connection.is_connected() {
                        dropped.store(true, Ordering::SeqCst);
                    }
                }
            })),
            ..ControlOwnerCallbacks::default()
        };
        let owner = ControlOwner::bind_at(&endpoint, callbacks).expect("bind owner mailbox");

        let client = Arc::new(PipeDaemonControlClient::connect_at(&endpoint).expect("client ctor"));
        let vanished = {
            let client = client.clone();
            std::thread::spawn(move || client.get_health_snapshot())
        };
        let request = take_one(&owner, Duration::from_secs(5)).expect("queued request");
        // Drop the peer without answering: the request's reply sender
        // drops with it, so the connection thread and the client call
        // fail instead of blocking the owner.
        drop(request);
        let _ = vanished.join();
        drop(client);
        assert!(
            wait_until(Duration::from_secs(5), || dropped.load(Ordering::SeqCst)),
            "disconnect callback on peer loss"
        );

        // A second client is served normally afterwards.
        let client2 =
            Arc::new(PipeDaemonControlClient::connect_at(&endpoint).expect("client2 ctor"));
        let second = {
            let client2 = client2.clone();
            std::thread::spawn(move || client2.get_health_snapshot())
        };
        let request2 = take_one(&owner, Duration::from_secs(5)).expect("second request");
        request2.respond(health_reply());
        assert!(second.join().expect("client2 thread").is_ok());
        owner.shutdown();
    }

    #[test]
    fn disconnect_fires_callback_and_wake() {
        // Disconnect with no pending request must still fire the
        // owner's disconnect callback with the exact connection and
        // signal the owner wake so lease expiry is timely.
        let endpoint = test_endpoint("disconnect");
        let disconnects = Arc::new(AtomicUsize::new(0));
        let callbacks = ControlOwnerCallbacks {
            on_disconnect: Some(Arc::new({
                let disconnects = disconnects.clone();
                move |_connection: &Arc<DaemonControlConnection>| {
                    disconnects.fetch_add(1, Ordering::SeqCst);
                }
            })),
            ..ControlOwnerCallbacks::default()
        };
        let owner = ControlOwner::bind_at(&endpoint, callbacks).expect("bind owner mailbox");

        let client = Arc::new(PipeDaemonControlClient::connect_at(&endpoint).expect("client ctor"));
        // Establish the connection with one real exchange so the
        // transport has a live connection to disconnect.
        let client_thread = {
            let client = client.clone();
            std::thread::spawn(move || client.get_health_snapshot())
        };
        let request = take_one(&owner, Duration::from_secs(5)).expect("queued request");
        request.respond(health_reply());
        assert!(client_thread.join().expect("client thread").is_ok());
        drop(client);
        assert!(
            wait_until(Duration::from_secs(5), || {
                disconnects.load(Ordering::SeqCst) == 1
            }),
            "on_disconnect fires exactly once for the ended connection"
        );
        owner.shutdown();
    }

    #[test]
    fn shutdown_releases_waiting_request() {
        // A request queued while the owner is shutting down must fail
        // its connection thread promptly: shutdown drops every queued
        // request before joining, so the waiting client is released,
        // never hung. The request's arrival is awaited via the wake
        // event (bounded thread below), not a fixed sleep: the
        // shutdown thread first blocks until the client thread has
        // actually issued its call, then shuts down.
        let endpoint = test_endpoint("shutdown");
        let owner = ControlOwner::bind_at(&endpoint, ControlOwnerCallbacks::default())
            .expect("bind owner mailbox");
        let issued = Arc::new(AtomicBool::new(false));

        let client = Arc::new(PipeDaemonControlClient::connect_at(&endpoint).expect("client ctor"));
        let client_thread = {
            let client = client.clone();
            let issued = issued.clone();
            std::thread::spawn(move || {
                issued.store(true, Ordering::SeqCst);
                client.get_health_snapshot()
            })
        };
        // Bounded wait until the call is issued, then wait on the
        // wake event (signaled only after the request is queued) so
        // shutdown below runs with the request genuinely queued and
        // its dispatch thread blocked in `recv()` — released by the
        // queued-responder drop before join, never a hang.
        assert!(wait_until(Duration::from_secs(5), || issued.load(Ordering::SeqCst)));
        assert!(
            wait_until(Duration::from_secs(5), || {
                crate::ffi::event_signaled(owner.wake())
            }),
            "request must reach the mailbox before shutdown"
        );
        let started = Instant::now();
        owner.shutdown();
        let result = client_thread.join().expect("client thread must finish");
        assert!(
            result.is_err(),
            "unanswered request must fail on shutdown, got {result:?}"
        );
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "shutdown with a waiting request must complete promptly"
        );
    }

    #[test]
    fn capture_published_fired_by_transport_after_begin_ack() {
        // The capture-ready seam is forwarded from the transport's
        // post-ACK hook: after a relayed Begin ACK round-trips, the
        // callback fires exactly once with the exact lease id. (This
        // mailbox must not fire it early itself; the transport owns
        // the ordering. If the transport hook is not yet wired this
        // count stays zero and the assertion below documents the
        // expected post-hook behavior once landed.)
        let endpoint = test_endpoint("capture");
        let published = Arc::new(AtomicUsize::new(0));
        let published_lease = Arc::new(Mutex::new(None::<NonZeroU64>));
        let callbacks = ControlOwnerCallbacks {
            on_capture_published: Some(Arc::new({
                let published = published.clone();
                let published_lease = published_lease.clone();
                move |_connection: &Arc<DaemonControlConnection>, lease_id: NonZeroU64| {
                    if let Ok(mut slot) = published_lease.lock() {
                        *slot = Some(lease_id);
                    }
                    published.fetch_add(1, Ordering::SeqCst);
                }
            })),
            ..ControlOwnerCallbacks::default()
        };
        let owner = ControlOwner::bind_at(&endpoint, callbacks).expect("bind owner mailbox");

        let client = Arc::new(PipeDaemonControlClient::connect_at(&endpoint).expect("client ctor"));
        let client_thread = {
            let client = client.clone();
            std::thread::spawn(move || {
                client.begin_capture_pause(std::process::id(), nz64(7), 5_000)
            })
        };
        let request = take_one(&owner, Duration::from_secs(5)).expect("begin request");
        assert!(matches!(
            request.operation,
            ControlRequestV1::BeginCapturePause { .. }
        ));
        request.respond(Ok(ControlReplyV1::BeginCapturePause {
            mode: CapturePauseMode::Relayed,
        }));
        let mode = client_thread
            .join()
            .expect("client thread")
            .expect("begin over owner mailbox");
        assert_eq!(mode, CapturePauseMode::Relayed);
        assert!(
            wait_until(Duration::from_secs(5), || {
                published.load(Ordering::SeqCst) == 1
            }),
            "transport fires on_capture_published after the relayed Begin ACK"
        );
        assert_eq!(
            published_lease.lock().ok().and_then(|slot| *slot),
            Some(nz64(7))
        );
        owner.shutdown();
    }
}
